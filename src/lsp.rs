//! A small Language Server Protocol client. A server is optional: it adds errors while typing, precise completion,
//! hover, definitions, usages, rename and fixes to what Laghu can work out by itself.
use crate::complete::Item;
use crate::project::Problem;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

// ---- JSON ----

#[derive(Clone, Debug, PartialEq, Default)]
pub enum J { #[default] Null, Bool(bool), Num(f64), Str(String), Arr(Vec<J>), Obj(Vec<(String, J)>) }
static NULL: J = J::Null;
impl From<&str> for J { fn from(s: &str) -> J { J::Str(s.into()) } }
impl From<String> for J { fn from(s: String) -> J { J::Str(s) } }
impl From<usize> for J { fn from(n: usize) -> J { J::Num(n as f64) } }
impl From<bool> for J { fn from(b: bool) -> J { J::Bool(b) } }
impl From<Vec<J>> for J { fn from(v: Vec<J>) -> J { J::Arr(v) } }
pub fn obj<const N: usize>(v: [(&str, J); N]) -> J { J::Obj(v.into_iter().map(|(k, v)| (k.into(), v)).collect()) }
impl J {
    /// Follows a path such as "range.start.line". Anything missing is Null.
    pub fn at(&self, path: &str) -> &J { path.split('.').fold(self, |j, k| match j { J::Obj(v) => v.iter().find(|x| x.0 == k).map_or(&NULL, |x| &x.1), _ => &NULL }) }
    pub fn str(&self) -> &str { if let J::Str(s) = self { s } else { "" } }
    pub fn num(&self) -> usize { if let J::Num(n) = self { *n as usize } else { 0 } }
    pub fn arr(&self) -> &[J] { if let J::Arr(v) = self { v } else { &[] } }
    pub fn some(&self) -> bool { !matches!(self, J::Null | J::Bool(false)) }
    pub fn write(&self, o: &mut String) {
        match self {
            J::Null => o.push_str("null"), J::Bool(b) => o.push_str(if *b { "true" } else { "false" }), J::Num(n) => o.push_str(&n.to_string()), J::Str(s) => quote(s, o),
            J::Arr(v) => { o.push('['); for (i, x) in v.iter().enumerate() { if i > 0 { o.push(',') } x.write(o) } o.push(']') }
            J::Obj(v) => { o.push('{'); for (i, (k, x)) in v.iter().enumerate() { if i > 0 { o.push(',') } quote(k, o); o.push(':'); x.write(o) } o.push('}') }
        }
    }
    pub fn parse(s: &str) -> Option<J> { let mut p = P { b: s.as_bytes(), i: 0 }; let j = p.value(0)?; p.space(); (p.i == p.b.len()).then_some(j) }
}
fn quote(s: &str, o: &mut String) {
    o.push('"');
    for c in s.chars() { match c { '"' => o.push_str("\\\""), '\\' => o.push_str("\\\\"), '\n' => o.push_str("\\n"), c if (c as u32) < 32 => o.push_str(&format!("\\u{:04x}", c as u32)), c => o.push(c) } }
    o.push('"');
}
struct P<'a> { b: &'a [u8], i: usize }
impl P<'_> {
    fn space(&mut self) { while self.b.get(self.i).is_some_and(|c| c.is_ascii_whitespace()) { self.i += 1 } }
    fn eat(&mut self, c: u8) -> bool { self.space(); let y = self.b.get(self.i) == Some(&c); self.i += y as usize; y }
    fn word(&mut self, w: &str, j: J) -> Option<J> { self.b[self.i..].starts_with(w.as_bytes()).then(|| { self.i += w.len(); j }) }
    fn value(&mut self, depth: usize) -> Option<J> {
        if depth > 200 { return None }
        self.space();
        match *self.b.get(self.i)? {
            b'n' => self.word("null", J::Null), b't' => self.word("true", J::Bool(true)), b'f' => self.word("false", J::Bool(false)),
            b'"' => self.string().map(J::Str),
            b'[' => { self.i += 1; let mut v = vec![]; if self.eat(b']') { return Some(J::Arr(v)) } loop { v.push(self.value(depth + 1)?); if self.eat(b']') { return Some(J::Arr(v)) } if !self.eat(b',') { return None } } }
            b'{' => { self.i += 1; let mut v = vec![]; if self.eat(b'}') { return Some(J::Obj(v)) } loop { self.space(); let k = self.string()?; if !self.eat(b':') { return None } v.push((k, self.value(depth + 1)?)); if self.eat(b'}') { return Some(J::Obj(v)) } if !self.eat(b',') { return None } } }
            _ => { let s = self.i; while self.b.get(self.i).is_some_and(|c| c.is_ascii_digit() || b"+-.eE".contains(c)) { self.i += 1 } std::str::from_utf8(&self.b[s..self.i]).ok()?.parse().ok().map(J::Num) }
        }
    }
    fn hex(&mut self) -> Option<u32> { let h = std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?; self.i += 4; u32::from_str_radix(h, 16).ok() }
    fn string(&mut self) -> Option<String> {
        if self.b.get(self.i) != Some(&b'"') { return None }
        self.i += 1;
        let mut o = Vec::new();
        loop {
            let c = *self.b.get(self.i)?;
            self.i += 1;
            match c {
                b'"' => return String::from_utf8(o).ok(),
                b'\\' => {
                    let e = *self.b.get(self.i)?;
                    self.i += 1;
                    let ch = match e {
                        b'n' => '\n', b't' => '\t', b'r' => '\r', b'b' => '\u{8}', b'f' => '\u{c}',
                        b'u' => { let mut u = self.hex()?; if (0xd800..0xdc00).contains(&u) && self.b[self.i..].starts_with(b"\\u") { self.i += 2; let l = self.hex()?; u = 0x10000 + ((u - 0xd800) << 10) + (l.wrapping_sub(0xdc00) & 0x3ff) } char::from_u32(u).unwrap_or('\u{fffd}') }
                        c => c as char,
                    };
                    o.extend(ch.encode_utf8(&mut [0; 4]).bytes());
                }
                c => o.push(c),
            }
        }
    }
}

// ---- Positions and edits ----

/// The protocol counts lines from 0 and columns in UTF-16 units.
pub fn pos(text: &str, byte: usize) -> J {
    let b = &text[..byte];
    let l = b.rfind('\n').map_or(0, |i| i + 1);
    obj([("line", b.matches('\n').count().into()), ("character", b[l..].encode_utf16().count().into())])
}
pub fn offset(text: &str, p: &J) -> usize {
    let (line, col) = (p.at("line").num(), p.at("character").num());
    let mut s = 0;
    for _ in 0..line { match text[s..].find('\n') { Some(i) => s += i + 1, None => return text.len() } }
    let mut n = 0;
    for (i, c) in text[s..].char_indices() { if n >= col || c == '\n' { return s + i } n += c.len_utf16() }
    text.len()
}
/// Applies TextEdits, last one first so that earlier positions stay valid.
pub fn apply(text: &str, edits: &[J]) -> String {
    let mut v: Vec<(usize, usize, &str)> = edits.iter().map(|e| (offset(text, e.at("range.start")), offset(text, e.at("range.end")), e.at("newText").str())).collect();
    v.sort_by_key(|e| (e.0, e.1));
    let mut t = text.to_string();
    let mut limit = text.len();
    for (a, b, s) in v.into_iter().rev() { if a <= b && b <= limit { t.replace_range(a..b, s); limit = a } }
    t
}
pub fn uri(p: &Path) -> String {
    let mut o = String::from("file://");
    let s = p.to_string_lossy().replace('\\', "/");
    if !s.starts_with('/') { o.push('/') }
    for b in s.bytes() { if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) { o.push(b as char) } else { o += &format!("%{b:02X}") } }
    o
}
pub fn path(u: &str) -> Option<PathBuf> {
    let b = u.strip_prefix("file://")?.as_bytes();
    let (mut o, mut i) = (vec![], 0);
    while i < b.len() { if b[i] == b'%' && let Some(h) = b.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()) { o.push(h); i += 3 } else { o.push(b[i]); i += 1 } }
    let s = String::from_utf8(o).ok()?;
    Some(PathBuf::from(if cfg!(windows) { s.trim_start_matches('/') } else { &s }))
}
/// The files a WorkspaceEdit touches, with their text edits.
pub fn files(e: &J) -> Vec<(PathBuf, Vec<J>)> {
    let mut v: Vec<(PathBuf, Vec<J>)> = vec![];
    let mut add = |u: &str, x: &[J]| if let Some(p) = path(u) { match v.iter_mut().find(|f| f.0 == p) { Some(f) => f.1.extend_from_slice(x), None => v.push((p, x.to_vec())) } };
    if let J::Obj(m) = e.at("changes") { for (u, x) in m { add(u, x.arr()) } }
    for d in e.at("documentChanges").arr() { if d.at("edits").some() { add(d.at("textDocument.uri").str(), d.at("edits").arr()) } }
    v
}

// ---- The client ----

pub enum Ask { Init, Complete { path: PathBuf, at: usize }, Resolve(PathBuf, usize, Option<J>), Again(PathBuf, usize, J), Hover(PathBuf, usize), Definition, References, Rename(String), Actions, ResolveAction, Pull(PathBuf), Format(PathBuf), Quiet }
/// What the window should do about a message.
#[derive(Debug)]
pub enum Out {
    Ready, Items(PathBuf, usize, Vec<Item>), Extra(PathBuf, usize, Vec<J>), Again(PathBuf, usize, J), Hover(PathBuf, usize, String), Goto(Vec<(PathBuf, usize, usize)>), Refs(Vec<(PathBuf, usize, usize)>),
    /// A rename to look over first, with its title.
    Preview(String, J), Edit(J), Actions(Vec<J>), Failed(String),
}
struct Doc { version: usize, text: String, due: Option<Instant> }
pub struct Server {
    tx: Sender<J>, next: usize, pending: HashMap<usize, Ask>, caps: J, pub ready: bool, waiting: Vec<J>, docs: HashMap<PathBuf, Doc>, raw: HashMap<PathBuf, Vec<J>>, work: HashMap<String, String>, lang: &'static str,
    pub child: Option<std::process::Child>,
}

fn read_message(r: &mut impl BufRead) -> Option<J> {
    let mut n = 0;
    loop {
        let mut l = String::new();
        if r.read_line(&mut l).ok()? == 0 { return None }
        let l = l.trim();
        if l.is_empty() { if n > 0 { break } else { continue } }
        if let Some((k, v)) = l.split_once(':') && k.eq_ignore_ascii_case("content-length") { n = v.trim().parse().ok()? }
    }
    if n > 256 << 20 { return None }
    let mut b = vec![0; n];
    r.read_exact(&mut b).ok()?;
    // An unreadable message is skipped, not fatal.
    Some(J::parse(&String::from_utf8_lossy(&b)).unwrap_or_default())
}
fn frame(j: &J) -> Vec<u8> { let mut s = String::new(); j.write(&mut s); format!("Content-Length: {}\r\n\r\n{s}", s.len()).into_bytes() }

impl Server {
    /// Talks to a server over any pair of streams. `got` receives each message, and None when the server ends.
    pub fn over(r: impl Read + Send + 'static, mut w: impl Write + Send + 'static, root: &Path, lang: &'static str, options: J, got: impl Fn(Option<J>) + Send + 'static) -> Server {
        let (tx, rx) = channel::<J>();
        std::thread::spawn(move || for j in rx { if w.write_all(&frame(&j)).and_then(|_| w.flush()).is_err() { break } });
        std::thread::spawn(move || { let mut r = BufReader::new(r); while let Some(j) = read_message(&mut r) { got(Some(j)) } got(None) });
        let mut s = Server { tx, next: 1, pending: HashMap::new(), caps: J::Null, ready: false, waiting: vec![], docs: HashMap::new(), raw: HashMap::new(), work: HashMap::new(), lang, child: None };
        let yes = || obj([("dynamicRegistration", false.into())]);
        let folder = obj([("uri", uri(root).into()), ("name", root.file_name().unwrap_or_default().to_string_lossy().to_string().into())]);
        let caps = obj([
            ("textDocument", obj([
                ("synchronization", obj([("didSave", true.into())])), ("publishDiagnostics", obj([])), ("diagnostic", yes()), ("definition", yes()), ("references", yes()), ("formatting", yes()), ("rename", yes()),
                ("completion", obj([("completionItem", obj([("snippetSupport", false.into()), ("resolveSupport", obj([("properties", J::Arr(vec!["additionalTextEdits".into()]))]))]))])),
                ("hover", obj([("contentFormat", J::Arr(vec!["plaintext".into(), "markdown".into()]))])),
                ("codeAction", obj([("codeActionLiteralSupport", obj([("codeActionKind", obj([("valueSet", J::Arr(vec!["quickfix".into(), "refactor".into(), "source".into()]))]))])), ("dataSupport", true.into()), ("resolveSupport", obj([("properties", J::Arr(vec!["edit".into()]))]))])),
            ])),
            ("workspace", obj([("applyEdit", true.into()), ("configuration", true.into()), ("workspaceFolders", true.into()), ("workspaceEdit", obj([("documentChanges", true.into())]))])),
            ("window", obj([("workDoneProgress", true.into())])),
        ]);
        let id = s.id(Ask::Init);
        let _ = s.tx.send(request(id, "initialize", obj([("processId", (std::process::id() as usize).into()), ("clientInfo", obj([("name", "Laghu".into())])), ("rootUri", uri(root).into()), ("workspaceFolders", J::Arr(vec![folder])), ("capabilities", caps), ("initializationOptions", options)])));
        s
    }
    pub fn start(c: &crate::proc::Cmd, root: &Path, lang: &'static str, got: impl Fn(Option<J>) + Send + 'static) -> Result<Server, String> {
        let mut k = std::process::Command::new(&c.program);
        k.args(&c.args).envs(c.env.iter().map(|(a, b)| (a, b))).current_dir(root).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
        // Own process group, so that stopping it also stops the JVM behind a launch script.
        #[cfg(unix)]
        { use std::os::unix::process::CommandExt; k.process_group(0); }
        let mut child = k.spawn().map_err(|e| format!("Could not start {}: {e}", c.program.display()))?;
        let mut s = Server::over(child.stdout.take().unwrap(), child.stdin.take().unwrap(), root, lang, options(lang, c.env.iter().find(|e| e.0 == "JAVA_HOME").map(|e| Path::new(&e.1))), got);
        s.child = Some(child);
        Ok(s)
    }
    fn id(&mut self, a: Ask) -> usize { let i = self.next; self.next += 1; self.pending.insert(i, a); i }
    fn say(&mut self, j: J) { if self.ready { let _ = self.tx.send(j); } else { self.waiting.push(j) } }
    fn ask(&mut self, a: Ask, method: &str, params: J) { let i = self.id(a); self.say(request(i, method, params)) }
    pub fn can(&self, what: &str) -> bool { self.ready && self.caps.at(what).some() }
    /// What the server says it is busy with.
    pub fn status(&self) -> String { if !self.ready { "Starting code analysis".into() } else { self.work.values().next().cloned().unwrap_or_default() } }

    /// Sends the text if it changed. While typing it waits for a short rest, unless `now` is set. Returns true if a send is due soon.
    pub fn sync(&mut self, p: &Path, text: &str, now: bool) -> bool {
        let id = obj([("uri", uri(p).into())]);
        let mut sent = false;
        match self.docs.get_mut(p) {
            None => {
                self.docs.insert(p.into(), Doc { version: 1, text: text.into(), due: None });
                let l = self.lang;
                self.say(notice("textDocument/didOpen", obj([("textDocument", obj([("uri", uri(p).into()), ("languageId", l.into()), ("version", 1.into()), ("text", text.into())]))])));
                sent = true;
            }
            Some(d) if d.text == text => d.due = None,
            Some(d) => {
                let due = *d.due.get_or_insert(Instant::now() + Duration::from_millis(350));
                if !now && Instant::now() < due { return true }
                d.version += 1;
                d.text = text.into();
                d.due = None;
                let v = d.version;
                self.say(notice("textDocument/didChange", obj([("textDocument", obj([("uri", uri(p).into()), ("version", v.into())])), ("contentChanges", J::Arr(vec![obj([("text", text.into())])]))])));
                sent = true;
            }
        }
        if sent && self.can("diagnosticProvider") { self.ask(Ask::Pull(p.into()), "textDocument/diagnostic", obj([("textDocument", id)])) }
        false
    }
    pub fn saved(&mut self, p: &Path) { if self.docs.contains_key(p) { self.say(notice("textDocument/didSave", obj([("textDocument", obj([("uri", uri(p).into())]))]))) } }
    /// Tells the server about closed files.
    pub fn keep(&mut self, open: impl Fn(&Path) -> bool) {
        let gone: Vec<PathBuf> = self.docs.keys().filter(|p| !open(p)).cloned().collect();
        for p in gone { self.docs.remove(&p); self.raw.remove(&p); self.say(notice("textDocument/didClose", obj([("textDocument", obj([("uri", uri(&p).into())]))]))) }
    }
    fn here(&self, p: &Path, at: usize) -> Vec<(String, J)> { vec![("textDocument".into(), obj([("uri", uri(p).into())])), ("position".into(), self.docs.get(p).map_or(J::Null, |d| pos(&d.text, at.min(d.text.len()))))] }
    /// Asks about the byte offset `at`, after making sure the server has the current text.
    pub fn query(&mut self, a: Ask, p: &Path, text: &str, at: usize) {
        self.sync(p, text, true);
        let mut v = self.here(p, at);
        let m = match &a {
            Ask::Complete { .. } | Ask::Again(..) => "completion", Ask::Hover(..) => "hover", Ask::Definition => "definition",
            Ask::References => { v.push(("context".into(), obj([("includeDeclaration", true.into())]))); "references" }
            Ask::Rename(n) => { v.push(("newName".into(), n.as_str().into())); "rename" }
            Ask::Format(_) => { v.truncate(1); v.push(("options".into(), obj([("tabSize", 4.into()), ("insertSpaces", true.into())]))); "formatting" }
            Ask::Actions => {
                let q = v.pop().unwrap().1;
                let line = q.at("line").num();
                let d = self.raw.get(p).into_iter().flatten().filter(|d| (d.at("range.start.line").num()..=d.at("range.end.line").num()).contains(&line)).cloned().collect();
                v.push(("range".into(), obj([("start", q.clone()), ("end", q)])));
                v.push(("context".into(), obj([("diagnostics", J::Arr(d))])));
                "codeAction"
            }
            _ => return,
        };
        self.ask(a, &format!("textDocument/{m}"), J::Obj(v))
    }
    pub fn resolve(&mut self, p: &Path, line: usize, raw: J) { if self.can("completionProvider.resolveProvider") { self.ask(Ask::Resolve(p.into(), line, Some(raw.clone())), "completionItem/resolve", raw) } }
    /// Carries out a chosen fix. Returns its edit if it came with one.
    pub fn run_action(&mut self, a: J) -> Option<J> {
        if a.at("edit").some() { let c = a.at("command").clone(); self.command(&c); return Some(a.at("edit").clone()) }
        if matches!(a.at("command"), J::Str(_)) { self.command(&a) } else if a.at("command").some() { let c = a.at("command").clone(); self.command(&c) } else { self.ask(Ask::ResolveAction, "codeAction/resolve", a) }
        None
    }
    fn command(&mut self, c: &J) { if c.at("command").some() { self.ask(Ask::Quiet, "workspace/executeCommand", obj([("command", c.at("command").clone()), ("arguments", c.at("arguments").clone())])) } }

    pub fn problems(&self, p: &Path) -> Vec<Problem> {
        self.raw.get(p).into_iter().flatten().filter(|d| matches!(d.at("severity").num(), 0..=2)).map(|d| Problem { error: d.at("severity").num() < 2, file: p.into(), line: d.at("range.start.line").num() + 1, col: d.at("range.start.character").num() + 1, msg: d.at("message").str().into() }).collect()
    }
    pub fn all_problems(&self) -> Vec<Problem> { let mut k: Vec<&PathBuf> = self.raw.keys().collect(); k.sort(); k.into_iter().flat_map(|p| self.problems(p)).collect() }

    pub fn handle(&mut self, m: J) -> Vec<Out> {
        let method = m.at("method").str().to_string();
        if m.at("id").some() && !method.is_empty() { return self.asked(&method, &m) }
        if !method.is_empty() { self.told(&method, m.at("params")); return vec![] }
        let Some(a) = self.pending.remove(&m.at("id").num()) else { return vec![] };
        let r = m.at("result");
        if m.at("error").some() {
            let e = m.at("error.message").str().to_string();
            return match a { // A server may forget a list once it is asked for the next one.
                Ask::Resolve(p, line, Some(raw)) => vec![Out::Again(p, line, raw)], Ask::Init => vec![Out::Failed(format!("Code analysis could not start: {e}"))], Ask::Rename(_) | Ask::Format(_) => vec![Out::Failed(e)], Ask::Definition => vec![Out::Goto(vec![])], Ask::References => vec![Out::Refs(vec![])], _ => vec![] };
        }
        match a {
            Ask::Init => {
                self.caps = r.at("capabilities").clone();
                self.ready = true;
                let _ = self.tx.send(notice("initialized", obj([])));
                for j in std::mem::take(&mut self.waiting) { let _ = self.tx.send(j); }
                if self.can("diagnosticProvider") { for p in self.docs.keys().cloned().collect::<Vec<_>>() { self.pull(p) } }
                vec![Out::Ready]
            }
            Ask::Complete { path, at } => { let v = if let J::Arr(v) = r { v } else { r.at("items").arr() }; // The server's own order decides between names that match equally well.
                let mut v: Vec<&J> = v.iter().collect();
                v.sort_by_key(|i| Some(i.at("sortText").str()).filter(|s| !s.is_empty()).unwrap_or(i.at("label").str()));
                vec![Out::Items(path, at, v.into_iter().take(400).map(item).collect())] }
            Ask::Again(p, line, raw) => {
                let v = if let J::Arr(v) = r { v } else { r.at("items").arr() };
                if let Some(i) = v.iter().find(|i| i.at("label").str() == raw.at("label").str() && i.at("detail").str() == raw.at("detail").str()) { self.ask(Ask::Resolve(p, line, None), "completionItem/resolve", i.clone()) }
                vec![]
            }
            Ask::Resolve(p, line, _) => { let e: Vec<J> = above(r, line); if e.is_empty() { vec![] } else { vec![Out::Extra(p, line, e)] } }
            Ask::Hover(p, at) => { let t = plain(r.at("contents")); if t.is_empty() { vec![] } else { vec![Out::Hover(p, at, t)] } }
            Ask::Definition => vec![Out::Goto(places(r))],
            Ask::References => vec![Out::Refs(places(r))],
            Ask::Rename(n) => vec![Out::Preview(format!("Rename to {n}"), r.clone())],
            Ask::Format(p) => vec![Out::Edit(obj([("changes", J::Obj(vec![(uri(&p), r.clone())]))]))],
            Ask::Actions => vec![Out::Actions(r.arr().iter().filter(|a| !a.at("disabled").some()).cloned().collect())],
            Ask::ResolveAction => { let c = r.at("command").clone(); self.command(&c); if r.at("edit").some() { vec![Out::Edit(r.at("edit").clone())] } else { vec![] } }
            Ask::Pull(p) => { if r.at("kind").str() != "unchanged" { self.raw.insert(p, r.at("items").arr().to_vec()); } vec![] }
            Ask::Quiet => vec![],
        }
    }
    fn pull(&mut self, p: PathBuf) { let u = uri(&p); self.ask(Ask::Pull(p), "textDocument/diagnostic", obj([("textDocument", obj([("uri", u.into())]))])) }
    /// Requests from the server. Each one needs an answer, or some servers stop.
    fn asked(&mut self, method: &str, m: &J) -> Vec<Out> {
        let (mut out, p) = (vec![], m.at("params"));
        let r = match method {
            "workspace/configuration" => J::Arr(p.at("items").arr().iter().map(|_| J::Null).collect()),
            "workspace/applyEdit" => { out.push(Out::Edit(p.at("edit").clone())); obj([("applied", true.into())]) }
            "workspace/diagnostic/refresh" => { for p in self.docs.keys().cloned().collect::<Vec<_>>() { self.pull(p) } J::Null }
            _ => J::Null,
        };
        let _ = self.tx.send(obj([("jsonrpc", "2.0".into()), ("id", m.at("id").clone()), ("result", r)]));
        out
    }
    fn told(&mut self, method: &str, p: &J) {
        match method {
            "textDocument/publishDiagnostics" => if let Some(f) = path(p.at("uri").str()) { let v = p.at("diagnostics").arr(); if v.is_empty() { self.raw.remove(&f); } else { self.raw.insert(f, v.to_vec()); } },
            "$/progress" => {
                let mut k = String::new();
                p.at("token").write(&mut k);
                let v = p.at("value");
                match v.at("kind").str() { "end" => { self.work.remove(&k); } "begin" => { self.work.insert(k, v.at("title").str().into()); } _ => {} }
            }
            _ => {}
        }
    }
    pub fn stop(&mut self) {
        let i = self.id(Ask::Quiet);
        let _ = self.tx.send(request(i, "shutdown", J::Null));
        let _ = self.tx.send(notice("exit", J::Null));
        let Some(mut c) = self.child.take() else { return };
        std::thread::spawn(move || {
            for _ in 0..20 { if !matches!(c.try_wait(), Ok(None)) { return } std::thread::sleep(Duration::from_millis(100)) }
            #[cfg(unix)]
            let _ = std::process::Command::new("/bin/sh").args(["-c", &format!("kill -TERM -{}", c.id())]).status();
            let _ = c.kill();
            let _ = c.wait();
        });
    }
}
impl Drop for Server { fn drop(&mut self) { if let Some(c) = &mut self.child { #[cfg(unix)] let _ = std::process::Command::new("/bin/sh").args(["-c", &format!("kill -TERM -{}", c.id())]).status(); let _ = c.kill(); let _ = c.wait(); } } }

fn request(id: usize, method: &str, params: J) -> J { obj([("jsonrpc", "2.0".into()), ("id", id.into()), ("method", method.into()), ("params", params)]) }
fn notice(method: &str, params: J) -> J { obj([("jsonrpc", "2.0".into()), ("method", method.into()), ("params", params)]) }
fn item(i: &J) -> Item {
    let label = i.at("label").str();
    let insert = [i.at("textEdit.newText"), i.at("insertText")].iter().map(|s| s.str()).find(|s| !s.is_empty()).unwrap_or(label);
    let detail = [i.at("labelDetails.description"), i.at("detail"), i.at("labelDetails.detail")].iter().map(|s| s.str()).find(|s| !s.is_empty()).unwrap_or("");
    let filter = Some(i.at("filterText").str()).filter(|s| !s.is_empty()).unwrap_or(label);
    Item { label: label.into(), detail: detail.into(), insert: insert.into(), import: None, remote: Some(Box::new((filter.into(), i.clone()))) }
}
/// The extra edits of an item, such as an import. Only those above `line` are safe once its text is in.
pub fn above(i: &J, line: usize) -> Vec<J> { i.at("additionalTextEdits").arr().iter().filter(|e| e.at("range.end.line").num() < line).cloned().collect() }
fn places(r: &J) -> Vec<(PathBuf, usize, usize)> {
    let one = std::slice::from_ref(r);
    let v = if let J::Arr(v) = r { v } else { one };
    v.iter().filter_map(|l| { let (u, s) = if l.at("targetUri").some() { (l.at("targetUri"), l.at("targetSelectionRange.start")) } else { (l.at("uri"), l.at("range.start")) }; Some((path(u.str())?, s.at("line").num() + 1, s.at("character").num() + 1)) }).collect()
}
/// Hover text without Markdown code fences.
fn plain(c: &J) -> String {
    let s = match c { J::Arr(v) => v.iter().map(plain).collect::<Vec<_>>().join("\n"), J::Str(s) => s.clone(), o => o.at("value").str().into() };
    s.lines().filter(|l| !l.trim_start().starts_with("```") && l.trim() != "---" && !l.starts_with("Source: *[")).collect::<Vec<_>>().join("\n").trim().chars().take(1500).collect()
}

// ---- Which servers exist ----

pub struct Kind { pub lang: &'static str, pub name: &'static str, pub note: &'static str, pub mb: usize }
pub const KINDS: [Kind; 2] = [
    Kind { lang: "kotlin", name: "Kotlin, by JetBrains", note: "An early version. Takes 1.1 GB on disk. Free to use, but parts of it are not open source.", mb: 371 },
    Kind { lang: "java", name: "Java, by Eclipse", note: "Open source (EPL 2.0). Needs JDK 25 or newer.", mb: 51 },
];
/// Where a server is or will be. One that was downloaded under the program's old name stays there, because it is large.
pub fn home(lang: &str) -> PathBuf { place(&crate::app::Config::dir(), &crate::app::Config::old_dir(), lang) }
fn place(new: &Path, old: &Path, lang: &str) -> PathBuf {
    let (n, o) = (new.join("servers").join(lang), old.join("servers").join(lang));
    if !n.exists() && KINDS.iter().any(|k| k.lang == lang) && o.is_dir() { o } else { n }
}
fn on_path(n: &str) -> Option<PathBuf> { std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(n)).find(|p| p.is_file()) }
/// Looks a few folders down, because archives differ in how they nest.
fn below(d: &Path, depth: usize, ok: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(d).ok()?.flatten().map(|e| e.path()).collect();
    v.sort();
    v.iter().find(|p| ok(p)).cloned().or_else(|| if depth == 0 { None } else { v.iter().filter(|p| p.is_dir()).find_map(|p| below(p, depth - 1, ok)) })
}
/// Settings the Java server needs for Android projects.
fn options(lang: &str, gradle_jdk: Option<&Path>) -> J {
    if lang != "java" { return obj([]) }
    // The server's own support for Android stops at older Gradle plugins, so it gets a script that describes the modules.
    let script = crate::app::Config::dir().join("servers/android.gradle");
    let mut g = vec![];
    if std::fs::create_dir_all(script.parent().unwrap()).and_then(|_| std::fs::write(&script, include_str!("android.gradle"))).is_ok() { g.push(("arguments".into(), J::Arr(vec!["--init-script".into(), script.display().to_string().into()]))) }
    // The server needs a newer JDK than many versions of Gradle can run on.
    if let Some(j) = gradle_jdk { g.push(("java".into(), obj([("home", j.display().to_string().into())]))) }
    let v = vec![("import".into(), obj([("gradle", J::Obj(g))]))];
    obj([("settings", obj([("java", J::Obj(v))]))])
}
/// The command that starts a server, if it is installed here or on the PATH.
pub fn command(lang: &str, t: &crate::sdk::Tools, root: &Path) -> Option<crate::proc::Cmd> {
    let c = |p: PathBuf, a: &[&str]| Some(t.env(crate::proc::Cmd::new(p, a)));
    let named = |n: &'static str| move |p: &Path| p.is_file() && p.file_name().is_some_and(|f| f == n);
    if lang == "kotlin" { return c(below(&home(lang), 5, &named("intellij-server")).or_else(|| on_path("kotlin-lsp"))?, &["--stdio"]) }
    let data = home("java-data").join(root.to_string_lossy().bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3)).to_string());
    let data = data.display().to_string();
    let Some(jar) = below(&home(lang), 2, &|p| p.is_file() && p.file_name().is_some_and(|f| { let f = f.to_string_lossy(); f.starts_with("org.eclipse.equinox.launcher_") && f.ends_with(".jar") })) else { return c(on_path("jdtls")?, &["-data", &data]) };
    let os = match (cfg!(target_os = "macos"), cfg!(windows), cfg!(target_arch = "aarch64")) { (true, _, true) => "config_mac_arm", (true, ..) => "config_mac", (_, true, _) => "config_win", (_, _, true) => "config_linux_arm", _ => "config_linux" };
    let conf = jar.parent()?.parent()?.join(os).display().to_string();
    c(crate::jdk::for_java_server().or(t.jdk.clone())?.join("bin/java"), &["-Declipse.application=org.eclipse.jdt.ls.core.id1", "-Dosgi.bundles.defaultStartLevel=4", "-Declipse.product=org.eclipse.jdt.ls.core.product", "-Xmx1G", "-Djava.import.generatesMetadataFilesAtProjectRoot=false", "--add-modules=ALL-SYSTEM", "--add-opens", "java.base/java.util=ALL-UNNAMED", "--add-opens", "java.base/java.lang=ALL-UNNAMED", "-jar", &jar.display().to_string(), "-configuration", &conf, "-data", &data])
}
/// Downloads a pinned release, checks its published SHA-256, and unpacks it.
pub fn install_script(lang: &str) -> String {
    let arm = if cfg!(target_arch = "aarch64") { "-aarch64" } else { "" };
    let url = if lang == "kotlin" { format!("https://download.jetbrains.com/language-server/kotlin-server/271.6135.0/kotlin-server-271.6135.0{arm}.{}", if cfg!(target_os = "macos") { "sit" } else { "tar.gz" }) }
        else { "https://download.eclipse.org/jdtls/milestones/1.64.0/jdt-language-server-1.64.0-202612071418.tar.gz".into() };
    let to = home(lang).display().to_string().replace('\'', "'\\''");
    format!(r#"set -e
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
echo "Downloading {url}"
curl -fL --progress-bar '{url}' -o "$tmp/a"
want=$(curl -fsSL '{url}.sha256' | grep -oE '[0-9a-fA-F]{{64}}' | head -1)
got=$( (shasum -a 256 "$tmp/a" 2>/dev/null || sha256sum "$tmp/a") | cut -d' ' -f1)
[ -n "$want" ] && [ "$want" = "$got" ] || {{ echo "The download does not match its published checksum, so it was not installed."; exit 1; }}
mkdir "$tmp/x"
case '{url}' in *.sit) unzip -q "$tmp/a" -d "$tmp/x";; *) tar -xzf "$tmp/a" -C "$tmp/x";; esac
mkdir -p "$(dirname '{to}')"
[ ! -e '{to}' ] || {{ echo "It is already installed."; exit 0; }}
mv "$tmp/x" '{to}'
echo "Installed to {to}""#)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn json_round_trips() {
        let s = r#"{"a":[1,-2.5,true,null,"x\"\\\n\u00e9\ud83d\ude00"],"b":{}}"#;
        let j = J::parse(s).unwrap();
        assert_eq!(j.at("a").arr()[4].str(), "x\"\\\né😀");
        let mut o = String::new();
        j.write(&mut o);
        assert_eq!(J::parse(&o), Some(j));
        for bad in ["", "{", "[1,]", "\"a", "{\"a\" 1}", "nul", "1 2"] { assert!(J::parse(bad).is_none(), "{bad}") }
        assert!(J::parse(&"[".repeat(5000)).is_none());
    }
    #[test] fn positions_and_edits() {
        let t = "aé😀b\nxy\n";
        let at = t.find('b').unwrap();
        let p = pos(t, at);
        assert_eq!((p.at("line").num(), p.at("character").num(), offset(t, &p)), (0, 4, at));
        let e = |l: usize, a: usize, b: usize, s: &str| obj([("range", obj([("start", obj([("line", l.into()), ("character", a.into())])), ("end", obj([("line", l.into()), ("character", b.into())]))])), ("newText", s.into())]);
        assert_eq!(apply("one two\nthree", &[e(0, 0, 3, "1"), e(1, 0, 5, "3"), e(0, 4, 7, "2")]), "1 2\n3");
        assert_eq!(offset("ab", &obj([("line", 9.into()), ("character", 9.into())])), 2);
    }
    #[test] fn paths() { let p = Path::new("/a b/ü/x#.kt"); assert_eq!(uri(p), "file:///a%20b/%C3%BC/x%23.kt"); assert_eq!(path(&uri(p)).as_deref(), Some(p)); assert!(path("jdt://x").is_none()) }
    #[test] fn a_server_from_the_old_name_is_still_used() {
        let root = std::env::temp_dir().join(format!("laghu-place-{}", std::process::id()));
        let (old, new) = (root.join("ferrostudio"), root.join("laghu"));
        std::fs::create_dir_all(old.join("servers/kotlin")).unwrap();
        std::fs::create_dir_all(old.join("servers/java-data")).unwrap();
        assert_eq!((place(&new, &old, "kotlin"), place(&new, &old, "java"), place(&new, &old, "java-data")), (old.join("servers/kotlin"), new.join("servers/java"), new.join("servers/java-data")));
        std::fs::create_dir_all(new.join("servers/kotlin")).unwrap();
        assert_eq!(place(&new, &old, "kotlin"), new.join("servers/kotlin"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
