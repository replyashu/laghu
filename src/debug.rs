//! Debugger. Speaks JDWP, the Java debug protocol, to an app over adb or to a plain JVM over TCP.
//! One worker thread owns the connection; the window sends it `Req` and gets `Ev` back.
use crate::{proc::Cmd, sdk};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

/// A breakpoint, with the package and file name the compiler records for its class.
#[derive(Clone, Debug, PartialEq)]
pub struct Break { pub path: PathBuf, pub line: usize, pub pkg: String, pub file: String }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step { Into = 0, Over = 1, Out = 2 }
pub enum Req { Breaks(Vec<Break>), Crashes(bool), Resume, Pause, Step(Step), Thread(u64), Frame(usize), Expand(u64), Watches(Vec<String>), Detach }

#[derive(Clone, Debug, PartialEq)]
pub struct Frame { pub class: String, pub method: String, pub pkg: String, pub file: String, pub line: usize }
#[derive(Clone, Debug, PartialEq)]
pub struct Var { pub name: String, pub kind: String, pub value: String, pub obj: Option<u64> }
#[derive(Debug)]
pub enum Ev {
    Status(String), Attached, Running,
    Paused { reason: String, thread: u64, threads: Vec<(u64, String)> },
    Frames(u64, Vec<Frame>),
    Vars { frame: usize, vars: Vec<Var>, watches: Vec<(String, Result<Var, String>)> },
    Children(u64, Vec<Var>),
    Bound(HashSet<(PathBuf, usize)>),
    Gone { why: String, bad: bool },
}
pub enum Target { Launch { adb: PathBuf, serial: String, app: String }, Attach { adb: PathBuf, serial: String, app: String }, #[cfg_attr(not(test), allow(dead_code))] Socket(String) }

enum In { Ui(Req), Event(Vec<u8>), Closed }
pub struct Session(Sender<In>);
impl Session {
    pub fn start(t: Target, first: Vec<Req>, out: impl Fn(Ev) + Send + 'static) -> Session {
        let (tx, rx) = channel();
        let own = tx.clone();
        std::thread::spawn(move || {
            let mut early = first;
            let mut undo = None;
            let r = connect(&t, &rx, &mut early, &out, &mut undo).and_then(|s| Vm::new(s, own, Box::new(out_ref(&out))).map_err(|e| e.text()).and_then(|mut vm| vm.run(early, &rx)));
            if let Some(c) = undo { let _ = Cmd::output(&c); }
            out(match r { Ok(why) => Ev::Gone { why, bad: false }, Err(why) => Ev::Gone { why, bad: true } });
        });
        Session(tx)
    }
    pub fn send(&self, r: Req) { let _ = self.0.send(In::Ui(r)); }
}
fn out_ref<'a>(f: &'a (impl Fn(Ev) + 'a)) -> impl Fn(Ev) + 'a { move |e| f(e) }

const CANCELLED: &str = "Debugging was cancelled.";
/// Waits a moment, keeping requests that arrive before the connection is up.
fn nap(rx: &Receiver<In>, early: &mut Vec<Req>) -> Result<(), String> {
    match rx.recv_timeout(Duration::from_millis(250)) {
        Ok(In::Ui(Req::Detach)) | Err(RecvTimeoutError::Disconnected) => Err(CANCELLED.into()),
        Ok(In::Ui(r)) => { early.push(r); Ok(()) }
        _ => Ok(()),
    }
}
fn handshake(addr: &str) -> std::io::Result<TcpStream> {
    let mut s = TcpStream::connect(addr)?;
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(Duration::from_secs(3)))?;
    s.write_all(b"JDWP-Handshake")?;
    let mut b = [0; 14];
    s.read_exact(&mut b)?;
    if &b != b"JDWP-Handshake" { return Err(std::io::ErrorKind::InvalidData.into()) }
    s.set_read_timeout(None)?;
    Ok(s)
}
fn connect(t: &Target, rx: &Receiver<In>, early: &mut Vec<Req>, out: &impl Fn(Ev), undo: &mut Option<Cmd>) -> Result<TcpStream, String> {
    let (adb, serial, app, launch) = match t {
        Target::Socket(a) => {
            let end = Instant::now() + Duration::from_secs(10);
            loop { match handshake(a) { Ok(s) => return Ok(s), Err(e) if Instant::now() > end => return Err(e.to_string()), Err(_) => nap(rx, early)? } }
        }
        Target::Launch { adb, serial, app } => (adb, serial, app, true),
        Target::Attach { adb, serial, app } => (adb, serial, app, false),
    };
    let sh = |a: &[&str]| { let mut v = vec!["shell"]; v.extend(a); sdk::adb(adb, serial, &v).output() };
    if launch {
        out(Ev::Status(format!("Starting {app}")));
        let o = sh(&["cmd", "package", "resolve-activity", "--brief", "-a", "android.intent.action.MAIN", "-c", "android.intent.category.LAUNCHER", app])?;
        let comp = o.lines().map(str::trim).rfind(|l| l.contains('/') && !l.contains(' ')).ok_or("The app has no launcher activity to open.")?.to_string();
        // -D makes the app wait for a debugger, so breakpoints in onCreate are hit.
        let o = sh(&["am", "start", "-S", "-D", "-n", &format!("'{comp}'")])?;
        if let Some(l) = o.lines().find(|l| l.starts_with("Error")) { return Err(l.into()) }
    }
    out(Ev::Status(format!("Connecting to {app}")));
    let end = Instant::now() + Duration::from_secs(25);
    let mut seen = false;
    while Instant::now() < end {
        if let Some(pid) = sh(&["pidof", app]).ok().and_then(|o| o.split_whitespace().last().map(String::from)) {
            seen = true;
            let port = sdk::adb(adb, serial, &["forward", "tcp:0", &format!("jdwp:{pid}")]).output()?.trim().to_string();
            let c = sdk::adb(adb, serial, &["forward", "--remove", &format!("tcp:{port}")]);
            if let Ok(s) = handshake(&format!("127.0.0.1:{port}")) { *undo = Some(c); return Ok(s) }
            let _ = c.output();
        } else if !launch { return Err(format!("{app} is not running on this device.")) }
        nap(rx, early)?;
    }
    Err(if seen { "Could not connect. Check that this is a debuggable build and that no other debugger, such as Android Studio, is attached to it.".into() } else { format!("{app} did not start.") })
}

// ---- Wire format ----

#[derive(Debug)]
enum Fail { Code(u16), Closed }
type Res<T> = Result<T, Fail>;
impl Fail {
    fn text(&self) -> String { match self { Fail::Closed => "The connection to the app was lost.".into(), Fail::Code(c) => format!("The app's debugger refused a request (JDWP error {c}).") } }
}
#[derive(Clone, Copy)]
struct Sizes { field: usize, method: usize, obj: usize, class: usize, frame: usize }

#[derive(Default)]
struct Pkt(Vec<u8>);
impl Pkt {
    fn u8(mut self, v: u8) -> Pkt { self.0.push(v); self }
    fn int(mut self, v: usize) -> Pkt { self.0.extend((v as u32).to_be_bytes()); self }
    fn long(mut self, v: u64) -> Pkt { self.0.extend(v.to_be_bytes()); self }
    fn id(mut self, v: u64, size: usize) -> Pkt { self.0.extend(&v.to_be_bytes()[8 - size..]); self }
    fn str(self, s: &str) -> Pkt { let mut p = self.int(s.len()); p.0.extend(s.as_bytes()); p }
}
/// Reads a packet. Running off the end gives zeros, so a bad reply cannot panic.
struct Rd { b: Vec<u8>, i: usize, z: Sizes }
impl Rd {
    fn num(&mut self, n: usize) -> u64 { let mut v = 0; for _ in 0..n { v = v << 8 | *self.b.get(self.i).unwrap_or(&0) as u64; self.i += 1 } v }
    fn u8(&mut self) -> u8 { self.num(1) as u8 }
    fn int(&mut self) -> usize { self.num(4) as u32 as i32 as usize }
    /// A list length, held to what the packet can contain.
    fn count(&mut self) -> usize { self.int().min(self.b.len()) }
    fn obj(&mut self) -> u64 { self.num(self.z.obj) }
    fn class(&mut self) -> u64 { self.num(self.z.class) }
    fn str(&mut self) -> String { let n = self.count(); let a = self.i.min(self.b.len()); let e = (a + n).min(self.b.len()); self.i = e; String::from_utf8_lossy(&self.b[a..e]).into() }
    fn loc(&mut self) -> Loc { self.u8(); Loc { class: self.class(), method: self.num(self.z.method), at: self.num(8) } }
    fn value(&mut self, tag: u8) -> Val {
        match tag {
            b'V' => Val::Void, b'Z' => Val::Prim("Boolean", (self.u8() != 0).to_string()), b'B' => Val::Prim("Byte", (self.u8() as i8).to_string()),
            b'C' => { let c = self.num(2) as u16; Val::Prim("Char", format!("'{}'", char::from_u32(c as u32).unwrap_or('\u{fffd}'))) }
            b'S' => Val::Prim("Short", (self.num(2) as u16 as i16).to_string()), b'I' => Val::Prim("Int", (self.num(4) as u32 as i32).to_string()), b'J' => Val::Prim("Long", (self.num(8) as i64).to_string()),
            b'F' => Val::Prim("Float", f32::from_bits(self.num(4) as u32).to_string()), b'D' => Val::Prim("Double", f64::from_bits(self.num(8)).to_string()),
            t => Val::Obj(t, self.obj()),
        }
    }
    fn tagged(&mut self) -> Val { let t = self.u8(); self.value(t) }
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Loc { class: u64, method: u64, at: u64 }
#[derive(Clone, Debug)]
enum Val { Void, Prim(&'static str, String), Obj(u8, u64) }

/// "Lcom/a/B$C;" becomes "com.a.B$C", and "[I" becomes "int[]".
fn pretty(sig: &str) -> String {
    match sig.as_bytes().first() {
        Some(b'[') => format!("{}[]", pretty(&sig[1..])),
        Some(b'L') => sig[1..].trim_end_matches(';').replace('/', "."),
        Some(b'I') => "int".into(), Some(b'J') => "long".into(), Some(b'Z') => "boolean".into(), Some(b'B') => "byte".into(), Some(b'C') => "char".into(),
        Some(b'S') => "short".into(), Some(b'F') => "float".into(), Some(b'D') => "double".into(), _ => sig.into(),
    }
}
fn short(sig: &str) -> String { pretty(sig).rsplit('.').next().unwrap_or("").into() }
fn package(sig: &str) -> String { let p = pretty(sig); p.rfind('.').map_or(String::new(), |i| p[..i].into()) }

/// Kotlin gives inlined code line numbers past the end of the file. This maps them back to the line of the call.
fn inlined(smap: &str) -> Vec<(usize, usize, usize)> {
    let Some(s) = smap.split("*S KotlinDebug").nth(1).and_then(|s| s.split("*L\n").nth(1)) else { return vec![] };
    s.lines().take_while(|l| !l.starts_with('*')).filter_map(|l| {
        let (i, o) = l.split_once(':')?;
        let from = i.split(['#', ',']).next()?.parse().ok()?;
        let mut o = o.split(',');
        let start = o.next()?.parse().ok()?;
        Some((start, o.next().and_then(|n| n.parse().ok()).unwrap_or(1), from))
    }).collect()
}

// ---- The debugger itself ----

#[derive(Clone, Default)]
struct Class { sig: String, source: String, methods: Vec<(u64, String)>, inlined: Vec<(usize, usize, usize)> }
type Vars = Vec<(u64, u64, String, String, usize)>;
struct Stop { reason: String, thread: u64 }

struct Vm<'a> {
    s: TcpStream, replies: Receiver<(u32, u16, Vec<u8>)>, next: u32, z: Sizes, out: Box<dyn Fn(Ev) + 'a>,
    classes: HashMap<u64, Class>, lines: HashMap<(u64, u64), Vec<(u64, usize)>>, vars: HashMap<(u64, u64), Vars>, fields: HashMap<u64, Vec<(u64, String)>>, names: HashMap<u64, String>,
    /// Packages being watched for new classes, and the classes of theirs that are loaded.
    watched: HashSet<String>, loaded: HashSet<u64>, prepares: Vec<usize>,
    breaks: Vec<(Break, HashMap<u64, Vec<usize>>)>,
    crash: Option<usize>, step: Option<(usize, Step, u64)>, resteps: usize,
    paused: bool, waiting: VecDeque<Stop>, thread: u64, frames: Vec<(u64, Loc)>, frame: usize, watches: Vec<String>,
}

impl<'a> Vm<'a> {
    fn new(s: TcpStream, tx: Sender<In>, out: Box<dyn Fn(Ev) + 'a>) -> Res<Vm<'a>> {
        let mut r = s.try_clone().map_err(|_| Fail::Closed)?;
        let (rtx, replies) = channel();
        std::thread::spawn(move || {
            let mut head = [0; 11];
            while r.read_exact(&mut head).is_ok() {
                let n = (u32::from_be_bytes(head[..4].try_into().unwrap()) as usize).saturating_sub(11);
                if n > 256 << 20 { break }
                let mut b = vec![0; n];
                if r.read_exact(&mut b).is_err() { break }
                let id = u32::from_be_bytes(head[4..8].try_into().unwrap());
                if head[8] & 0x80 != 0 { let _ = rtx.send((id, u16::from_be_bytes([head[9], head[10]]), b)); }
                else if (head[9], head[10]) == (64, 100) && tx.send(In::Event(b)).is_err() { break }
            }
            let _ = tx.send(In::Closed);
        });
        let z = Sizes { field: 8, method: 8, obj: 8, class: 8, frame: 8 };
        let mut vm = Vm { s, replies, next: 1, z, out, classes: HashMap::new(), lines: HashMap::new(), vars: HashMap::new(), fields: HashMap::new(), names: HashMap::new(), watched: HashSet::new(), loaded: HashSet::new(), prepares: vec![], breaks: vec![], crash: None, step: None, resteps: 0, paused: false, waiting: VecDeque::new(), thread: 0, frames: vec![], frame: 0, watches: vec![] };
        let mut r = vm.call(1, 7, Pkt::default())?;
        let mut n = || r.int().clamp(1, 8);
        vm.z = Sizes { field: n(), method: n(), obj: n(), class: n(), frame: n() };
        Ok(vm)
    }
    fn call(&mut self, set: u8, cmd: u8, p: Pkt) -> Res<Rd> {
        let id = self.next;
        self.next += 1;
        let mut b = ((p.0.len() + 11) as u32).to_be_bytes().to_vec();
        b.extend(id.to_be_bytes());
        b.extend([0, set, cmd]);
        b.extend(p.0);
        self.s.write_all(&b).map_err(|_| Fail::Closed)?;
        loop {
            let (i, code, b) = self.replies.recv_timeout(Duration::from_secs(30)).map_err(|_| Fail::Closed)?;
            if i == id { return if code == 0 { Ok(Rd { b, i: 0, z: self.z }) } else { Err(Fail::Code(code)) } }
        }
    }
    /// Like `call`, but a refusal is only a missing answer. Native methods and stripped classes refuse often.
    fn ask(&mut self, set: u8, cmd: u8, p: Pkt) -> Res<Option<Rd>> { match self.call(set, cmd, p) { Ok(r) => Ok(Some(r)), Err(Fail::Code(_)) => Ok(None), Err(e) => Err(e) } }
    fn cls(&self, c: u64) -> Pkt { Pkt::default().id(c, self.z.class) }
    fn obj(&self, o: u64) -> Pkt { Pkt::default().id(o, self.z.obj) }

    fn run(&mut self, early: Vec<Req>, rx: &Receiver<In>) -> Result<String, String> {
        (self.out)(Ev::Attached);
        for r in early { if let Req::Detach = r { self.leave(rx); return Ok("Debugger detached.".into()) } if let Some(why) = self.request(r).map_err(|e| e.text())? { return Ok(why) } }
        while let Ok(m) = rx.recv() {
            if let In::Ui(Req::Detach) = m { self.leave(rx); return Ok("Debugger detached.".into()) }
            let r = match m { In::Ui(r) => self.request(r), In::Event(b) => self.event(b), In::Closed => Ok(Some("The app stopped.".into())) };
            match r {
                Ok(None) => {}
                Ok(Some(why)) => { let _ = self.s.shutdown(Shutdown::Both); return Ok(why) }
                Err(Fail::Closed) => return Ok("The app stopped.".into()),
                // One refused request, such as a frame that just went away, should not end the session.
                Err(e) => (self.out)(Ev::Status(e.text())),
            }
        }
        Ok("Debugger detached.".into())
    }
    fn request(&mut self, r: Req) -> Res<Option<String>> {
        match r {
            Req::Breaks(b) => self.set_breaks(b)?,
            Req::Crashes(on) => {
                if let Some(id) = self.crash.take() { self.clear(4, id)? }
                // Android catches and rethrows crashes itself, so ask for every exception and pick out the fatal ones.
                if on { let p = Pkt::default().u8(4).u8(1).int(1).u8(8).id(0, self.z.class).u8(1).u8(1); self.crash = Some(self.call(15, 1, p)?.int()) }
            }
            Req::Resume => if self.paused { self.resume()? },
            Req::Pause => if !self.paused {
                self.call(1, 8, Pkt::default())?;
                let t = self.threads()?;
                let main = t.iter().find(|t| t.1 == "main").or(t.first()).map_or(0, |t| t.0);
                self.stop(Stop { reason: "Paused".into(), thread: main })?
            },
            Req::Step(d) => if self.paused { let t = self.thread; self.resteps = 0; self.arm(d, t)?; self.resume()? },
            Req::Thread(t) => if self.paused { self.show_thread(t)? },
            Req::Frame(i) => if self.paused { self.frame = i; self.show_frame()? },
            Req::Expand(o) => if self.paused { let c = self.children(o)?; (self.out)(Ev::Children(o, c)) },
            Req::Watches(w) => { self.watches = w; if self.paused { self.show_frame()? } }
            Req::Detach => return Ok(Some("Debugger detached.".into())),
        }
        Ok(None)
    }
    /// Lets the app go. Android's agent stays blocked if it is dropped while paused, which would freeze the app
    /// later on, so every request is cleared and every pause resumed before saying goodbye.
    fn leave(&mut self, rx: &Receiver<In>) {
        let _ = self.ask(15, 3, Pkt::default());
        if let Some((id, ..)) = self.step.take() { let _ = self.clear(1, id); }
        if let Some(id) = self.crash.take() { let _ = self.clear(4, id); }
        for id in std::mem::take(&mut self.prepares) { let _ = self.clear(8, id); }
        // Stops that arrived but were never handled hold the app too.
        let unseen = rx.try_iter().filter(|m| matches!(m, In::Event(b) if b.first() == Some(&2))).count();
        for _ in 0..self.paused as usize + self.waiting.len() + unseen { let _ = self.ask(1, 9, Pkt::default()); }
        let _ = self.ask(1, 6, Pkt::default());
        let _ = self.s.shutdown(Shutdown::Both);
    }
    fn clear(&mut self, kind: u8, id: usize) -> Res<()> { self.ask(15, 2, Pkt::default().u8(kind).int(id)).map(|_| ()) }
    fn arm(&mut self, d: Step, thread: u64) -> Res<()> {
        if let Some((id, ..)) = self.step.take() { self.clear(1, id)? }
        const LIB: [&str; 11] = ["java.*", "javax.*", "jdk.*", "sun.*", "kotlin.*", "kotlinx.*", "android.*", "androidx.*", "com.android.*", "dalvik.*", "libcore.*"];
        let skip: &[&str] = if d == Step::Into { &LIB } else { &[] };
        let mut p = Pkt::default().u8(1).u8(2).int(2 + skip.len()).u8(10).id(thread, self.z.obj).int(1).int(d as usize);
        for s in skip { p = p.u8(6).str(s) }
        // The count goes last, so only steps that passed the filters use it up.
        self.step = Some((self.call(15, 1, p.u8(1).int(1))?.int(), d, thread));
        Ok(())
    }
    fn resume(&mut self) -> Res<()> {
        self.call(1, 9, Pkt::default())?;
        // Another thread may have stopped at the same moment. It still holds the app, so show it next.
        if let Some(s) = self.waiting.pop_front() { return self.stop_now(s) }
        self.paused = false;
        self.frames.clear();
        (self.out)(Ev::Running);
        Ok(())
    }

    fn event(&mut self, b: Vec<u8>) -> Res<Option<String>> {
        let mut r = Rd { b, i: 0, z: self.z };
        let policy = r.u8();
        let (mut stop, mut held, mut stepped): (Option<Stop>, Option<u64>, bool) = (None, None, false);
        for _ in 0..r.count() {
            let (kind, id) = (r.u8(), r.int());
            match kind {
                1 | 2 => {
                    let t = r.obj();
                    r.loc();
                    held = Some(t);
                    if kind == 2 { stop = Some(Stop { reason: "Stopped at a breakpoint".into(), thread: t }) }
                    else if self.step.is_some_and(|s| s.0 == id) { stepped = true; stop.get_or_insert(Stop { reason: "Stepped".into(), thread: t }); }
                }
                4 => {
                    let t = r.obj();
                    r.loc();
                    let (ex, catch) = (r.tagged(), r.loc());
                    held = Some(t);
                    let by = if catch.class == 0 { String::new() } else { self.class(catch.class)?.sig };
                    if self.crash == Some(id) && (by.is_empty() || by == "Landroid/os/Looper;" || by.starts_with("Lcom/android/internal/os/")) {
                        if policy == 1 { self.call(1, 8, Pkt::default())?; let p = self.obj(t); self.ask(11, 3, p)?; }
                        let reason = if let Val::Obj(_, o) = ex { self.describe_exception(o)? } else { "Exception".into() };
                        stop = Some(Stop { reason, thread: t });
                    }
                }
                8 => {
                    held = Some(r.obj());
                    r.u8();
                    let c = r.class();
                    r.str();
                    r.int();
                    if self.loaded.insert(c) { self.bind(&[c])? }
                }
                90 => { held = Some(r.obj()); }
                99 => return Ok(Some("The app stopped.".into())),
                // Nothing else was asked for, and its length is unknown.
                _ => break,
            }
        }
        match (stop, policy) {
            (Some(s), _) => {
                // Library code inlined by Kotlin has no line of its own to show, so keep going to one that does.
                if stepped && s.reason == "Stepped" && !self.paused && self.resteps < 200 && self.in_inlined(s.thread)? {
                    self.resteps += 1;
                    let d = self.step.map_or(Step::Over, |x| x.1);
                    self.arm(d, s.thread)?;
                    self.call(1, 9, Pkt::default())?;
                } else { self.stop(s)? }
            }
            (None, 2) => { self.call(1, 9, Pkt::default())?; }
            (None, 1) => if let Some(t) = held { let p = self.obj(t); self.ask(11, 3, p)?; },
            _ => {}
        }
        Ok(None)
    }
    fn in_inlined(&mut self, t: u64) -> Res<bool> {
        let p = self.obj(t).int(0).int(1);
        let Some(mut r) = self.ask(11, 6, p)? else { return Ok(false) };
        if r.count() == 0 { return Ok(false) }
        r.num(self.z.frame);
        let l = r.loc();
        let raw = self.raw_line(l)?;
        Ok(self.class(l.class)?.inlined.iter().any(|(s, n, _)| (*s..s + n).contains(&raw)))
    }
    fn stop(&mut self, s: Stop) -> Res<()> { if self.paused { self.waiting.push_back(s); Ok(()) } else { self.stop_now(s) } }
    fn stop_now(&mut self, s: Stop) -> Res<()> {
        self.paused = true;
        if let Some((id, ..)) = self.step.take() { self.clear(1, id)? }
        let threads = self.threads()?;
        (self.out)(Ev::Paused { reason: s.reason, thread: s.thread, threads });
        self.show_thread(s.thread)
    }
    fn threads(&mut self) -> Res<Vec<(u64, String)>> {
        let mut r = self.call(1, 4, Pkt::default())?;
        let ids: Vec<u64> = (0..r.count()).map(|_| r.obj()).collect();
        let mut v = vec![];
        for t in ids {
            if !self.names.contains_key(&t) { let p = self.obj(t); if let Some(mut r) = self.ask(11, 1, p)? { self.names.insert(t, r.str()); } }
            if let Some(n) = self.names.get(&t) { v.push((t, n.clone())) }
        }
        v.sort_by_key(|t| (t.1 != "main", t.1.clone()));
        Ok(v)
    }
    fn show_thread(&mut self, t: u64) -> Res<()> {
        self.thread = t;
        self.frame = 0;
        self.frames.clear();
        let p = self.obj(t).int(0).int(usize::MAX);
        if let Some(mut r) = self.ask(11, 6, p)? { for _ in 0..r.count() { let f = r.num(self.z.frame); let l = r.loc(); self.frames.push((f, l)) } }
        let mut v = vec![];
        for (_, l) in self.frames.clone() {
            let c = self.class(l.class)?;
            let raw = self.raw_line(l)?;
            let line = c.inlined.iter().find(|(s, n, _)| (*s..s + n).contains(&raw)).map_or(raw, |x| x.2);
            v.push(Frame { class: short(&c.sig), method: c.methods.iter().find(|m| m.0 == l.method).map(|m| m.1.clone()).unwrap_or_default(), pkg: package(&c.sig), file: c.source, line });
        }
        (self.out)(Ev::Frames(t, v));
        self.show_frame()
    }
    fn show_frame(&mut self) -> Res<()> {
        let locals = self.locals()?;
        let mut vars = vec![];
        for (n, v) in &locals { vars.push(self.var(n.clone(), v.clone())?) }
        let mut watches = vec![];
        for w in self.watches.clone() { let r = self.eval(&w, &locals)?; watches.push((w, r)) }
        (self.out)(Ev::Vars { frame: self.frame, vars, watches });
        Ok(())
    }

    // ---- Classes and breakpoints ----

    fn class(&mut self, c: u64) -> Res<Class> {
        if let Some(x) = self.classes.get(&c) { return Ok(x.clone()) }
        let mut x = Class::default();
        let p = self.cls(c);
        if let Some(mut r) = self.ask(2, 1, p)? { x.sig = r.str() }
        let p = self.cls(c);
        if let Some(mut r) = self.ask(2, 7, p)? { x.source = r.str() }
        let p = self.cls(c);
        if let Some(mut r) = self.ask(2, 5, p)? { for _ in 0..r.count() { let m = r.num(self.z.method); let n = r.str(); r.str(); r.int(); x.methods.push((m, n)) } }
        if x.source.ends_with(".kt") { let p = self.cls(c); if let Some(mut r) = self.ask(2, 12, p)? { x.inlined = inlined(&r.str()) } }
        self.classes.insert(c, x.clone());
        Ok(x)
    }
    fn table(&mut self, c: u64, m: u64) -> Res<Vec<(u64, usize)>> {
        if let Some(t) = self.lines.get(&(c, m)) { return Ok(t.clone()) }
        let mut v = vec![];
        let p = self.cls(c).id(m, self.z.method);
        if let Some(mut r) = self.ask(6, 1, p)? { r.num(16); for _ in 0..r.count() { let at = r.num(8); let l = r.int(); v.push((at, l)) } }
        v.sort();
        self.lines.insert((c, m), v.clone());
        Ok(v)
    }
    fn raw_line(&mut self, l: Loc) -> Res<usize> { Ok(self.table(l.class, l.method)?.iter().rev().find(|x| x.0 <= l.at).map_or(0, |x| x.1)) }

    fn set_breaks(&mut self, want: Vec<Break>) -> Res<()> {
        for (_, at) in self.breaks.extract_if(.., |b| !want.contains(&b.0)).collect::<Vec<_>>() { for id in at.into_values().flatten() { self.clear(2, id)? } }
        for b in want { if !self.breaks.iter().any(|x| x.0 == b) { self.breaks.push((b, HashMap::new())) } }
        let new: HashSet<String> = self.breaks.iter().map(|b| b.0.pkg.clone()).filter(|p| !self.watched.contains(p)).collect();
        if !new.is_empty() {
            // Watch for new classes before listing the loaded ones, so none slips between the two.
            for p in &new { let q = Pkt::default().u8(8).u8(1).int(1).u8(5).str(&if p.is_empty() { "*".into() } else { format!("{p}.*") }); let id = self.call(15, 1, q)?.int(); self.prepares.push(id) }
            let mut r = self.call(1, 3, Pkt::default())?;
            for _ in 0..r.count() { r.u8(); let c = r.class(); let s = r.str(); r.int(); if s.starts_with('L') && new.contains(&package(&s)) { self.loaded.insert(c); } }
            self.watched.extend(new);
        }
        let all: Vec<u64> = self.loaded.iter().copied().collect();
        self.bind(&all)
    }
    /// Places breakpoints in these classes, once per method that has code on the line.
    fn bind(&mut self, classes: &[u64]) -> Res<()> {
        for &c in classes {
            if self.breaks.is_empty() { break }
            let k = self.class(c)?;
            let pkg = package(&k.sig);
            for i in 0..self.breaks.len() {
                let (b, at) = &self.breaks[i];
                if b.file != k.source || b.pkg != pkg || at.contains_key(&c) { continue }
                let line = b.line;
                let mut ids = vec![];
                for (m, _) in &k.methods {
                    let Some(at) = self.table(c, *m)?.iter().find(|x| x.1 == line).map(|x| x.0) else { continue };
                    let p = Pkt::default().u8(2).u8(2).int(1).u8(7).u8(1).id(c, self.z.class).id(*m, self.z.method).long(at);
                    if let Some(mut r) = self.ask(15, 1, p)? { ids.push(r.int()) }
                }
                self.breaks[i].1.insert(c, ids);
            }
        }
        (self.out)(Ev::Bound(self.breaks.iter().filter(|b| b.1.values().any(|v| !v.is_empty())).map(|b| (b.0.path.clone(), b.0.line)).collect()));
        Ok(())
    }

    // ---- Values ----

    fn locals(&mut self) -> Res<Vec<(String, Val)>> {
        let Some(&(f, l)) = self.frames.get(self.frame) else { return Ok(vec![]) };
        let mut out = vec![];
        let p = self.obj(self.thread).id(f, self.z.frame);
        if let Some(mut r) = self.ask(16, 3, p)? { let v = r.tagged(); if !matches!(v, Val::Obj(_, 0)) { out.push(("this".to_string(), v)) } }
        if !self.vars.contains_key(&(l.class, l.method)) {
            let mut v = vec![];
            let p = self.cls(l.class).id(l.method, self.z.method);
            if let Some(mut r) = self.ask(6, 2, p)? { r.int(); for _ in 0..r.count() { let at = r.num(8); let (n, s) = (r.str(), r.str()); let len = r.int() as u64; v.push((at, len, n, s, r.int())) } }
            self.vars.insert((l.class, l.method), v);
        }
        for (at, len, name, sig, slot) in self.vars[&(l.class, l.method)].clone() {
            // Names like $i$f$forEach are markers the Kotlin compiler adds.
            // Inside inlined code it also tags names with a depth, as in it\2, and a captured view is $view.
            if l.at < at || l.at - at >= len || name.starts_with("$i$") { continue }
            let name = name.split('\\').next().unwrap().to_string();
            let name = match name.strip_prefix('$') { Some(n) if !n.contains('$') && !n.is_empty() => n.to_string(), _ => name };
            if name == "this" || out.iter().any(|v| v.0 == name) { continue }
            let p = self.obj(self.thread).id(f, self.z.frame).int(1).int(slot).u8(*sig.as_bytes().first().unwrap_or(&b'L'));
            if let Some(mut r) = self.ask(16, 1, p)? { r.int(); out.push((name, r.tagged())) }
        }
        Ok(out)
    }
    fn class_of(&mut self, o: u64) -> Res<u64> { let p = self.obj(o); Ok(self.ask(9, 1, p)?.map_or(0, |mut r| { r.u8(); r.class() })) }
    /// Instance fields, with those of the object's own class first.
    fn fields_of(&mut self, mut c: u64) -> Res<Vec<(u64, String)>> {
        if let Some(f) = self.fields.get(&c) { return Ok(f.clone()) }
        let (first, mut v) = (c, vec![]);
        while c != 0 {
            let p = self.cls(c);
            if let Some(mut r) = self.ask(2, 4, p)? { for _ in 0..r.count() { let f = r.num(self.z.field); let n = r.str(); r.str(); if r.int() & 8 == 0 { v.push((f, n)) } } }
            let p = self.cls(c);
            c = self.ask(3, 1, p)?.map_or(0, |mut r| r.class());
        }
        self.fields.insert(first, v.clone());
        Ok(v)
    }
    fn values(&mut self, o: u64, f: &[(u64, String)]) -> Res<Vec<(String, Val)>> {
        if f.is_empty() { return Ok(vec![]) }
        let mut p = self.obj(o).int(f.len());
        for x in f { p = p.id(x.0, self.z.field) }
        Ok(self.ask(9, 2, p)?.map_or(vec![], |mut r| { r.int(); f.iter().map(|x| (x.1.clone(), r.tagged())).collect() }))
    }
    fn field(&mut self, o: u64, name: &str) -> Res<Option<Val>> {
        let c = self.class_of(o)?;
        let f: Vec<_> = self.fields_of(c)?.into_iter().filter(|f| f.1 == name).take(1).collect();
        Ok(self.values(o, &f)?.pop().map(|v| v.1))
    }
    fn string(&mut self, o: u64) -> Res<String> { let p = self.obj(o); Ok(self.ask(10, 1, p)?.map_or(String::new(), |mut r| r.str())) }
    fn length(&mut self, o: u64) -> Res<usize> { let p = self.obj(o); Ok(self.ask(13, 1, p)?.map_or(0, |mut r| r.int())) }
    fn items(&mut self, o: u64, from: usize, n: usize) -> Res<Vec<Val>> {
        if n == 0 { return Ok(vec![]) }
        let p = self.obj(o).int(from).int(n);
        Ok(self.ask(13, 2, p)?.map_or(vec![], |mut r| { let t = r.u8(); let prim = b"ZBCSIJFD".contains(&t); (0..r.count()).map(|_| if prim { r.value(t) } else { r.tagged() }).collect() }))
    }
    fn var(&mut self, name: String, v: Val) -> Res<Var> {
        let mk = |kind: String, value: String, obj| Ok(Var { name: name.clone(), kind, value, obj });
        let quote = |s: String| { let cut: String = s.chars().take(300).collect(); format!("{:?}{}", cut, if cut.len() < s.len() { "…" } else { "" }) };
        let (tag, o) = match v { Val::Void => return mk(String::new(), "Unit".into(), None), Val::Prim(k, s) => return mk(k.into(), s, None), Val::Obj(_, 0) => return mk(String::new(), "null".into(), None), Val::Obj(t, o) => (t, o) };
        if tag == b's' { let s = self.string(o)?; return mk("String".into(), quote(s), None) }
        let c = self.class_of(o)?;
        let sig = self.class(c)?.sig;
        let kind = short(&sig);
        if tag == b'[' { let n = self.length(o)?; return mk(kind.clone(), format!("{} item{}", n, if n == 1 { "" } else { "s" }), (n > 0).then_some(o)) }
        let f = self.fields_of(c)?;
        let pick = |n: &str| f.iter().filter(|x| x.1 == n).take(1).cloned().collect::<Vec<_>>();
        // A few common classes read better by their content than by their name.
        if ["Ljava/lang/Integer;", "Ljava/lang/Long;", "Ljava/lang/Boolean;", "Ljava/lang/Float;", "Ljava/lang/Double;", "Ljava/lang/Short;", "Ljava/lang/Byte;", "Ljava/lang/Character;"].contains(&sig.as_str())
            && let Some((_, Val::Prim(k, s))) = self.values(o, &pick("value"))?.pop() { return mk(k.into(), s, None) }
        if (sig.starts_with("Ljava/util/") || sig.starts_with("Lkotlin/collections/")) && let Some((_, Val::Prim("Int", n))) = self.values(o, &pick("size"))?.pop() { return mk(kind, format!("size {n}"), Some(o)) }
        // Every enum constant has the fields name and ordinal, declared by java.lang.Enum.
        if f.iter().any(|x| x.1 == "ordinal") && let Some((_, Val::Obj(b's', n))) = self.values(o, &pick("name"))?.pop() { let s = self.string(n)?; return mk(kind, s, Some(o)) }
        mk(kind, String::new(), (!f.is_empty()).then_some(o))
    }
    fn children(&mut self, o: u64) -> Res<Vec<Var>> {
        let c = self.class_of(o)?;
        let sig = self.class(c)?.sig;
        let mut out = vec![];
        if sig.starts_with('[') {
            let n = self.length(o)?;
            for (i, v) in self.items(o, 0, n.min(200))?.into_iter().enumerate() { out.push(self.var(format!("[{i}]"), v)?) }
            if n > 200 { out.push(Var { name: "…".into(), kind: String::new(), value: format!("{} more. Watch name[index] to see one.", n - 200), obj: None }) }
            return Ok(out);
        }
        let f = self.fields_of(c)?;
        for (n, v) in self.values(o, &f)? { if !n.starts_with("shadow$") { out.push(self.var(n, v)?) } }
        Ok(out)
    }
    fn describe_exception(&mut self, o: u64) -> Res<String> {
        let c = self.class_of(o)?;
        let kind = short(&self.class(c)?.sig);
        Ok(match self.field(o, "detailMessage")? { Some(Val::Obj(b's', m)) => format!("{kind}: {}", self.string(m)?), _ => kind })
    }
    /// Reads names, fields and indexes, such as `user.tags[0]`. It never runs the app's code.
    fn eval(&mut self, e: &str, locals: &[(String, Val)]) -> Res<Result<Var, String>> {
        let Some(path) = parse(e) else { return Ok(Err("Use names, fields and [index], such as user.tags[0]".into())) };
        let mut cur: Option<Val> = None;
        for (i, part) in path.iter().enumerate() {
            let next = match (&cur, part) {
                (None, Part::Name(n)) => match locals.iter().find(|l| &l.0 == n) {
                    Some(l) => Some(l.1.clone()),
                    // A lambda reaches the fields of its class through this$0.
                    None => match locals.iter().find(|l| l.0 == "this$0").or(locals.iter().find(|l| l.0 == "this")) { Some((_, Val::Obj(_, o))) => self.field(*o, n)?, _ => None },
                },
                (Some(Val::Obj(_, 0)), _) => return Ok(Err(format!("{} is null", show(&path[..i])))),
                (Some(Val::Obj(b'[', o)), Part::Name(n)) if n == "size" || n == "length" => Some(Val::Prim("Int", self.length(*o)?.to_string())),
                (Some(Val::Obj(_, o)), Part::Name(n)) => self.field(*o, n)?,
                (Some(Val::Obj(t, o)), Part::At(n)) => {
                    // Lists keep their items in an array field.
                    let arr = if *t == b'[' { Some(*o) } else { let mut a = None; for f in ["elementData", "a", "backing"] { if let Some(Val::Obj(b'[', x)) = self.field(*o, f)? { a = Some(x); break } } a };
                    match arr { Some(a) => if *n < self.length(a)? { self.items(a, *n, 1)?.pop() } else { None }, None => None }
                }
                _ => None,
            };
            match next { Some(v) => cur = Some(v), None => return Ok(Err(format!("{} was not found here", show(&path[..=i])))) }
        }
        Ok(Ok(self.var(e.into(), cur.unwrap())?))
    }
}

#[derive(Debug, PartialEq)]
enum Part { Name(String), At(usize) }
fn show(p: &[Part]) -> String { let mut s = String::new(); for x in p { match x { Part::Name(n) => { if !s.is_empty() { s.push('.') } s += n } Part::At(i) => s += &format!("[{i}]") } } s }
fn parse(e: &str) -> Option<Vec<Part>> {
    let mut out = vec![];
    for (i, dot) in e.trim().split('.').enumerate() {
        let mut p = dot.trim().trim_end_matches(['?', '!']).split('[');
        let n = p.next()?.trim().trim_end_matches(['?', '!']);
        if n.is_empty() || n.starts_with(|c: char| c.is_ascii_digit()) || !n.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$') { return None }
        // A leading `this` is a local like any other; anywhere else it is a mistake.
        if n == "this" && i > 0 { return None }
        out.push(Part::Name(n.into()));
        for x in p { out.push(Part::At(x.trim_end_matches(['?', '!']).strip_suffix(']')?.trim().parse().ok()?)) }
    }
    Some(out)
}

/// The package a Kotlin or Java file declares.
pub fn package_of(src: &str) -> String {
    src.lines().map(str::trim).find_map(|l| l.strip_prefix("package ")).map(|p| p.split("//").next().unwrap().trim().trim_end_matches(';').replace('`', "").trim().to_string()).unwrap_or_default()
}

/// Moves line numbers to follow an edit from `old` to `new`. A mark on a deleted line goes away.
pub fn follow(marks: &std::collections::BTreeSet<usize>, old: &str, new: &str) -> std::collections::BTreeSet<usize> {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let most = a.len().min(b.len()) - pre;
    let suf = a.iter().rev().zip(b.iter().rev()).take(most).take_while(|(x, y)| x == y).count();
    let count = |s: &[u8]| s.iter().filter(|c| **c == b'\n').count();
    let (was, now) = (count(a), count(b));
    let starts: Vec<usize> = std::iter::once(0).chain(a.iter().enumerate().filter(|c| *c.1 == b'\n').map(|c| c.0 + 1)).collect();
    marks.iter().filter_map(|&l| {
        let s = *starts.get(l - 1)?;
        if s < pre || was == now { Some(l) } else if s >= a.len() - suf { Some(l + now - was) } else { None }
    }).filter(|l| *l > 0 && *l <= now + 1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    #[test] fn signatures() {
        assert_eq!((pretty("[Lcom/a/B$C;").as_str(), short("Lcom/a/B;").as_str(), package("Lcom/a/B;").as_str(), package("LB;").as_str()), ("com.a.B$C[]", "B", "com.a", ""));
        assert_eq!(package_of("// x\n@file:JvmName(\"A\")\npackage com.`in`.app; // y\n"), "com.in.app");
    }
    #[test] fn paths() {
        assert_eq!(parse("this.a?.b[2][0]").map(|p| show(&p)).as_deref(), Some("this.a.b[2][0]"));
        for bad in ["", "a()", "a + b", "a.", "a[x]", "1a", "a[1"] { assert!(parse(bad).is_none(), "{bad}") }
    }
    #[test] fn inlined_lines_map_to_the_call() {
        let s = "SMAP\nA.kt\nKotlin\n*S Kotlin\n*F\n+ 1 A.kt\nA\n*L\n1#1,20:1\n1863#2,3:21\n*S KotlinDebug\n*F\n+ 1 A.kt\nA\n*L\n7#1:21,3\n*E\n";
        assert_eq!(inlined(s), [(21, 3, 7)]);
        assert!(inlined("junk").is_empty());
    }
    #[test] fn marks_follow_edits() {
        let m = |v: &[usize]| v.iter().copied().collect::<BTreeSet<_>>();
        assert_eq!(follow(&m(&[1, 3]), "a\nb\nc", "a\nx\nb\nc"), m(&[1, 4]));
        assert_eq!(follow(&m(&[2]), "a\nfoo", "a\n\nfoo"), m(&[3]));
        assert_eq!(follow(&m(&[2]), "a\nfoo", "a\nfo\no"), m(&[2]));
        assert_eq!(follow(&m(&[1, 2, 3]), "a\nb\nc", "a\nc"), m(&[1, 2]));
        assert_eq!(follow(&m(&[1, 2]), "a\nb", "// a\n// b"), m(&[1, 2]));
        assert_eq!(follow(&m(&[3]), "a\nb\nc", "a"), m(&[]));
    }

    /// Debugs a real JVM. Skipped where no JDK is installed.
    #[test] fn debugs_a_real_program() {
        let Some(jdk) = sdk::Tools::detect(None, None).jdk else { eprintln!("no JDK, skipped"); return };
        let dir = std::env::temp_dir().join(format!("laghu-debug-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("demo")).unwrap();
        let src = dir.join("demo/Main.java");
        std::fs::write(&src, r#"package demo;
import java.util.*;
public class Main {
    enum Mode { FAST }
    int total = 40;
    int[] nums = {7, 8, 9};
    Mode mode = Mode.FAST;
    List<String> tags = new ArrayList<>(List.of("red", "blue"));
    int add(int n) {
        int next = total + n;
        total = next;
        return next;
    }
    static class Late { static int twice(int x) {
        return x * 2;
    } }
    public static void main(String[] a) {
        Main m = new Main();
        int r = m.add(2);
        r = Late.twice(r);
        String s = "got " + r;
        System.out.println(s);
        throw new IllegalStateException("boom");
    }
}
"#).unwrap();
        Cmd::new(jdk.join("bin/javac"), &["-g", "-d", &dir.display().to_string(), &src.display().to_string()]).output().unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (ptx, prx) = channel();
        let job = Cmd::new(jdk.join("bin/java"), &[&format!("-agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=127.0.0.1:{port}"), "-cp", &dir.display().to_string(), "demo.Main"]).spawn(1, ptx, || {}).unwrap();
        let (tx, rx) = channel();
        let bp = |line| Break { path: src.clone(), line, pkg: "demo".into(), file: "Main.java".into() };
        let s = Session::start(Target::Socket(format!("127.0.0.1:{port}")), vec![Req::Watches(vec!["tags[1]".into(), "this.nums.length".into(), "nope".into()]), Req::Crashes(true), Req::Breaks(vec![bp(10), bp(15)])], move |e| { let _ = tx.send(e); });
        let next = || rx.recv_timeout(Duration::from_secs(20)).expect("no event");
        // Returns the reason, top frame, variables and watches of the next stop.
        let stop = || {
            let mut why = String::new();
            let mut top = None;
            loop { match next() {
                Ev::Paused { reason, .. } => why = reason,
                Ev::Frames(_, f) => top = f.into_iter().next(),
                Ev::Vars { vars, watches, .. } => return (why, top.unwrap(), vars, watches),
                Ev::Gone { why, .. } => panic!("ended early: {why}"),
                _ => {}
            } }
        };
        let val = |v: &[Var], n: &str| v.iter().find(|x| x.name == n).map(|x| x.value.clone());

        let (why, f, v, w) = stop();
        assert_eq!((why.as_str(), f.method.as_str(), f.line, f.file.as_str(), f.pkg.as_str()), ("Stopped at a breakpoint", "add", 10, "Main.java", "demo"));
        assert_eq!((val(&v, "n").as_deref(), val(&v, "next")), (Some("2"), None));
        assert_eq!(w[0].1.as_ref().unwrap().value, "\"blue\"");
        assert_eq!(w[1].1.as_ref().unwrap().value, "3");
        assert!(w[2].1.is_err());

        s.send(Req::Expand(v.iter().find(|x| x.name == "this").unwrap().obj.unwrap()));
        let kids = loop { if let Ev::Children(_, k) = next() { break k } };
        assert_eq!((val(&kids, "total").as_deref(), val(&kids, "mode").as_deref(), val(&kids, "tags").as_deref(), val(&kids, "nums").as_deref()), (Some("40"), Some("FAST"), Some("size 2"), Some("3 items")));

        s.send(Req::Step(Step::Over));
        let (_, f, v, _) = stop();
        assert_eq!((f.line, val(&v, "next").as_deref()), (11, Some("42")));
        s.send(Req::Frame(1));
        let v = loop { if let Ev::Vars { frame: 1, vars, .. } = next() { break vars } };
        assert!(v.iter().any(|x| x.name == "m") && !v.iter().any(|x| x.name == "this"));
        s.send(Req::Step(Step::Out));
        assert_eq!(stop().1.method, "main");

        // Late is loaded only now, so this breakpoint is placed while the app runs.
        s.send(Req::Resume);
        let (_, f, v, _) = stop();
        assert_eq!((f.class.as_str(), f.line, val(&v, "x").as_deref()), ("Main$Late", 15, Some("42")));

        s.send(Req::Breaks(vec![bp(22)]));
        s.send(Req::Resume);
        let (_, f, v, _) = stop();
        assert_eq!((f.line, val(&v, "s").as_deref()), (22, Some("\"got 84\"")));
        s.send(Req::Resume);
        let (why, f, ..) = stop();
        assert_eq!((why.as_str(), f.line), ("IllegalStateException: boom", 23));
        s.send(Req::Resume);
        loop { if let Ev::Gone { bad, .. } = next() { assert!(!bad); break } }
        job.stop();
        drop(prx);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Debugs the scratch app on an emulator. Run with LAGHU_SERIAL, LAGHU_APP and LAGHU_SRC set, and `--ignored`.
    #[test] #[ignore] fn debugs_on_android() {
        let env = |k: &str| std::env::var(k).unwrap();
        let (adb, serial, app, src) = (sdk::Tools::detect(None, None).adb().unwrap(), env("LAGHU_SERIAL"), env("LAGHU_APP"), PathBuf::from(env("LAGHU_SRC")));
        let text = std::fs::read_to_string(&src).unwrap();
        let line = |t: &str| text.lines().position(|l| l.contains(t)).unwrap() + 1;
        let bp = |t: &str| Break { path: src.clone(), line: line(t), pkg: app.clone(), file: "MainActivity.kt".into() };
        let sh = |a: &[&str]| { let mut v = vec!["shell"]; v.extend(a); sdk::adb(&adb, &serial, &v).output().unwrap_or_default() };
        let (tx, rx) = channel();
        let t0 = Instant::now();
        let start = |t: Target, r: Vec<Req>| { let tx = tx.clone(); Session::start(t, r, move |e| { let _ = tx.send(e); }) };
        let s = start(Target::Launch { adb: adb.clone(), serial: serial.clone(), app: app.clone() }, vec![Req::Watches(vec!["user.tags[1]".into(), "nums[2]".into(), "mode".into()]), Req::Crashes(true), Req::Breaks(vec![bp("val greeting"), bp("total += it"), bp("val label")])]);
        let stop = || {
            let (mut why, mut fr) = (String::new(), vec![]);
            loop { match rx.recv_timeout(Duration::from_secs(15)).expect("no event") {
                Ev::Paused { reason, .. } => why = reason,
                Ev::Frames(_, f) => fr = f,
                Ev::Vars { vars, watches, .. } => {
                    println!("[{:.1}s] {why} | {}.{}:{} | {} frames", t0.elapsed().as_secs_f32(), fr[0].class, fr[0].method, fr[0].line, fr.len());
                    for v in &vars { println!("      {} = {} ({}){}", v.name, v.value, v.kind, if v.obj.is_some() { " +" } else { "" }) }
                    for w in &watches { println!("      watch {:?}", w) }
                    return (why, fr, vars);
                }
                Ev::Gone { why, .. } => panic!("ended early: {why}"),
                e => println!("      {e:?}"),
            } }
        };
        let (_, f, _) = stop(); assert_eq!((f[0].method.as_str(), f[0].line), ("onCreate", line("val greeting")));
        s.send(Req::Step(Step::Into));
        let (_, f, v) = stop(); assert_eq!((f[0].method.as_str(), f[0].line), ("greet", line("val text"))); assert!(v.iter().any(|v| v.name == "u"));
        s.send(Req::Step(Step::Over));
        let (_, f, v) = stop(); assert_eq!(f[0].line, line("return text")); assert_eq!(v.iter().find(|v| v.name == "text").unwrap().value, "\"Hello Ada\"");
        s.send(Req::Step(Step::Out));
        let (_, f, _) = stop(); assert_eq!(f[0].method, "onCreate");
        s.send(Req::Resume);
        for want in ["0", "7", "15"] { let (_, f, v) = stop(); assert_eq!(f[0].line, line("total += it")); assert_eq!(v.iter().find(|v| v.name == "total").unwrap().value, want); s.send(Req::Resume); }
        let tap = || { std::thread::sleep(Duration::from_secs(3)); let x = sh(&["uiautomator", "dump", "/data/local/tmp/fs.xml", ">/dev/null;", "cat", "/data/local/tmp/fs.xml"]); let r = regex::Regex::new(r#"text="(?:Hello|clicked)[^>]*bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"#).unwrap(); let c = r.captures(&x).unwrap_or_else(|| panic!("no view: {x}")); let n = |i: usize| c[i].parse::<i32>().unwrap(); sh(&["input", "tap", &((n(1) + n(3)) / 2).to_string(), &((n(2) + n(4)) / 2).to_string()]); };
        tap();
        let (_, f, v) = stop(); assert_eq!(f[0].line, line("val label")); println!("      {:?}", v);
        for _ in 0..2 { s.send(Req::Step(Step::Over)); stop(); }
        // Detach while paused: the app must carry on.
        s.send(Req::Detach);
        loop { if let Ev::Gone { why, bad } = rx.recv_timeout(Duration::from_secs(10)).unwrap() { println!("{why}"); assert!(!bad); break } }
        std::thread::sleep(Duration::from_secs(1));
        assert!(!sh(&["pidof", &app]).trim().is_empty(), "app died on detach");
        // Attach again, and catch the crash of the second click.
        let s = start(Target::Attach { adb: adb.clone(), serial: serial.clone(), app: app.clone() }, vec![Req::Crashes(true)]);
        loop { if let Ev::Attached = rx.recv_timeout(Duration::from_secs(30)).unwrap() { break } }
        tap();
        let (why, f, _) = stop(); assert_eq!(why, "IllegalStateException: boom"); assert!(f.iter().any(|f| f.method == "crash" && f.line == line("error(\"boom\")")));
        sh(&["am", "force-stop", &app]);
        loop { if let Ev::Gone { why, bad } = rx.recv_timeout(Duration::from_secs(20)).unwrap() { println!("{why}"); assert!(!bad); break } }
        drop(s);
        std::thread::sleep(Duration::from_secs(1));
        assert!(!Cmd::new(&adb, &["forward", "--list"]).output().unwrap().contains(&serial), "a port forward was left behind");
    }
}
