//! Runs external tools and streams their output to the UI thread.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

pub type JobId = u64;
pub enum Event { Out(JobId, String), Done(JobId, i32) }

pub struct Job { pub stdin: Option<ChildStdin>, child: Arc<Mutex<Child>> }

#[derive(Clone, Debug, Default)]
pub struct Cmd { pub program: PathBuf, pub args: Vec<String>, pub cwd: Option<PathBuf>, pub env: Vec<(String, String)> }

impl Cmd {
    pub fn new(program: impl AsRef<Path>, args: &[&str]) -> Cmd {
        Cmd { program: program.as_ref().into(), args: args.iter().map(|s| s.to_string()).collect(), ..Default::default() }
    }
    pub fn cwd(mut self, d: &Path) -> Cmd { self.cwd = Some(d.into()); self }
    pub fn env(mut self, k: &str, v: impl ToString) -> Cmd { self.env.push((k.into(), v.to_string())); self }
    pub fn line(&self) -> String {
        let p = self.program.file_name().unwrap_or_default().to_string_lossy().to_string();
        std::iter::once(p).chain(self.args.iter().cloned()).collect::<Vec<_>>().join(" ")
    }
    fn build(&self) -> Command {
        let mut c = Command::new(&self.program);
        c.args(&self.args).envs(self.env.iter().map(|(k, v)| (k, v)));
        if let Some(d) = &self.cwd { c.current_dir(d); }
        #[cfg(windows)]
        { use std::os::windows::process::CommandExt; c.creation_flags(0x0800_0000); }
        c
    }
    /// Runs to completion with `input`, for output that is not text.
    pub fn bytes(&self, input: &[u8]) -> Result<Vec<u8>, String> {
        let mut c = self.build().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("{}: {e}", self.program.display()))?;
        let mut w = c.stdin.take().unwrap();
        let o = std::thread::scope(|s| { s.spawn(move || { let _ = w.write_all(input); }); c.wait_with_output() }).map_err(|e| e.to_string())?;
        if o.status.success() { return Ok(o.stdout) }
        let e = String::from_utf8_lossy(if o.stderr.is_empty() { &o.stdout } else { &o.stderr }).trim().to_string();
        Err(if e.is_empty() { format!("{} failed.", self.program.file_name().unwrap_or_default().to_string_lossy()) } else { e })
    }
    /// Runs to completion. Returns stdout, or stderr as the error.
    pub fn output(&self) -> Result<String, String> {
        let o = self.build().stdin(Stdio::null()).output().map_err(|e| format!("{}: {e}", self.program.display()))?;
        let text = |b: &[u8]| String::from_utf8_lossy(b).to_string();
        if o.status.success() { Ok(text(&o.stdout)) } else {
            let e = text(&o.stderr);
            Err(if e.trim().is_empty() { text(&o.stdout) } else { e })
        }
    }
    pub fn spawn(&self, id: JobId, tx: Sender<Event>, wake: impl Fn() + Send + Clone + 'static) -> Result<Job, String> {
        let mut c = self.build();
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Own process group, so stopping a job also stops what it started.
        #[cfg(unix)]
        { use std::os::unix::process::CommandExt; c.process_group(0); }
        let mut child = c.spawn().map_err(|e| format!("Could not start {}: {e}", self.program.display()))?;
        let stdin = child.stdin.take();
        let streams: Vec<Box<dyn Read + Send>> = vec![Box::new(child.stdout.take().unwrap()), Box::new(child.stderr.take().unwrap())];
        let child = Arc::new(Mutex::new(child));
        let mut readers = vec![];
        for s in streams {
            let (tx, wake) = (tx.clone(), wake.clone());
            readers.push(std::thread::spawn(move || pump(s, |t| { let _ = tx.send(Event::Out(id, t)); wake(); })));
        }
        let ch = child.clone();
        std::thread::spawn(move || {
            for r in readers { let _ = r.join(); }
            // Poll so that stop() can take the lock while the process is still alive.
            let code = loop {
                match ch.lock().unwrap().try_wait() {
                    Ok(Some(s)) => break s.code().unwrap_or(-1),
                    Err(_) => break -1,
                    Ok(None) => {}
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            };
            let _ = tx.send(Event::Done(id, code));
            wake();
        });
        Ok(Job { stdin, child })
    }
}

/// Forwards output as it arrives, holding back only a split UTF-8 character.
fn pump(mut s: impl Read, mut f: impl FnMut(String)) {
    let (mut buf, mut held) = ([0u8; 16384], Vec::<u8>::new());
    while let Ok(n) = s.read(&mut buf) {
        if n == 0 { break }
        held.extend_from_slice(&buf[..n]);
        let cut = match std::str::from_utf8(&held) {
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            _ => held.len(),
        };
        let rest = held.split_off(cut);
        if !held.is_empty() { f(String::from_utf8_lossy(&held).to_string()) }
        held = rest;
    }
    if !held.is_empty() { f(String::from_utf8_lossy(&held).to_string()) }
}

impl Job {
    pub fn send(&mut self, line: &str) -> bool {
        self.stdin.as_mut().is_some_and(|s| writeln!(s, "{line}").and_then(|_| s.flush()).is_ok())
    }
    pub fn stop(&self) {
        let mut c = self.child.lock().unwrap();
        if !matches!(c.try_wait(), Ok(None)) { return }
        #[cfg(unix)]
        let _ = Command::new("/bin/sh").args(["-c", &format!("kill -TERM -{}", c.id())]).status(); // The shell's own kill takes a group id on every Unix.
        #[cfg(windows)]
        let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &c.id().to_string()]).status();
    }
}

/// Console text that understands partial lines, carriage returns and colour codes.
#[derive(Default)]
pub struct Console { pub lines: Vec<String>, open: bool, cr: bool, esc: Option<String> }

impl Console {
    /// Drops finished lines but keeps one that is still arriving.
    pub fn clear_done(&mut self) { let keep = self.open as usize; let n = self.lines.len().saturating_sub(keep); self.lines.drain(..n); }
    pub fn clear(&mut self) { *self = Console::default() }
    pub fn line(&mut self, s: impl Into<String>) { self.lines.push(s.into()); self.open = false; self.cr = false; }
    /// Appends output and returns the lines it completed.
    pub fn feed(&mut self, text: &str) -> Vec<String> {
        let mut done = vec![];
        for c in text.chars() {
            if let Some(e) = &mut self.esc {
                e.push(c);
                if (c.is_ascii_alphabetic() || c == '~') || e.len() > 32 { self.esc = None }
                continue;
            }
            match c {
                '\x1b' => self.esc = Some(String::new()),
                '\r' => self.cr = true,
                '\n' => {
                    if !self.open { self.lines.push(String::new()) }
                    done.push(self.lines.last().unwrap().clone());
                    self.open = false; self.cr = false;
                }
                _ => {
                    if !self.open { self.lines.push(String::new()); self.open = true }
                    else if self.cr { self.lines.last_mut().unwrap().clear() }
                    self.cr = false;
                    self.lines.last_mut().unwrap().push(c);
                }
            }
        }
        if self.lines.len() > 20_000 { self.lines.drain(..5_000); }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn console_handles_partials_cr_and_colour() {
        let mut c = Console::default();
        assert!(c.feed("Acc").is_empty());
        assert_eq!(c.feed("ept?\r\n\x1b[31mred\x1b[0m\n"), ["Accept?", "red"]);
        c.feed("10%\r20%\r");
        assert_eq!(c.lines.last().unwrap(), "20%");
    }
    #[cfg(unix)]
    #[test] fn stop_kills_children_and_reports_done() {
        let (tx, rx) = std::sync::mpsc::channel();
        let j = Cmd::new("sh", &["-c", "echo hi; sleep 30 & wait"]).spawn(7, tx, || {}).unwrap();
        assert!(matches!(rx.recv().unwrap(), Event::Out(7, t) if t == "hi\n"));
        j.stop();
        let t = std::time::Instant::now();
        assert!(matches!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), Event::Done(7, _)));
        assert!(t.elapsed().as_secs() < 5);
    }
    #[cfg(unix)]
    #[test] fn stdin_reaches_the_process() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut j = Cmd::new("sh", &["-c", "read x; echo got $x"]).spawn(1, tx, || {}).unwrap();
        assert!(j.send("y"));
        assert!(matches!(rx.recv().unwrap(), Event::Out(1, t) if t == "got y\n"));
    }
}
