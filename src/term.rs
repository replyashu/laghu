//! A terminal: a shell on a pseudo-terminal, with a screen that programs such as vim can take over.
use crate::{editor::Theme, proc::Cmd};
use eframe::egui::{self, Color32, Event, FontId, Key, Modifiers, Rect, Stroke, pos2, vec2};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel, sync_channel};

/// Answers the questions programs ask the terminal, and keeps the title they set.
#[derive(Default)]
struct Back { title: String, reply: Vec<u8> }
impl vt100::Callbacks for Back {
    fn set_window_title(&mut self, _: &mut vt100::Screen, t: &[u8]) { self.title = String::from_utf8_lossy(t).chars().take(60).collect() }
    fn unhandled_csi(&mut self, s: &mut vt100::Screen, i1: Option<u8>, _: Option<u8>, p: &[&[u16]], c: char) {
        let first = p.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, c, first) {
            (None, 'n', 5) => self.reply.extend(b"\x1b[0n"),
            (None, 'n', 6) => { let (r, c) = s.cursor_position(); self.reply.extend(format!("\x1b[{};{}R", r + 1, c + 1).bytes()) }
            (None, 'c', 0) => self.reply.extend(b"\x1b[?6c"),
            _ => {}
        }
    }
}

pub struct Term {
    parser: vt100::Parser<Back>, master: File, input: Sender<Vec<u8>>, output: Receiver<Vec<u8>>, child: Child,
    name: String, size: (u16, u16), pub ended: Option<i32>, sel: Option<((u16, u16), (u16, u16))>, scroll: f32,
}

fn window(r: u16, c: u16) -> libc::winsize { libc::winsize { ws_row: r, ws_col: c, ws_xpixel: 0, ws_ypixel: 0 } }

impl Term {
    /// Starts `c` on a new terminal. `wake` is called when there is output to show.
    pub fn start(c: &Cmd, name: &str, wake: impl Fn() + Send + 'static) -> Result<Term, String> {
        let (rows, cols) = (24, 80);
        let (mut m, mut s) = (0, 0);
        let mut w = window(rows, cols);
        // Safety: openpty fills in both descriptors, which are then owned here and closed on drop.
        let (master, slave) = unsafe {
            if libc::openpty(&mut m, &mut s, std::ptr::null_mut(), std::ptr::null_mut(), &mut w) != 0 { return Err(format!("No terminal is available: {}", std::io::Error::last_os_error())) }
            for f in [m, s] { libc::fcntl(f, libc::F_SETFD, libc::FD_CLOEXEC); }
            (File::from_raw_fd(m), OwnedFd::from_raw_fd(s))
        };
        let io = || slave.try_clone().map(Stdio::from).map_err(|e| e.to_string());
        let mut k = Command::new(&c.program);
        k.args(&c.args).env("TERM", "xterm-256color").env("COLORTERM", "truecolor").env("LANG", std::env::var("LANG").unwrap_or("en_US.UTF-8".into())).envs(c.env.iter().map(|(a, b)| (a, b))).stdin(io()?).stdout(io()?).stderr(io()?);
        if let Some(d) = &c.cwd { k.current_dir(d); }
        // Safety: only async-signal-safe calls between fork and exec. They make the terminal the child's own. A FerroStudio started in the background ignores Ctrl+C, which its shells must not take over.
        unsafe { k.pre_exec(|| { if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 { return Err(std::io::Error::last_os_error()) } for s in [libc::SIGINT, libc::SIGQUIT, libc::SIGHUP, libc::SIGTSTP] { libc::signal(s, libc::SIG_DFL); } Ok(()) }); }
        let child = k.spawn().map_err(|e| format!("Could not start {}: {e}", c.program.display()))?;
        drop(k);
        drop(slave);
        let (mut r, mut wr) = (master.try_clone().map_err(|e| e.to_string())?, master.try_clone().map_err(|e| e.to_string())?);
        // Bounded, so endless output waits for the window instead of filling memory.
        let (otx, output) = sync_channel::<Vec<u8>>(64);
        std::thread::spawn(move || { let mut b = [0; 16384]; while let Ok(n) = r.read(&mut b) { if n == 0 || otx.send(b[..n].to_vec()).is_err() { break } wake() } drop(otx); wake() });
        let (input, irx) = channel::<Vec<u8>>();
        std::thread::spawn(move || for b in irx { if wr.write_all(&b).is_err() { break } });
        let n = |v: u16| std::num::NonZeroU16::new(v).unwrap();
        Ok(Term { parser: vt100::Parser::new_with_callbacks(n(rows), n(cols), 5000, Back::default()), master, input, output, child, name: name.into(), size: (rows, cols), ended: None, sel: None, scroll: 0.0 })
    }
    pub fn title(&self) -> &str { let t = &self.parser.callbacks().title; if t.is_empty() { &self.name } else { t } }
    pub fn send(&self, b: impl Into<Vec<u8>>) { let _ = self.input.send(b.into()); }
    /// Takes in waiting output. Called for every terminal on each frame, shown or not.
    pub fn pump(&mut self) {
        for _ in 0..64 {
            match self.output.try_recv() {
                Ok(b) => self.parser.process(&b),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(_) => { if self.ended.is_none() && let Ok(Some(s)) = self.child.try_wait() { self.ended = Some(s.code().unwrap_or(-1)) } break }
            }
        }
        let r = std::mem::take(&mut self.parser.callbacks_mut().reply);
        if !r.is_empty() { self.send(r) }
    }
    pub fn resize(&mut self, rows: u16, cols: u16) {
        if (rows, cols) == self.size || rows == 0 || cols == 0 { return }
        self.size = (rows, cols);
        let n = |v: u16| std::num::NonZeroU16::new(v).unwrap();
        self.parser.set_size(n(rows), n(cols));
        // Safety: the descriptor is open for as long as self is. The system tells the program about the change.
        unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ as _, &window(rows, cols)); }
    }
    pub fn paste(&self, t: &str) {
        // The end marker is taken out, so pasted text cannot pretend to be typed.
        let t = t.replace("\x1b[201~", "").replace("\r\n", "\r").replace('\n', "\r");
        self.send(if self.parser.screen().bracketed_paste() { format!("\x1b[200~{t}\x1b[201~") } else { t })
    }
    fn selected(&self) -> Option<String> {
        let (a, b) = self.sel?;
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        Some(self.parser.screen().contents_between(a.0, a.1, b.0, b.1 + 1)).filter(|s| !s.is_empty())
    }
    #[cfg(test)]
    pub fn text(&self) -> String { self.parser.screen().contents() }

    pub fn show(&mut self, ui: &mut egui::Ui, th: &Theme, focus: bool) -> bool {
        let font = FontId::monospace(th.size);
        let (cw, ch) = ui.fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)));
        let (rect, resp) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
        self.resize(((rect.height() / ch) as u16).clamp(2, 400), ((rect.width() / cw) as u16).clamp(10, 600));
        if resp.clicked() || resp.drag_started() || focus { resp.request_focus() }
        let on = resp.has_focus();
        if on {
            // Tab, arrows and Escape belong to the program, not to moving between controls.
            ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
            self.keys(ui);
        }
        let cell = |p: egui::Pos2, s: (u16, u16)| ((((p.y - rect.top()) / ch).max(0.0) as u16).min(s.0 - 1), (((p.x - rect.left()) / cw).max(0.0) as u16).min(s.1 - 1));
        if resp.drag_started() && let Some(p) = ui.input(|i| i.pointer.press_origin()) { let c = cell(p, self.size); self.sel = Some((c, c)) }
        if resp.dragged() && let (Some(p), Some(s)) = (resp.interact_pointer_pos(), &mut self.sel) { s.1 = cell(p, self.size) }
        if resp.clicked() { self.sel = None }
        if resp.hovered() {
            self.scroll += ui.input(|i| i.smooth_scroll_delta().y) / ch;
            let n = self.scroll.trunc();
            self.scroll -= n;
            if n != 0.0 {
                self.sel = None;
                // Full-screen programs have no history, so the wheel moves their cursor.
                if self.parser.screen().alternate_screen() { self.send(if n > 0.0 { "\x1b[A" } else { "\x1b[B" }.repeat(n.abs() as usize)) }
                else { let s = self.parser.screen_mut(); let at = (s.scrollback() as f32 + n).max(0.0) as usize; s.set_scrollback(at) }
            }
        }
        self.paint(ui, rect, &font, cw, ch, on, th.dark);
        on
    }

    fn paint(&self, ui: &egui::Ui, rect: Rect, font: &FontId, cw: f32, ch: f32, on: bool, dark: bool) {
        let p = ui.painter().with_clip_rect(rect);
        let (bg0, fg0) = (ui.visuals().extreme_bg_color, ui.visuals().text_color());
        p.rect_filled(rect, 0, bg0);
        let s = self.parser.screen();
        let sel = self.sel.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        for r in 0..self.size.0 {
            let y = rect.top() + r as f32 * ch;
            // Neighbouring cells that look alike are drawn as one piece of text.
            let mut run: Option<(u16, u16, String, Color32, Color32, bool)> = None;
            let draw = |run: &mut Option<(u16, u16, String, Color32, Color32, bool)>| if let Some((c0, c1, t, fg, bg, under)) = run.take() {
                let x = rect.left() + c0 as f32 * cw;
                if bg != bg0 { p.rect_filled(Rect::from_min_max(pos2(x, y), pos2(rect.left() + c1 as f32 * cw, y + ch)), 0, bg); }
                if !t.trim().is_empty() { p.text(pos2(x, y), egui::Align2::LEFT_TOP, &t, font.clone(), fg); }
                if under { p.hline(x..=rect.left() + c1 as f32 * cw, y + ch - 1.0, Stroke::new(1.0, fg)); }
            };
            for c in 0..self.size.1 {
                let Some(x) = s.cell(r, c) else { break };
                if x.is_wide_continuation() { continue }
                let (mut fg, mut bg) = (color(x.fgcolor(), x.bold(), dark).unwrap_or(fg0), color(x.bgcolor(), false, dark).unwrap_or(bg0));
                if x.inverse() { std::mem::swap(&mut fg, &mut bg) }
                if x.dim() { fg = fg.gamma_multiply(0.6) }
                if sel.is_some_and(|(a, b)| (r, c) >= a && (r, c) <= b) { bg = ui.visuals().selection.bg_fill; fg = ui.visuals().selection.stroke.color }
                let t = if x.has_contents() { x.contents() } else { " " };
                let w = 1 + x.is_wide() as u16;
                // Anything but plain ASCII may be a different width in this font, so it is placed on its own.
                let plain = t.is_ascii();
                match &mut run {
                    Some(v) if plain && v.2.is_ascii() && (v.3, v.4, v.5) == (fg, bg, x.underline()) => { v.2.push_str(t); v.1 = c + w }
                    _ => { draw(&mut run); run = Some((c, c + w, t.into(), fg, bg, x.underline())) }
                }
            }
            draw(&mut run);
        }
        if !s.hide_cursor() && s.scrollback() == 0 && self.ended.is_none() {
            let (r, c) = s.cursor_position();
            let b = Rect::from_min_size(pos2(rect.left() + c as f32 * cw, rect.top() + r as f32 * ch), vec2(cw, ch));
            if on { p.rect_filled(b, 0, crate::app::ACCENT.gamma_multiply(0.7)); } else { p.rect_stroke(b, 0, Stroke::new(1.0, crate::app::ACCENT), egui::StrokeKind::Inside); }
        }
    }

    fn keys(&mut self, ui: &egui::Ui) {
        let mut out: Vec<u8> = vec![];
        let app = self.parser.screen().application_cursor();
        for e in ui.input(|i| i.events.clone()) {
            match e {
                // Alt with a letter types a symbol on a Mac, and arrives here as that symbol.
                Event::Text(t) => out.extend(t.bytes()),
                Event::Paste(t) => { if !out.is_empty() { self.send(std::mem::take(&mut out)) } self.paste(&t) }
                Event::Copy => match self.selected() { Some(t) => ui.ctx().copy_text(t), None => if !cfg!(target_os = "macos") { out.push(3) } },
                Event::Cut => if !cfg!(target_os = "macos") { out.push(24) },
                Event::Key { key, pressed: true, modifiers, .. } => if let Some(b) = encode(key, modifiers, app) { out.extend(b) },
                _ => {}
            }
        }
        if !out.is_empty() { self.sel = None; self.parser.screen_mut().set_scrollback(0); self.send(out) }
    }
}
impl Drop for Term {
    fn drop(&mut self) {
        // The shell leads its own session, so this reaches everything it started that did not detach.
        // Safety: the id is that of a child not yet waited for, so it cannot belong to another program.
        if matches!(self.child.try_wait(), Ok(None)) { unsafe { libc::kill(-(self.child.id() as i32), libc::SIGHUP); } }
        let id = self.child.id() as i32;
        for _ in 0..20 { if !matches!(self.child.try_wait(), Ok(None)) { return } std::thread::sleep(std::time::Duration::from_millis(10)) }
        unsafe { libc::kill(-id, libc::SIGKILL); }
        let _ = self.child.wait();
    }
}

/// The bytes a key sends. Printable keys arrive as text instead, except with Ctrl.
fn encode(k: Key, m: Modifiers, app: bool) -> Option<Vec<u8>> {
    if m.mac_cmd { return match k { Key::ArrowLeft => Some(vec![1]), Key::ArrowRight => Some(vec![5]), Key::Backspace => Some(vec![21]), _ => None } }
    let n = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8;
    let arrow = |c: char| if n > 1 { format!("\x1b[1;{n}{c}") } else if app { format!("\x1bO{c}") } else { format!("\x1b[{c}") };
    let tilde = |c: u8| if n > 1 { format!("\x1b[{c};{n}~") } else { format!("\x1b[{c}~") };
    let s = match k {
        Key::ArrowLeft if m.alt && !m.ctrl => "\x1bb".into(), Key::ArrowRight if m.alt && !m.ctrl => "\x1bf".into(),
        Key::ArrowUp => arrow('A'), Key::ArrowDown => arrow('B'), Key::ArrowRight => arrow('C'), Key::ArrowLeft => arrow('D'), Key::Home => arrow('H'), Key::End => arrow('F'),
        Key::Insert => tilde(2), Key::Delete => tilde(3), Key::PageUp => tilde(5), Key::PageDown => tilde(6),
        Key::Enter => if m.alt { "\x1b\r".into() } else { "\r".into() }, Key::Escape => "\x1b".into(), Key::Backspace => if m.alt { "\x1b\x7f".into() } else { "\x7f".into() },
        Key::Tab => if m.shift { "\x1b[Z".into() } else { "\t".into() },
        Key::F1 => "\x1bOP".into(), Key::F2 => "\x1bOQ".into(), Key::F3 => "\x1bOR".into(), Key::F4 => "\x1bOS".into(), Key::F5 => tilde(15), Key::F6 => tilde(17), Key::F7 => tilde(18), Key::F8 => tilde(19), Key::F9 => tilde(20), Key::F10 => tilde(21), Key::F11 => tilde(23), Key::F12 => tilde(24),
        _ if m.ctrl => {
            let c = match k { Key::Space => 0, Key::OpenBracket => 27, Key::Backslash => 28, Key::CloseBracket => 29, Key::Minus | Key::Slash => 31, k => { let n = k.name().as_bytes(); if n.len() == 1 && n[0].is_ascii_uppercase() { n[0] - 64 } else { return None } } };
            return Some(vec![c]);
        }
        _ => return None,
    };
    Some(s.into_bytes())
}

fn color(c: vt100::Color, bold: bool, dark: bool) -> Option<Color32> {
    const DARK: [u32; 16] = [0x2b3033, 0xf06a6a, 0x9bbf7e, 0xe3b341, 0x6ea8dc, 0xc7a3dd, 0x7fc4c9, 0xc9ced0, 0x7b8589, 0xff8f8f, 0xb8dc98, 0xf5cd6a, 0x93c4f0, 0xdcc0ee, 0xa0dde1, 0xf4f6f7];
    const LIGHT: [u32; 16] = [0x24292c, 0xb82323, 0x3f7020, 0x936200, 0x1f5fa8, 0x7a3f9d, 0x0f6b75, 0x8a9296, 0x5f686c, 0xd13b3b, 0x4f8a2a, 0xa97400, 0x2f78c8, 0x9655bb, 0x178894, 0x3a4145];
    let hex = |v: u32| Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
    Some(match c {
        vt100::Color::Default => return None,
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        vt100::Color::Idx(i @ 0..=15) => hex((if dark { DARK } else { LIGHT })[(i + if bold && i < 8 { 8 } else { 0 }) as usize]),
        vt100::Color::Idx(i @ 16..=231) => { let (i, l) = (i - 16, |v: u8| if v == 0 { 0 } else { 55 + v * 40 }); Color32::from_rgb(l(i / 36), l(i / 6 % 6), l(i % 6)) }
        vt100::Color::Idx(i) => Color32::from_gray(8 + (i - 232) * 10),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    fn wait(t: &mut Term, what: &str) { let end = Instant::now() + Duration::from_secs(8); while !t.text().contains(what) { assert!(Instant::now() < end, "no {what:?} in\n{}", t.text()); t.pump(); std::thread::sleep(Duration::from_millis(10)) } }
    fn sh() -> Term { Term::start(&Cmd::new("/bin/sh", &[]).env("PS1", "> ").env("ENV", ""), "sh", || {}).unwrap() }
    #[test] fn runs_a_shell_on_a_real_terminal() {
        let mut t = sh();
        t.send("test -t 0 && test -t 1 && echo is-$((40+2))-tty; stty size\r");
        wait(&mut t, "is-42-tty"); wait(&mut t, "24 80");
        t.resize(30, 100);
        t.send("stty size\r"); wait(&mut t, "30 100");
        // Ctrl+C stops the program, not the shell.
        t.send("echo go-$((1+2)); sleep 60\r"); wait(&mut t, "go-3"); std::thread::sleep(Duration::from_millis(300)); t.send(encode(Key::C, Modifiers::CTRL, false).unwrap());
        t.send("echo after-$((1+1))\r"); wait(&mut t, "after-2");
        // A program asking where the cursor is gets an answer.
        t.send("printf '\\033[6n'; IFS= read -r -s -d R x; echo; echo \"got-${#x}-${x#?}\"\r"); wait(&mut t, "-["); assert!(!t.text().contains("got-0"), "{}", t.text());
        t.send("exit 3\r");
        let end = Instant::now() + Duration::from_secs(5);
        while t.ended.is_none() { assert!(Instant::now() < end); t.pump(); std::thread::sleep(Duration::from_millis(10)) }
        assert_eq!(t.ended, Some(3));
    }
    #[test] fn full_screen_programs_work() {
        if !std::path::Path::new("/usr/bin/vi").exists() { return }
        let f = std::env::temp_dir().join(format!("fs-vi-{}", std::process::id()));
        let mut t = Term::start(&Cmd::new("/usr/bin/vi", &["-u", "NONE", "-n", &f.display().to_string()]), "vi", || {}).unwrap();
        wait(&mut t, "~");
        assert!(t.parser.screen().alternate_screen());
        t.send("ihello from vi"); wait(&mut t, "hello from vi");
        t.send("\x1b"); std::thread::sleep(Duration::from_millis(200)); t.send(":wq\r");
        let end = Instant::now() + Duration::from_secs(5);
        while t.ended.is_none() { assert!(Instant::now() < end, "{}", t.text()); t.pump(); std::thread::sleep(Duration::from_millis(10)) }
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "hello from vi\n");
        std::fs::remove_file(f).unwrap();
    }
    #[test] fn closing_ends_what_it_started() {
        let mut t = sh();
        t.send("sleep 77 & echo pid=$!=\r");
        let end = Instant::now() + Duration::from_secs(5);
        let pid = loop { t.pump(); if let Some(p) = t.text().split("pid=").nth(2).and_then(|s| s.split('=').next().map(String::from)) { break p } assert!(Instant::now() < end, "{}", t.text()); std::thread::sleep(Duration::from_millis(10)) };
        drop(t);
        std::thread::sleep(Duration::from_millis(200));
        assert!(Cmd::new("/bin/kill", &["-0", &pid]).output().is_err(), "{pid} is still running");
    }
    #[test] fn endless_output_does_not_fill_memory() {
        let mut t = Term::start(&Cmd::new("/usr/bin/yes", &[]), "yes", || {}).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let now = Instant::now();
        t.pump();
        assert!(now.elapsed() < Duration::from_secs(1) && t.ended.is_none());
    }
    #[test] fn keys() {
        assert_eq!(encode(Key::ArrowUp, Modifiers::NONE, true).unwrap(), b"\x1bOA");
        assert_eq!(encode(Key::ArrowUp, Modifiers::CTRL, true).unwrap(), b"\x1b[1;5A");
        assert_eq!(encode(Key::R, Modifiers::CTRL, false).unwrap(), [18]);
        assert_eq!(encode(Key::A, Modifiers::NONE, false), None);
    }
}
