//! One open file and its editor widget.
use crate::carets::{self, Caret, Dir, Op, Span};
use crate::complete::{self, Item};
use crate::classfile::Library;
use crate::fold::Folds;
use crate::lsp::{self, J};
use crate::project::{Index, Problem};
use crate::syntax::{self, Kind, Lang};
use eframe::egui::{self, Color32, Event, FontId, Key, Modifiers, Rect, Stroke, pos2, vec2};
use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub struct Popup { items: Vec<Item>, sel: usize }

pub struct Buffer {
    pub path: PathBuf, pub text: String, pub lang: Lang,
    saved: String, mtime: Option<SystemTime>,
    pub conflict: bool,
    pub cursor: usize, sel_from: usize,
    /// 1-based line and column to jump to on the next frame.
    pub goto: Option<(usize, usize)>,
    /// Set when the jump comes from the layout editor. The focus then follows a frame later, and only if no field there has it.
    calm: bool,
    popup: Option<Popup>,
    accepted: bool,
    /// The text the breakpoints were last lined up with.
    marked: String,
    /// Set when a language server should be asked for completions, or for the documentation at a byte offset.
    pub ask: bool, ask_open: bool, pub hover: Option<usize>,
    /// An accepted entry whose imports the server still has to look up, with its line.
    pub picked: Option<(usize, J)>,
    remote: (usize, Vec<Item>), tip: Option<(usize, String)>, rest: Option<usize>,
    /// Highlighted text. The laid-out galley is not kept, because egui may rebuild its font texture at any time.
    job: Option<(u64, LayoutJob)>,
    /// Further cursors beside the one egui handles.
    more: Vec<Caret>,
    /// The cursor from before a click with Alt, and whether it has been kept. egui moves its own a frame after the press.
    alt: Option<(Caret, bool)>,
    /// Scrolls to the cursor after an edit that egui did not make itself.
    reveal: bool,
    pub folds: Folds,
}

/// Breakpoints of one file, those the running app has accepted, and the line it is stopped at.
#[derive(Default)]
pub struct Marks { pub breaks: BTreeSet<usize>, pub live: Option<BTreeSet<usize>>, pub exec: Option<usize>, pub toggled: bool }

pub struct Theme { pub dark: bool, pub size: f32 }

impl Theme {
    pub fn color(&self, k: Kind) -> Color32 {
        let c = |d: u32, l: u32| { let v = if self.dark { d } else { l }; Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8) };
        match k {
            Kind::Text => c(0xd3d7d9, 0x24292c), Kind::Keyword => c(0xe08a63, 0xa8401c), Kind::Type => c(0x7fc4c9, 0x0f6b75),
            Kind::Str => c(0x9bbf7e, 0x3f7020), Kind::Num => c(0xc7a3dd, 0x7a3f9d), Kind::Comment => c(0x7b8589, 0x737d81),
            Kind::Annotation => c(0xd8bd6a, 0x806000), Kind::Tag => c(0xe08a63, 0xa8401c), Kind::Attr => c(0x7fc4c9, 0x0f6b75), Kind::Func => c(0xe3cf94, 0x6b5300),
        }
    }
}

/// Selects the next place with the same text. With Shift, all of them.
pub const NEXT: (Modifiers, Key) = if cfg!(target_os = "macos") { (Modifiers::CTRL, Key::G) } else { (Modifiers::ALT, Key::J) };

const BREAK: Color32 = Color32::from_rgb(0xd9, 0x4a, 0x4a);

fn mtime(p: &Path) -> Option<SystemTime> { std::fs::metadata(p).and_then(|m| m.modified()).ok() }
fn byte(s: &str, ch: usize) -> usize { s.char_indices().nth(ch).map_or(s.len(), |x| x.0) }
fn chars(s: &str) -> usize { s.chars().count() }
fn changed_by(r: &egui::Response, typed: bool) -> bool { typed || r.changed() }

impl Buffer {
    pub fn open(path: &Path) -> Result<Buffer, String> {
        let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
        if len > 5_000_000 { return Err("This file is over 5 MB, too large for the editor.".into()) }
        let text = std::fs::read_to_string(path).map_err(|e| if e.kind() == std::io::ErrorKind::InvalidData { "This is a binary file.".into() } else { e.to_string() })?;
        Ok(Buffer { path: path.into(), lang: Lang::of(path), saved: text.clone(), text, mtime: mtime(path), conflict: false, cursor: 0, sel_from: 0, goto: None, calm: false, popup: None, accepted: false, marked: String::new(), ask: false, ask_open: false, hover: None, picked: None, remote: (0, vec![]), tip: None, rest: None, job: None, more: vec![], alt: None, reveal: false, folds: Folds::default() })
    }
    pub fn dirty(&self) -> bool { self.text != self.saved }
    pub fn name(&self) -> String { self.path.file_name().unwrap_or_default().to_string_lossy().into() }
    /// Ok(false) means the file changed on disk and nothing was written.
    pub fn save(&mut self, force: bool) -> Result<bool, String> {
        if !force && !self.dirty() { return Ok(true) }
        if !force && mtime(&self.path) != self.mtime { self.conflict = true; return Ok(false) }
        std::fs::write(&self.path, &self.text).map_err(|e| format!("Could not save {}: {e}", self.path.display()))?;
        self.saved = self.text.clone();
        self.mtime = mtime(&self.path);
        self.conflict = false;
        Ok(true)
    }
    pub fn reload(&mut self) {
        if let Ok(t) = std::fs::read_to_string(&self.path) { self.text = t.clone(); self.saved = t; }
        self.mtime = mtime(&self.path);
        self.conflict = false;
    }
    /// Picks up edits made by other programs without losing unsaved work.
    pub fn check_disk(&mut self) {
        let m = mtime(&self.path);
        if m.is_none() || m == self.mtime { return }
        if self.dirty() { self.conflict = true } else { self.reload() }
    }
    pub fn line_col(&self) -> (usize, usize) {
        let before = &self.text[..byte(&self.text, self.cursor)];
        (before.matches('\n').count() + 1, chars(before.rsplit('\n').next().unwrap_or("")) + 1)
    }
    pub fn word(&self) -> &str { complete::word_at(&self.text, byte(&self.text, self.cursor)) }
    pub fn selection(&self) -> &str { &self.text[byte(&self.text, self.cursor.min(self.sel_from))..byte(&self.text, self.cursor.max(self.sel_from))] }
    pub fn id(&self) -> egui::Id { egui::Id::unique(("editor", &self.path)) }

    fn set_cursor(&mut self, ctx: &egui::Context, from: usize, to: usize) {
        let mut s = egui::TextEdit::load_state(ctx, self.id()).unwrap_or_default();
        s.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(egui::text::CharIndex(from)), CCursor::new(egui::text::CharIndex(to)))));
        egui::TextEdit::store_state(ctx, self.id(), s);
        (self.sel_from, self.cursor) = (from, to);
        self.more.clear();
    }
    fn set_carets(&mut self, ctx: &egui::Context, mut v: Vec<Caret>) {
        let first = v.remove(0);
        self.set_cursor(ctx, first.0, first.1);
        self.more = v;
        self.reveal = true;
        ctx.request_repaint();
    }
    fn carets(&self) -> Vec<Caret> { std::iter::once((self.sel_from, self.cursor)).chain(self.more.iter().copied()).collect() }
    /// Selects the word at the cursor, then the next place with the same text as well, or all of them at once.
    pub fn occurrence(&mut self, ctx: &egui::Context, all: bool) {
        let mut v = self.carets();
        if v[0].0 == v[0].1 {
            let w = carets::word_around(&self.text, self.cursor);
            if w.0 == w.1 { return }
            v[0] = w;
            if !all { return self.set_carets(ctx, v) }
        }
        let same = carets::same(&self.text, v[0]);
        let has = |c: &Caret, v: &[Caret]| v.iter().any(|x| (x.0.min(x.1), x.0.max(x.1)) == *c);
        if all { let rest: Vec<Caret> = same.into_iter().filter(|c| !has(c, &v[..1])).collect(); v.truncate(1); v.extend(rest) }
        else if let Some(c) = same.iter().filter(|c| c.0 >= v[0].0.max(v[0].1)).chain(&same).find(|c| !has(c, &v)) { v.insert(0, *c) }
        self.set_carets(ctx, v);
    }
    pub fn add_caret(&mut self, ctx: &egui::Context, down: bool) { let mut v = self.carets(); if let Some(c) = carets::stack(&self.text, &v, down) { v.insert(0, c); self.set_carets(ctx, v) } }
    /// Tidies up XML and JSON. Ok(false) means there was nothing to do.
    pub fn format(&mut self, ctx: &egui::Context) -> Result<bool, String> {
        let values = self.path.parent().and_then(|d| d.file_name()).is_some_and(|d| d.to_string_lossy().starts_with("values"));
        let new = if self.lang == Lang::Json { crate::format::json(&self.text)? } else { crate::format::xml(&self.text, !values && self.text.contains("schemas.android.com"))? };
        if new == self.text { return Ok(false) }
        // The cursor stays behind the same visible character.
        let n = self.text[..self.cursor_byte()].chars().filter(|c| !c.is_whitespace()).count();
        let at = if n == 0 { 0 } else { new.char_indices().filter(|c| !c.1.is_whitespace()).nth(n - 1).map_or(new.len(), |c| c.0 + c.1.len_utf8()) };
        self.rewrite(ctx, new, at);
        Ok(true)
    }
    pub fn replace(&mut self, ctx: &egui::Context, from: usize, to: usize, with: &str) {
        let (a, b) = (byte(&self.text, from), byte(&self.text, to));
        self.text.replace_range(a..b, with);
        let c = from + chars(with);
        self.set_cursor(ctx, c, c);
    }
    /// Takes over a changed text as one undo step and puts the cursor at a byte offset.
    pub fn rewrite(&mut self, ctx: &egui::Context, text: String, at: usize) {
        let mut s = egui::TextEdit::load_state(ctx, self.id()).unwrap_or_default();
        let c = |i: usize| CCursor::new(egui::text::CharIndex(i));
        let mut u = s.undoer();
        u.add_undo(&(CCursorRange::two(c(self.sel_from), c(self.cursor)), std::mem::replace(&mut self.text, text)));
        s.set_undoer(u);
        egui::TextEdit::store_state(ctx, self.id(), s);
        self.show_at(ctx, at);
    }
    /// Jumps to a byte offset without taking the keyboard from a field that has it.
    pub fn show_at(&mut self, ctx: &egui::Context, at: usize) {
        self.select(ctx, at..at);
        self.calm = true;
        ctx.request_repaint();
    }
    pub fn select(&mut self, ctx: &egui::Context, bytes: std::ops::Range<usize>) {
        let a = chars(&self.text[..bytes.start]);
        let b = a + chars(&self.text[bytes.clone()]);
        self.set_cursor(ctx, a, b);
        let (line, col) = self.line_col();
        self.goto = Some((line, col));
        self.set_cursor(ctx, a, b);
    }
    pub fn offer_imports(&mut self, lib: &Library) -> bool {
        let items = complete::import_choices(self.word(), lib);
        let any = !items.is_empty();
        self.popup = any.then_some(Popup { items, sel: 0 });
        any
    }

    fn accept(&mut self, ctx: &egui::Context) {
        let Some(p) = self.popup.take() else { return };
        self.accepted = true;
        let item = &p.items[p.sel];
        let at = byte(&self.text, self.cursor);
        let start = complete::word_start(&self.text, at);
        let end = if self.word() == item.label { start + item.label.len() } else { at };
        if let Some(raw) = item.remote.as_ref().map(|r| r.1.clone()) {
            // The server may replace more than the word, such as a whole dotted name.
            let from = [raw.at("textEdit.range.start"), raw.at("textEdit.insert.start")].into_iter().find(|p| p.some()).map_or(start, |p| lsp::offset(&self.text, p)).min(at);
            let line = self.text[..from].matches('\n').count();
            let mut insert = item.insert.clone();
            if insert.ends_with("()") && self.text[end..].starts_with('(') { insert.truncate(insert.len() - 2) }
            self.text.replace_range(from..end.max(from), &insert);
            let c = chars(&self.text[..from + insert.len()]);
            self.set_cursor(ctx, c, c);
            let more = lsp::above(&raw, line);
            if raw.at("additionalTextEdits").arr().is_empty() { self.picked = Some((line, raw)) } else { self.extra(ctx, line, &more) }
            return;
        }
        self.text.replace_range(start..end, &item.insert);
        let mut c = start + item.insert.len();
        if item.insert.ends_with("=\"\"") { c -= 1 }
        if let Some((pos, line)) = item.import.as_ref().and_then(|f| complete::import_edit(&self.text, f, self.lang)) {
            self.text.insert_str(pos, &line);
            if pos <= c { c += line.len() }
        }
        let c = chars(&self.text[..c]);
        self.set_cursor(ctx, c, c);
    }

    /// Adds edits above `line`, such as an import, and keeps the cursor on its text.
    pub fn extra(&mut self, ctx: &egui::Context, line: usize, edits: &[J]) {
        if edits.is_empty() || self.line_col().0 <= line { return }
        let before = chars(&self.text);
        self.text = lsp::apply(&self.text, edits);
        let c = (self.cursor + chars(&self.text)).saturating_sub(before);
        self.set_cursor(ctx, c, c);
    }
    #[cfg(test)]
    pub fn choices(&self) -> Vec<(String, bool, Option<String>)> { self.popup.iter().flat_map(|p| p.items.iter().take(5).map(|i| (i.label.clone(), i.remote.is_some(), i.import.clone()))).collect() }
    pub fn cursor_byte(&self) -> usize { byte(&self.text, self.cursor) }
    /// Takes completions the server found for byte offset `at`, unless the person has moved on.
    pub fn offer(&mut self, at: usize, items: Vec<Item>, ix: &Index, lib: &Library) {
        let now = self.cursor_byte();
        if at > now || !self.text.is_char_boundary(at) || complete::word_start(&self.text, at) != complete::word_start(&self.text, now) || self.accepted || (self.popup.is_none() && !self.ask_open) { return }
        let picked = self.popup.as_ref().filter(|p| p.sel > 0).map(|p| p.items[p.sel].label.clone());
        self.remote = (complete::word_start(&self.text, at), items);
        self.suggest(ix, lib, true);
        self.ask = false;
        if let (Some(l), Some(p)) = (picked, &mut self.popup) { p.sel = p.items.iter().position(|i| i.label == l).unwrap_or(0) }
    }
    pub fn tell(&mut self, at: usize, text: String) { if self.rest == Some(at) { self.tip = Some((at, text)) } }
    fn lines_selected(&self) -> std::ops::Range<usize> {
        let (a, b) = (byte(&self.text, self.cursor.min(self.sel_from)), byte(&self.text, self.cursor.max(self.sel_from)));
        let s = self.text[..a].rfind('\n').map_or(0, |i| i + 1);
        // A selection ending at the start of a line does not include that line.
        let b = if b > a && self.text[..b].ends_with('\n') { b - 1 } else { b };
        s..self.text[b..].find('\n').map_or(self.text.len(), |i| b + i)
    }
    pub fn toggle_comment(&mut self, ctx: &egui::Context) {
        let r = self.lines_selected();
        let block = &self.text[r.clone()];
        let new = if let Some(c) = self.lang.line_comment() {
            let body = |l: &str| !l.trim().is_empty();
            let all = block.lines().filter(|l| body(l)).all(|l| l.trim_start().starts_with(c));
            let pad = block.lines().filter(|l| body(l)).map(|l| l.len() - l.trim_start().len()).min().unwrap_or(0);
            block.split('\n').map(|l| if !body(l) { l.to_string() } else if all {
                let i = l.find(c).unwrap();
                format!("{}{}", &l[..i], l[i + c.len()..].strip_prefix(' ').unwrap_or(&l[i + c.len()..]))
            } else { format!("{}{c} {}", &l[..pad], &l[pad..]) }).collect::<Vec<_>>().join("\n")
        } else if self.lang == Lang::Xml {
            let t = block.trim();
            match t.strip_prefix("<!--").and_then(|t| t.strip_suffix("-->")) { Some(i) => block.replace(t, i.trim()), None => block.replace(t, &format!("<!-- {t} -->")) }
        } else { return };
        let many = self.cursor != self.sel_from;
        let a = chars(&self.text[..r.start]);
        let old_len = chars(block);
        self.replace(ctx, a, a + old_len, &new);
        let end = a + chars(&new);
        self.set_cursor(ctx, if many { a } else { end }, end);
    }
    pub fn duplicate_line(&mut self, ctx: &egui::Context) {
        let r = self.lines_selected();
        let copy = format!("\n{}", &self.text[r.clone()]);
        let (c, n) = (self.cursor, chars(&copy));
        self.text.insert_str(r.end, &copy);
        self.set_cursor(ctx, c + n, c + n);
    }
    fn newline(&mut self, ctx: &egui::Context) {
        let (a, b) = (self.cursor.min(self.sel_from), self.cursor.max(self.sel_from));
        let (ba, bb) = (byte(&self.text, a), byte(&self.text, b));
        let (s, back) = carets::enter(&self.text, ba, bb, self.lang);
        let c = a + chars(&s) - back;
        self.replace(ctx, a, b, &s);
        self.set_cursor(ctx, c, c);
    }

    /// Indents or unindents the selected lines.
    fn indent(&mut self, ctx: &egui::Context, more: bool) {
        let r = self.lines_selected();
        let block = &self.text[r.clone()];
        let new = block.split('\n').map(|l| if more { if l.is_empty() { String::new() } else { format!("    {l}") } } else { let n = l.bytes().take(4).take_while(|b| *b == b' ').count(); l[if n == 0 && l.starts_with('\t') { 1 } else { n }..].to_string() }).collect::<Vec<_>>().join("\n");
        let (a, old) = (chars(&self.text[..r.start]), chars(block));
        let end = a + chars(&new);
        let one = self.cursor == self.sel_from;
        let at = (self.cursor + chars(&new)).saturating_sub(old).max(a);
        self.replace(ctx, a, a + old, &new);
        if one { self.set_cursor(ctx, at, at) } else { self.set_cursor(ctx, a, end) }
    }
    /// Sends typing and cursor keys to all cursors. Anything else reaches egui, and leaves only its own cursor.
    fn many(&mut self, ui: &egui::Ui, ctx: &egui::Context) -> bool {
        let (mut ops, mut copy, mut stop) = (vec![], false, false);
        let some = self.carets().iter().any(|c| c.0 != c.1);
        ui.input_mut(|i| i.events.retain(|e| {
            match e {
                Event::Text(t) if !t.is_empty() && t != "\n" && t != "\r" => ops.push(Op::Insert(t.clone())),
                Event::Paste(t) => ops.push(Op::Paste(t.clone())),
                Event::Copy => copy = true,
                Event::Cut => { copy = true; if some { ops.push(Op::Insert(String::new())) } }
                Event::Key { key, pressed: true, modifiers: m, .. } => {
                    let span = if m.alt || (m.ctrl && !cfg!(target_os = "macos")) { Span::Word } else if m.command { Span::Line } else { Span::Char };
                    match key {
                        Key::Escape => stop = true,
                        Key::Enter if !m.alt && !m.command => ops.push(Op::Enter),
                        Key::Tab if !m.any() => ops.push(Op::Insert("    ".into())),
                        Key::Backspace => ops.push(Op::Remove(Dir::Left, span)),
                        Key::Delete => ops.push(Op::Remove(Dir::Right, span)),
                        Key::ArrowLeft => ops.push(Op::Move(Dir::Left, span, m.shift)),
                        Key::ArrowRight => ops.push(Op::Move(Dir::Right, span, m.shift)),
                        Key::Home if !m.command => ops.push(Op::Move(Dir::Home, span, m.shift)),
                        Key::End if !m.command => ops.push(Op::Move(Dir::End, span, m.shift)),
                        Key::ArrowUp if span == Span::Char => ops.push(Op::Move(Dir::Up, span, m.shift)),
                        Key::ArrowDown if span == Span::Char => ops.push(Op::Move(Dir::Down, span, m.shift)),
                        _ => return true,
                    }
                }
                _ => return true,
            }
            false
        }));
        let mut v = self.carets();
        if copy { let t = carets::copy(&self.text, &v); if !t.is_empty() { ctx.copy_text(t) } }
        let mut changed = false;
        for o in &ops { changed |= carets::apply(&mut self.text, &mut v, o, self.lang) }
        if stop { v.truncate(1) }
        if stop || !ops.is_empty() { self.set_carets(ctx, v) }
        changed
    }

    /// Handles keys that a plain text box would treat differently. Returns true if text changed.
    fn keys(&mut self, ui: &egui::Ui, ctx: &egui::Context) -> bool {
        let hit = |m, k| ui.input_mut(|i| i.consume_key(m, k));
        if let Some(p) = &mut self.popup {
            if hit(Modifiers::NONE, Key::Escape) { self.popup = None; self.ask_open = false; return false }
            if hit(Modifiers::NONE, Key::ArrowDown) { p.sel = (p.sel + 1) % p.items.len(); return false }
            if hit(Modifiers::NONE, Key::ArrowUp) { p.sel = (p.sel + p.items.len() - 1) % p.items.len(); return false }
            if hit(Modifiers::NONE, Key::Enter) || hit(Modifiers::NONE, Key::Tab) { self.accept(ctx); return true }
        }
        let (m, k) = NEXT;
        if hit(m | Modifiers::SHIFT, k) { self.occurrence(ctx, true); return false }
        if hit(m, k) { self.occurrence(ctx, false); return false }
        for (k, down) in [(Key::ArrowUp, false), (Key::ArrowDown, true)] { if hit(Modifiers::COMMAND | Modifiers::ALT, k) { self.add_caret(ctx, down); return false } }
        if !self.more.is_empty() && self.many(ui, ctx) { return true }
        if !self.more.is_empty() { return false }
        if hit(Modifiers::NONE, Key::Enter) { self.newline(ctx); return true }
        if hit(Modifiers::SHIFT, Key::Tab) { self.indent(ctx, false); return true }
        if hit(Modifiers::NONE, Key::Tab) {
            if self.selection().contains('\n') { self.indent(ctx, true) } else { let (a, b) = (self.cursor.min(self.sel_from), self.cursor.max(self.sel_from)); self.replace(ctx, a, b, "    ") }
            return true;
        }
        if hit(Modifiers::COMMAND, Key::Slash) { self.toggle_comment(ctx); return true }
        if hit(Modifiers::COMMAND, Key::D) { self.duplicate_line(ctx); return true }
        if self.cursor != self.sel_from || !matches!(self.lang, Lang::Kotlin | Lang::Java | Lang::Json | Lang::Xml) { return false }
        // Pair brackets and quotes, and step over a closer that is already there.
        let typed = ui.input(|i| { let mut t = i.events.iter().filter_map(|e| if let Event::Text(t) = e { Some(t.clone()) } else { None }); t.next().filter(|_| t.next().is_none()) });
        let Some(t) = typed.filter(|t| t.len() == 1) else { return false };
        let ch = t.chars().next().unwrap();
        let next = self.text[byte(&self.text, self.cursor)..].chars().next();
        let prev = self.text[..byte(&self.text, self.cursor)].chars().next_back();
        let eat = || ui.input_mut(|i| i.events.retain(|e| !matches!(e, Event::Text(_))));
        if next == Some(ch) && matches!(ch, ')' | ']' | '}' | '"') { eat(); let c = self.cursor + 1; self.set_cursor(ctx, c, c); return false }
        let close = match ch { '(' => ')', '[' => ']', '{' => '}', '"' => '"', _ => return false };
        let room = next.is_none_or(|c| c.is_whitespace() || matches!(c, ')' | ']' | '}' | ',' | ';' | '>' | '/'));
        if !room || (ch == '"' && prev.is_some_and(|p| p.is_alphanumeric() || p == '"')) { return false }
        eat();
        let c = self.cursor;
        self.replace(ctx, c, c, &format!("{ch}{close}"));
        self.set_cursor(ctx, c + 1, c + 1);
        true
    }

    pub fn show(&mut self, ui: &mut egui::Ui, th: &Theme, ix: &Index, lib: &Library, problems: &[Problem], marks: &mut Marks) {
        let ctx = ui.ctx().clone();
        let id = self.id();
        let font = FontId::monospace(th.size);
        let focused = ctx.memory(|m| m.has_focus(id));
        let mut typed = false;
        let before = self.text.len();
        if focused {
            typed = self.keys(ui, &ctx);
            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Space)) { self.suggest(ix, lib, true) }
        } else { self.popup = None }
        self.folds.sync(&self.text, self.lang);
        if let Some((l, c)) = self.goto {
            self.folds.reveal(l);
            let at: usize = self.text.split_inclusive('\n').take(l.max(1) - 1).map(chars).sum();
            let len = self.text.split('\n').nth(l.max(1) - 1).map_or(0, chars);
            let at = (at + (c.max(1) - 1).min(len)).min(chars(&self.text));
            // Keep a selection made by find.
            if self.cursor != at || self.sel_from == at { self.set_cursor(&ctx, at, at) }
            if !self.calm { ctx.memory_mut(|m| m.request_focus(id)) }
        } else if std::mem::take(&mut self.calm) && ctx.memory(|m| m.focused().is_none()) { ctx.memory_mut(|m| m.request_focus(id)) }
        let lines = self.text.matches('\n').count() + 1;
        let cw = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        let gutter = cw * (lines.to_string().len().max(3) as f32) + 36.0;
        let (lang, cache, folds) = (self.lang, &mut self.job, &mut self.folds);
        let key = (th.dark as u64) | ((th.size * 10.0) as u64) << 1;
        let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _w: f32| {
            let s = buf.as_str();
            folds.sync(s, lang);
            let key = key | folds.rev << 16;
            if !cache.as_ref().is_some_and(|(k, j)| *k == key && j.text == s) {
                let mut job = LayoutJob::default();
                let normal = |k| TextFormat::simple(FontId::monospace(th.size), th.color(k));
                // Folded lines stay in the text, so that positions keep their meaning, but take no room.
                let none = TextFormat { line_height: Some(0.0), ..TextFormat::simple(FontId::monospace(0.1), Color32::TRANSPARENT) };
                let hidden = folds.hidden(s);
                let mut h = hidden.iter().peekable();
                for (mut r, k) in syntax::lex(s, lang) {
                    while !r.is_empty() {
                        while h.next_if(|x| x.end <= r.start).is_some() {}
                        let (end, off) = match h.peek() { Some(x) if x.start <= r.start => (x.end.min(r.end), true), Some(x) => (x.start.min(r.end), false), None => (r.end, false) };
                        job.append(&s[r.start..end], 0.0, if off { none.clone() } else { normal(k) });
                        r.start = end;
                    }
                }
                job.append("", 0.0, normal(Kind::Text));
                job.wrap.max_width = f32::INFINITY;
                *cache = Some((key, job));
            }
            let job = cache.as_ref().unwrap().1.clone();
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let clip = ui.available_rect_before_wrap();
        let goto = self.goto.take();
        let bg = ui.visuals().extreme_bg_color;
        let was = (self.sel_from, self.cursor);
        let added = focused && ui.input(|i| i.events.iter().any(|e| matches!(e, Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers } if modifiers.alt && clip.contains(*pos) && pos.x > clip.left() + gutter)));
        let nav = ui.input(|i| [Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight].into_iter().find(|k| i.key_pressed(*k)).map(|k| (k, i.modifiers.shift)));
        let reveal = std::mem::take(&mut self.reveal) || typed;
        let text = &mut self.text;
        let out = egui::ScrollArea::both().id_salt(id).auto_shrink([false, false]).show(ui, |ui| {
            let out = egui::TextEdit::multiline(text).id(id).code_editor().event_filter(egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }).font(font.clone())
                .frame(egui::Frame::NONE.fill(bg).inner_margin(egui::Margin { left: gutter.min(127.0) as i8, right: 8, top: 4, bottom: 80 })).desired_width(f32::INFINITY).min_size(ui.available_size()).layouter(&mut layouter).show(ui);
            if let (Some(_), Some(c)) = (goto, out.cursor_range) {
                ui.scroll_to_rect(out.galley.pos_from_cursor(c.primary).translate(out.galley_pos.to_vec2()), Some(egui::Align::Center));
            } else if let (true, Some(c)) = (reveal, out.cursor_range) { ui.scroll_to_rect(out.galley.pos_from_cursor(c.primary).translate(out.galley_pos.to_vec2()), None) }
            out
        }).inner;
        if let Some(r) = out.cursor_range { (self.sel_from, self.cursor) = (r.secondary.index.0, r.primary.index.0) }
        let now = (self.sel_from, self.cursor);
        let down = ui.input(|i| i.pointer.any_down());
        if added { self.alt = Some((was, false)) }
        if let Some((old, kept)) = &mut self.alt {
            if now != *old && !*kept { self.more.retain(|c| *c != now); self.more.push(*old); *kept = true }
            if !down && !added { self.alt = None }
        } else if out.response.changed() || now != was { self.more.clear() }
        if !self.folds.on.is_empty() {
            let row = |c: usize| out.galley.layout_from_cursor(CCursor::new(egui::text::CharIndex(c))).row;
            if let Some((first, last)) = self.folds.hides(row(self.cursor) + 1) {
                let ahead = self.cursor > was.1;
                match nav {
                    // The arrow keys step over a folded block. Everything else opens it.
                    Some((k, shift)) if !changed_by(&out.response, typed) && (!ahead || last < out.galley.rows.len()) => {
                        let line = if ahead { last } else { first - 1 };
                        let start: usize = out.galley.rows[..line].iter().map(|r| r.char_count_including_newline().0).sum();
                        let len = out.galley.rows[line].char_count_excluding_newline().0;
                        let was_col = out.galley.layout_from_cursor(CCursor::new(egui::text::CharIndex(was.1))).column.0;
                        let c = start + match k { Key::ArrowUp | Key::ArrowDown => was_col.min(len), Key::ArrowRight => 0, _ => len };
                        self.set_cursor(&ctx, if shift { self.sel_from } else { c }, c);
                        self.reveal = true;
                    }
                    _ => { self.folds.reveal(row(self.cursor) + 1); }
                }
                ctx.request_repaint();
            }
            for c in self.more.clone() { if self.folds.reveal(row(c.1) + 1) { ctx.request_repaint() } }
        }
        let changed = typed || self.text.len() != before || out.response.changed();
        if changed { self.ask_open = false; if self.remote.0 != complete::word_start(&self.text, byte(&self.text, self.cursor)) { self.remote.1.clear() } }
        // Resting the pointer on a word asks for its documentation, and shows errors on its line.
        let still = ui.input(|i| i.pointer.time_since_last_movement()) > 0.45;
        let over = out.response.hover_pos().filter(|p| p.x > clip.left() + gutter && self.popup.is_none());
        if let (true, Some(m)) = (still, over) {
            let c = out.galley.cursor_from_pos(m - out.galley_pos);
            let row = out.galley.layout_from_cursor(c).row;
            let on_text = out.galley.rows.get(row).is_some_and(|r| { let r = r.rect().translate(out.galley_pos.to_vec2()); r.contains(m) });
            let at = byte(&self.text, c.index.0);
            if on_text && self.rest.is_none() { self.rest = Some(at); if !complete::word_at(&self.text, at).is_empty() { self.hover = Some(at) } }
            let mut t: Vec<&str> = problems.iter().filter(|p| on_text && p.line == row + 1).map(|p| p.msg.as_str()).collect();
            if let Some((a, s)) = &self.tip && self.rest == Some(*a) { t.push(s) }
            if !t.is_empty() {
                let t = t.join("\n\n");
                egui::Area::new(id.with("tip")).order(egui::Order::Tooltip).interactable(false).fixed_pos(m + vec2(10.0, 16.0)).constrain_to(ctx.content_rect()).show(&ctx, |ui| egui::Frame::popup(ui.style()).show(ui, |ui| { ui.set_max_width(560.0); ui.label(egui::RichText::new(t).monospace()); }));
            }
        } else {
            (self.rest, self.tip) = (None, None);
            if over.is_some() { ctx.request_repaint_after(std::time::Duration::from_millis(480)) }
        }

        // Gutter, current line and problem marks are painted over the scrolled text.
        let p = ui.painter().with_clip_rect(clip);
        p.rect_filled(Rect::from_min_size(clip.min, vec2(gutter - 8.0, clip.height())), 0, bg);
        let cur = out.cursor_range.map(|c| out.galley.layout_from_cursor(c.primary).row);
        if !marks.breaks.is_empty() && self.marked != self.text {
            if !self.marked.is_empty() { marks.breaks = crate::debug::follow(&marks.breaks, &self.marked, &self.text) }
            self.marked.clone_from(&self.text);
        }
        if matches!(self.lang, Lang::Kotlin | Lang::Java) {
            let g = ui.interact(Rect::from_min_size(clip.min, vec2(gutter - 8.0, clip.height())), id.with("gutter"), egui::Sense::click());
            let at = |pos: egui::Pos2| out.galley.rows.iter().position(|r| { let r = r.rect().translate(out.galley_pos.to_vec2()); r.top() <= pos.y && pos.y < r.bottom() });
            if let Some(i) = g.hover_pos().and_then(at) {
                let y = out.galley_pos.y + out.galley.rows[i].rect().center().y;
                p.circle_stroke(pos2(clip.left() + 8.0, y), 4.5, Stroke::new(1.0, BREAK));
                if g.clicked() { marks.toggled = true; if !marks.breaks.remove(&(i + 1)) { marks.breaks.insert(i + 1); } self.marked.clone_from(&self.text) }
            }
        }
        let inside = p.with_clip_rect(Rect::from_min_max(pos2(clip.left() + gutter - 8.0, clip.top()), clip.max));
        if !self.more.is_empty() {
            let mut at = 0;
            for row in &out.galley.rows {
                let (n, all) = (row.char_count_excluding_newline().0, row.char_count_including_newline().0);
                let rect = row.rect().translate(out.galley_pos.to_vec2());
                let x = |c: usize| rect.left() + row.x_offset(egui::text::CharIndex(c - at));
                if rect.height() > 0.0 && rect.bottom() > clip.top() && rect.top() < clip.bottom() {
                    for (from, to) in &self.more {
                        let (a, b) = (from.min(to), from.max(to));
                        if a != b && *a <= at + n && *b > at { let end = if *b > at + n { x(at + n) + 4.0 } else { x(*b) }; inside.rect_filled(Rect::from_x_y_ranges(x((*a).max(at))..=end, rect.y_range()), 0, ui.visuals().selection.bg_fill.gamma_multiply(0.45)); }
                        if (at..=at + n).contains(to) { inside.vline(x(*to), rect.y_range(), ui.visuals().text_cursor.stroke); }
                    }
                }
                at += all;
            }
        }
        let mut toggle = None;
        for (i, row) in out.galley.rows.iter().enumerate() {
            if row.rect().height() == 0.0 { continue }
            let y = out.galley_pos.y + row.rect().center().y;
            if y < clip.top() - 20.0 { continue }
            if y > clip.bottom() + 20.0 { break }
            let prob = problems.iter().filter(|p| p.line == i + 1).max_by_key(|p| p.error);
            if marks.exec == Some(i + 1) { p.rect_filled(Rect::from_x_y_ranges(clip.x_range(), out.galley_pos.y + row.rect().top()..=out.galley_pos.y + row.rect().bottom()), 0, crate::app::ACCENT.gamma_multiply(0.28)); }
            if marks.breaks.contains(&(i + 1)) {
                // Hollow while an attached app has not loaded code for this line.
                let o = pos2(clip.left() + 8.0, y);
                if marks.live.as_ref().is_none_or(|l| l.contains(&(i + 1))) { p.circle_filled(o, 5.0, BREAK); } else { p.circle_stroke(o, 4.5, Stroke::new(1.5, BREAK)); }
            }
            let c = if Some(i) == cur { ui.visuals().text_color() } else { ui.visuals().weak_text_color() };
            p.text(pos2(clip.left() + gutter - 26.0, y), egui::Align2::RIGHT_CENTER, i + 1, FontId::monospace(th.size * 0.9), c);
            if let Some(last) = self.folds.blocks.get(&(i + 1)) {
                let shut = self.folds.on.contains(&(i + 1));
                let spot = Rect::from_center_size(pos2(clip.left() + gutter - 16.0, y), vec2(14.0, th.size * 1.3));
                let r = ui.interact(spot.intersect(clip), id.with(("fold", i)), egui::Sense::click());
                let o = spot.center();
                let c = if r.hovered() || shut { ui.visuals().text_color() } else { ui.visuals().weak_text_color().gamma_multiply(0.6) };
                let tip = if shut { vec![o + vec2(-2.5, -4.0), o + vec2(3.0, 0.0), o + vec2(-2.5, 4.0)] } else { vec![o + vec2(-4.0, -2.5), o + vec2(4.0, -2.5), o + vec2(0.0, 3.0)] };
                p.add(egui::Shape::convex_polygon(tip, c, Stroke::NONE));
                if r.clicked() { toggle = Some(i + 1) }
                if shut {
                    // An error inside a folded block shows on its mark.
                    let bad = problems.iter().any(|p| p.error && p.line > i + 1 && p.line <= *last);
                    let c = if bad { ui.visuals().error_fg_color } else { ui.visuals().weak_text_color() };
                    let mark = Rect::from_min_size(pos2(out.galley_pos.x + row.rect().right() + 6.0, y - th.size * 0.55), vec2(th.size * 1.8, th.size * 1.1));
                    inside.rect_stroke(mark, 3, Stroke::new(1.0, c), egui::StrokeKind::Inside);
                    inside.text(mark.center(), egui::Align2::CENTER_CENTER, "…", FontId::monospace(th.size * 0.9), c);
                    let r = ui.interact(mark.intersect(inside.clip_rect()), id.with(("folded", i)), egui::Sense::click());
                    if r.clicked() { toggle = Some(i + 1) }
                    r.on_hover_text(format!("{} lines hidden", last - i - 1));
                }
            }
            if let Some(pr) = prob {
                let c = if pr.error { ui.visuals().error_fg_color } else { ui.visuals().warn_fg_color };
                let left = out.galley_pos.x + row.glyphs.iter().find(|g| !g.chr.is_whitespace()).map_or(0.0, |g| g.pos.x);
                p.with_clip_rect(Rect::from_min_max(pos2(clip.left() + gutter - 8.0, clip.top()), clip.max))
                    .hline(left..=(out.galley_pos.x + row.rect().right()).max(left + 8.0), out.galley_pos.y + row.rect().bottom(), Stroke::new(1.5, c));
                if !marks.breaks.contains(&(i + 1)) { p.circle_filled(pos2(clip.left() + 8.0, y), 3.5, c); }
                let hot = Rect::from_min_max(pos2(clip.left(), y - th.size * 0.7), pos2(clip.left() + gutter - 8.0, y + th.size * 0.7));
                ui.interact(hot, id.with(("problem", i)), egui::Sense::hover()).on_hover_text(&pr.msg);
            }
        }
        if let Some(l) = toggle { self.fold(&ctx, l) }
        // Accepting an entry finishes the word, so the list must not reopen for it.
        if std::mem::take(&mut self.accepted) || !self.more.is_empty() { self.popup = None }
        else if changed && focused {
            let at = byte(&self.text, self.cursor);
            let last = self.text[..at].chars().next_back();
            let pasted = self.text.len().abs_diff(before) > 4;
            if last.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '<' | '/' | '@' | ':')) && !pasted { self.suggest(ix, lib, false) } else { self.popup = None }
        } else if self.popup.is_some() && ui.input(|i| i.key_pressed(Key::Home) || i.key_pressed(Key::End) || i.key_pressed(Key::ArrowLeft) || i.key_pressed(Key::ArrowRight) || i.pointer.primary_clicked()) && !typed {
            // Clicking an entry is handled below, before the popup closes.
            if !ui.input(|i| i.pointer.primary_clicked()) { self.popup = None }
        }
        let at = out.cursor_range.map_or(out.galley_pos, |c| out.galley.pos_from_cursor(c.primary).left_bottom() + out.galley_pos.to_vec2());
        let mut pick = None;
        if let Some(pp) = &self.popup {
            let r = egui::Area::new(id.with("popup")).order(egui::Order::Foreground).fixed_pos(at + vec2(-4.0, 4.0)).constrain_to(ctx.content_rect()).show(&ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(520.0);
                    let first = pp.sel.saturating_sub(7);
                    for (i, it) in pp.items.iter().enumerate().skip(first).take(8) {
                        let (rect, resp) = ui.allocate_exact_size(vec2(520.0, 20.0), egui::Sense::click());
                        if i == pp.sel || resp.hovered() { ui.painter().rect_filled(rect, 3, if i == pp.sel { ui.visuals().selection.bg_fill } else { ui.visuals().widgets.hovered.bg_fill }); }
                        let p = ui.painter().with_clip_rect(rect);
                        let used = p.text(rect.left_center() + vec2(6.0, 0.0), egui::Align2::LEFT_CENTER, &it.label, FontId::monospace(12.5), ui.visuals().strong_text_color());
                        let detail = p.layout_no_wrap(it.detail.clone(), FontId::proportional(11.5), ui.visuals().weak_text_color());
                        let x = (rect.right() - 6.0 - detail.size().x).max(used.right() + 12.0);
                        p.galley(pos2(x, rect.center().y - detail.size().y / 2.0), detail, Color32::GRAY);
                        if resp.clicked() { pick = Some(i) }
                    }
                });
            });
            if pick.is_none() && ui.input(|i| i.pointer.primary_clicked()) && !r.response.contains_pointer() { self.popup = None }
        }
        if let Some(i) = pick { if let Some(p) = &mut self.popup { p.sel = i } self.accept(&ctx); ctx.memory_mut(|m| m.request_focus(id)); }
    }

    /// Folds or opens the block that starts in a line. A cursor inside moves to that line.
    fn fold(&mut self, ctx: &egui::Context, line: usize) {
        self.folds.toggle(line);
        self.leave_hidden(ctx);
        ctx.request_repaint();
    }
    fn leave_hidden(&mut self, ctx: &egui::Context) {
        self.more.clear();
        if let Some((first, _)) = self.folds.hides(self.line_col().0) { let c: usize = self.text.split_inclusive('\n').take(first).map(chars).sum::<usize>() - 1; self.set_cursor(ctx, c, c) }
    }
    /// For the menu and its shortcuts: one block at the cursor, or all of them.
    pub fn fold_at_cursor(&mut self, ctx: &egui::Context, shut: bool, all: bool) {
        self.folds.sync(&self.text, self.lang);
        if all { self.folds.all(shut) } else { self.folds.at(self.line_col().0, shut) }
        self.leave_hidden(ctx);
        ctx.request_repaint();
    }

    fn suggest(&mut self, ix: &Index, lib: &Library, explicit: bool) {
        let at = self.cursor_byte();
        let start = complete::word_start(&self.text, at);
        let mut items = vec![];
        if self.remote.0 == start {
            let mut v: Vec<(i32, &Item)> = self.remote.1.iter().filter_map(|i| Some((crate::project::fuzzy(&self.text[start..at], &i.remote.as_ref()?.0)?, i))).collect();
            v.sort_by_key(|x| -x.0);
            items = v.into_iter().take(60).map(|x| x.1.clone()).collect();
        }
        if items.is_empty() { items = complete::complete(&self.text, at, self.lang, ix, lib, explicit) }
        (self.ask, self.ask_open) = (true, true);
        self.popup = (!items.is_empty()).then_some(Popup { items, sel: 0 });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn buf(name: &str, s: &str) -> (Buffer, egui::Context) {
        let at = chars(&s[..s.find('|').unwrap()]);
        let t = s.replace('|', "");
        (Buffer { path: name.into(), lang: Lang::of(Path::new(name)), saved: t.clone(), text: t, mtime: None, conflict: false, cursor: at, sel_from: at, goto: None, calm: false, popup: None, accepted: false, marked: String::new(), ask: false, ask_open: false, hover: None, picked: None, remote: (0, vec![]), tip: None, rest: None, job: None, more: vec![], alt: None, reveal: false, folds: Folds::default() }, egui::Context::default())
    }
    fn at(b: &Buffer) -> String { let mut t = b.text.clone(); t.insert(byte(&t, b.cursor), '|'); t }
    #[test] fn enter_indents() {
        let (mut b, c) = buf("a.kt", "é\n    fun a() {|}");
        b.newline(&c);
        assert_eq!(at(&b), "é\n    fun a() {\n        |\n    }");
        let (mut b, c) = buf("a.xml", "<a>|</a>");
        b.newline(&c);
        assert_eq!(at(&b), "<a>\n    |\n</a>");
    }
    #[test] fn tab_indents() {
        let (mut b, c) = buf("a.kt", "a\n\n  b|\n");
        b.sel_from = 0;
        b.indent(&c, true); assert_eq!((at(&b).as_str(), b.sel_from), ("    a\n\n      b|\n", 0));
        b.indent(&c, false); b.indent(&c, false); assert_eq!(at(&b), "a\n\nb|\n");
        b.sel_from = b.cursor;
        b.indent(&c, false); assert_eq!(at(&b), "a\n\nb|\n");
    }
    #[test] fn formatting_keeps_the_cursor() {
        let (mut b, c) = buf("a.xml", "<a><b x='1'/>|</a>");
        assert_eq!(b.format(&c), Ok(true)); assert_eq!(at(&b), "<a>\n    <b x='1' />|\n</a>\n"); assert_eq!(b.format(&c), Ok(false));
    }
    #[test] fn comments_toggle() {
        let (mut b, c) = buf("a.kt", "  x|\n");
        b.toggle_comment(&c); assert_eq!(b.text, "  // x\n");
        b.toggle_comment(&c); assert_eq!(b.text, "  x\n");
    }
    #[test] fn duplicates() { let (mut b, c) = buf("a.kt", "a\nb|\nc"); b.duplicate_line(&c); assert_eq!(at(&b), "a\nb\nb|\nc"); }
    #[test] fn accepting_adds_the_import() {
        let (mut b, c) = buf("a.kt", "package p\n\nval t: TextV|");
        b.popup = Some(Popup { sel: 0, items: vec![Item { label: "TextView".into(), detail: String::new(), insert: "TextView".into(), import: Some("android.widget.TextView".into()), remote: None }] });
        b.accept(&c);
        assert_eq!(at(&b), "package p\n\nimport android.widget.TextView\n\nval t: TextView|");
    }
    #[test] fn save_refuses_to_overwrite_outside_changes() {
        let p = std::env::temp_dir().join(format!("laghu-save-{}.kt", std::process::id()));
        std::fs::write(&p, "one").unwrap();
        let mut b = Buffer::open(&p).unwrap();
        b.text = "mine".into();
        std::fs::write(&p, "theirs").unwrap();
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
        assert_eq!(b.save(false), Ok(false));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "theirs");
        assert!(b.conflict);
        assert_eq!(b.save(true), Ok(true));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "mine");
        std::fs::remove_file(p).unwrap();
    }
}
