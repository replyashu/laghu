//! Profiling with tools already on the device: live use, CPU samples from simpleperf, and heap dumps.
use crate::sdk;
use std::collections::{HashMap, VecDeque};
use std::path::Path;

// ---- Live use ----

/// One reading. CPU is a share of the whole device, memory in KB, network in bytes per second.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Point { pub cpu: f32, pub other: f32, pub java: u32, pub native: u32, pub graphics: u32, pub total: u32, pub rx: f32, pub tx: f32 }

#[derive(Default)]
pub struct Live { pub points: VecDeque<Point>, pub pid: u32, last: Option<(u64, u64, u64)>, net: Option<(u64, u64, f64)>, block: Vec<String> }

/// A loop for the device's shell. Its input closes when FerroStudio ends in any way, and then `read` fails with 1 instead of waiting a second.
pub fn script(app: &str) -> String {
    format!(r#"n=0; while true; do p=$(pidof {app}); p=${{p%% *}}; echo "@pid $p"; echo "@up $(cat /proc/uptime)"; if [ -n "$p" ]; then
echo "@stat $(cat /proc/$p/stat)"; head -1 /proc/stat; u=$(stat -c %u /proc/$p)
if [ $((n % 2)) = 0 ]; then echo "@net $u"; {{ dumpsys connectivity trafficcontroller; dumpsys netstats; }} 2>/dev/null | grep -E "^ *$u [0-9]+ [0-9]+ [0-9]+ [0-9]+ *$" | head -1; fi
if [ $((n % 3)) = 0 ]; then dumpsys meminfo -s $p | grep -E "Java Heap:|Native Heap:|Graphics:|TOTAL"; fi
fi; echo "@end" || exit; n=$((n+1)); read -t 1 x; [ $? = 1 ] && exit; done"#)
}

impl Live {
    /// Takes a line of the loop's output. True when a reading is complete.
    pub fn line(&mut self, l: &str) -> bool {
        if l.trim() != "@end" { if self.block.len() < 60 { self.block.push(l.trim().into()) } return false }
        let b = std::mem::take(&mut self.block);
        let find = |p: &str| b.iter().find_map(|l| l.strip_prefix(p));
        let pid = find("@pid ").and_then(|p| p.trim().parse().ok()).unwrap_or(0);
        let mut p = self.points.back().copied().unwrap_or_default();
        if pid != self.pid { (self.pid, self.last, self.net) = (pid, None, None); p = Point::default() }
        if pid == 0 { self.push(Point::default()); return true }
        // The name in brackets may hold spaces, so counting starts after it.
        let own = find("@stat ").and_then(|s| s.rsplit_once(')')).map(|s| s.1.split_whitespace().skip(11).take(2).filter_map(|x| x.parse::<u64>().ok()).sum::<u64>());
        let all: Option<Vec<u64>> = find("cpu ").map(|s| s.split_whitespace().take(8).filter_map(|x| x.parse().ok()).collect());
        if let (Some(own), Some(a)) = (own, all.filter(|a| a.len() >= 5)) {
            let (sum, idle) = (a.iter().sum::<u64>(), a[3] + a[4]);
            if let Some((o, s, i)) = self.last && sum > s {
                let d = (sum - s) as f32;
                p.cpu = (own.saturating_sub(o) as f32 / d * 100.0).min(100.0);
                p.other = ((d - idle.saturating_sub(i) as f32) / d * 100.0 - p.cpu).clamp(0.0, 100.0 - p.cpu);
            }
            self.last = Some((own, sum, idle));
        }
        if let (Some(uid), Some(up)) = (find("@net "), find("@up ").and_then(|u| u.split(' ').next()?.parse::<f64>().ok())) {
            let n: Vec<u64> = find(&format!("{} ", uid.trim())).map(|s| s.split_whitespace().filter_map(|x| x.parse().ok()).collect()).unwrap_or_default();
            // Without a counter the app has not used the network yet.
            let (rx, tx) = if n.len() == 4 { (n[0], n[2]) } else { (0, 0) };
            if let Some((r, t, u)) = self.net && up > u { p.rx = (rx.saturating_sub(r) as f64 / (up - u)) as f32; p.tx = (tx.saturating_sub(t) as f64 / (up - u)) as f32; }
            self.net = Some((rx, tx, up));
        }
        let kb = |k: &str| find(k).and_then(|s| s.split_whitespace().next()?.parse().ok());
        if let Some(v) = kb("Java Heap:") { p.java = v }
        if let Some(v) = kb("Native Heap:") { p.native = v }
        if let Some(v) = kb("Graphics:") { p.graphics = v }
        if let Some(v) = kb("TOTAL PSS:").or(kb("TOTAL:")) { p.total = v }
        self.push(p);
        true
    }
    fn push(&mut self, p: Point) { self.points.push_back(p); if self.points.len() > 300 { self.points.pop_front(); } }
}

// ---- CPU recording ----

/// A call and what it called. `own` counts samples taken in the call itself.
#[derive(Default, Debug, Clone)]
pub struct Node { pub name: String, pub total: u32, pub own: u32, pub kids: Vec<Node> }
#[derive(Default, Debug)]
pub struct Cpu { pub threads: Vec<Node>, pub hot: Vec<(String, u32, u32)>, pub samples: u32, pub secs: u32 }

/// Reads the text of `simpleperf report-sample --show-callchain`.
pub fn read_samples(r: impl std::io::BufRead, secs: u32) -> Cpu {
    fn add(n: &mut Node, stack: &[String]) {
        n.total += 1;
        let Some((last, rest)) = stack.split_last() else { n.own += 1; return };
        let i = n.kids.iter().position(|k| k.name == *last).unwrap_or_else(|| { n.kids.push(Node { name: last.clone(), ..Default::default() }); n.kids.len() - 1 });
        add(&mut n.kids[i], rest)
    }
    let mut c = Cpu { secs, ..Default::default() };
    let mut hot: HashMap<String, (u32, u32)> = HashMap::new();
    let (mut thread, mut tid, mut stack, mut file) = (String::new(), String::new(), Vec::<String>::new(), String::new());
    let mut end = |thread: &str, tid: &str, stack: &mut Vec<String>| {
        if stack.is_empty() { return }
        // Very deep recursion is cut at the caller's end.
        stack.truncate(200);
        c.samples += 1;
        let name = format!("{thread} ({tid})");
        let i = c.threads.iter().position(|t| t.name == name).unwrap_or_else(|| { c.threads.push(Node { name, ..Default::default() }); c.threads.len() - 1 });
        add(&mut c.threads[i], stack);
        hot.entry(stack[0].clone()).or_default().0 += 1;
        let mut seen = std::collections::HashSet::new();
        for s in stack.iter() { if seen.insert(s.as_str()) { hot.entry(s.clone()).or_default().1 += 1 } }
        stack.clear();
    };
    for l in r.lines().map_while(Result::ok) {
        let l = l.trim();
        if l == "sample:" { end(&thread, &tid, &mut stack) }
        else if let Some(t) = l.strip_prefix("thread_name: ") { thread = t.into() }
        else if let Some(t) = l.strip_prefix("thread_id: ") { tid = t.into() }
        else if let Some(t) = l.strip_prefix("file: ") { file = t.rsplit('/').next().unwrap_or(t).into() }
        // The sample's own symbol comes first, and the call chain repeats only its callers.
        else if let Some(t) = l.strip_prefix("symbol: ") { stack.push(if t.is_empty() || t == "unknown" || t.contains("[+") { format!("[{file}]") } else { t.into() }) }
    }
    end(&thread, &tid, &mut stack);
    fn sort(n: &mut Node) { n.kids.sort_by_key(|k| std::cmp::Reverse(k.total)); n.kids.iter_mut().for_each(sort) }
    c.threads.sort_by_key(|k| std::cmp::Reverse(k.total));
    c.threads.iter_mut().for_each(sort);
    c.hot = hot.into_iter().map(|(n, (o, t))| (n, o, t)).collect();
    c.hot.sort_by(|a, b| (b.1, b.2, &a.0).cmp(&(a.1, a.2, &b.0)));
    c.hot.truncate(400);
    c
}

/// Names this session's files on the device, so nothing else there is touched.
fn remote(kind: &str) -> String { format!("/data/local/tmp/ferrostudio-{}-{}.{kind}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())) }

pub fn record(adb: &Path, serial: &str, app: &str, secs: u32) -> Result<Cpu, String> {
    let sh = |s: &str| sdk::adb(adb, serial, &["shell", s]).output();
    if sh("command -v simpleperf").is_err() { return Err("This device has no simpleperf, which CPU recording needs. Android 10 and newer have it.".into()) }
    let (perf, text) = (remote("perf"), remote("txt"));
    let local = std::env::temp_dir().join(text.rsplit('/').next().unwrap());
    let run = || {
        let go = |event: &str| sh(&format!("simpleperf record --app {app} -e {event} -f 1000 -g --duration {secs} -o {perf} 2>&1"));
        // Emulators have no cycle counter, so the clock stands in.
        go("cpu-cycles:u").or_else(|_| go("cpu-clock:u")).map_err(|e| {
            let last = e.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").to_string();
            format!("Recording failed. The app must be running, and be a debug build or marked profileable. {last}")
        })?;
        sh(&format!("simpleperf report-sample -i {perf} --show-callchain -o {text}"))?;
        sdk::adb(adb, serial, &["pull", &text, &local.display().to_string()]).output()?;
        let f = std::fs::File::open(&local).map_err(|e| e.to_string())?;
        Ok(read_samples(std::io::BufReader::new(f), secs))
    };
    let r = run();
    let _ = sh(&format!("rm -f {perf} {text}"));
    let _ = std::fs::remove_file(&local);
    r
}

// ---- Heap dumps ----

#[derive(Debug, Clone, Default)]
pub struct Class { pub name: String, pub count: u32, pub shallow: u64, pub retained: u64 }
/// A closed activity that is still in memory, with the references that keep it there.
#[derive(Debug, Clone)]
pub struct Leak { pub name: String, pub retained: u64, pub path: Vec<String> }
#[derive(Debug, Default)]
pub struct Heap { pub classes: Vec<Class>, pub leaks: Vec<Leak>, pub objects: u32, pub bytes: u64 }

pub fn dump(adb: &Path, serial: &str, app: &str, keep: &Path) -> Result<Heap, String> {
    let sh = |s: &str| sdk::adb(adb, serial, &["shell", s]).output();
    let file = remote("hprof");
    let run = || {
        let out = sh(&format!("am dumpheap -g {app} {file} 2>&1"))?;
        if out.contains("Exception") || out.contains("Error") { return Err(format!("The heap dump failed. The app must be running, and be a debug build. {}", out.lines().find(|l| l.contains("Exception") || l.contains("Error")).unwrap_or(""))) }
        // Older versions return before the file is complete, so wait until it stops growing.
        let (mut was, mut same) = (0u64, 0);
        for _ in 0..120 {
            let n = sh(&format!("stat -c %s {file}")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
            same = if n > 0 && n == was { same + 1 } else { 0 };
            if same == 2 { break }
            was = n;
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        if same < 2 { return Err("The heap dump did not finish.".into()) }
        sdk::adb(adb, serial, &["pull", &file, &keep.display().to_string()]).output()?;
        read_heap(&std::fs::read(keep).map_err(|e| e.to_string())?)
    };
    let r = run();
    let _ = sh(&format!("rm -f {file}"));
    r
}

struct Rd<'a> { b: &'a [u8], i: usize }
impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> { let e = self.i.checked_add(n).filter(|e| *e <= self.b.len()).ok_or("The heap dump is cut short.")?; let s = &self.b[self.i..e]; self.i = e; Ok(s) }
    fn u1(&mut self) -> Result<u8, String> { Ok(self.take(1)?[0]) }
    fn u2(&mut self) -> Result<usize, String> { Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize) }
    fn u4(&mut self) -> Result<u32, String> { Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap())) }
}
fn width(t: u8) -> Result<usize, String> { Ok(match t { 2 | 6 | 10 => 4, 4 | 8 => 1, 5 | 9 => 2, 7 | 11 => 8, _ => return Err(format!("The heap dump has an unknown type {t}.")) }) }
const fn be(b: &[u8], i: usize) -> u32 { u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) }

#[derive(Default)]
struct Kind { sup: u32, size: u32, fields: Vec<(u32, u8)>, statics: Vec<(u32, u32)> }
/// What an object is made of: a class, an instance, references or plain numbers.
#[derive(Clone, Copy, PartialEq)]
enum What { Class, Inst, Refs, Plain }
#[derive(Clone, Copy)]
struct Obj { id: u32, class: u32, at: usize, len: u32, size: u32, what: What, app: bool }

/// Reads an Android heap dump. Sizes are those of the app's own heap, without what every app shares.
pub fn read_heap(b: &[u8]) -> Result<Heap, String> {
    if !b.starts_with(b"JAVA PROFILE") { return Err("This is not a heap dump.".into()) }
    let mut r = Rd { b, i: b.iter().position(|c| *c == 0).ok_or("This is not a heap dump.")? + 1 };
    if r.u4()? != 4 { return Err("Only heap dumps from Android are supported.".into()) }
    r.take(8)?;
    let mut strings: HashMap<u32, &[u8]> = HashMap::new();
    let mut names: HashMap<u32, u32> = HashMap::new();
    let mut kinds: HashMap<u32, Kind> = HashMap::new();
    let mut objs: Vec<Obj> = vec![];
    let mut roots: Vec<(u32, &'static str)> = vec![];
    while r.i < b.len() {
        let tag = r.u1()?;
        r.u4()?;
        let n = r.u4()? as usize;
        let body = r.take(n)?;
        let base = r.i - n;
        let mut r = Rd { b: body, i: 0 };
        match tag {
            1 => { let id = r.u4()?; strings.insert(id, &body[4..]); }
            2 => { r.u4()?; let c = r.u4()?; r.u4()?; names.insert(c, r.u4()?); }
            0x0c | 0x1c => {
                let mut app = true;
                while r.i < body.len() {
                    let t = r.u1()?;
                    let root = match t {
                        0xff | 0x89 | 0x8a | 0x8b | 0x8c | 0x8d | 0x05 | 0x07 => Some((0, match t { 5 => "A loaded class", 7 => "A lock in use", _ => "The system" })),
                        0x01 => Some((4, "Native code")), 0x04 | 0x06 => Some((4, "A thread")), 0x02 | 0x8e => Some((8, "Native code")), 0x03 | 0x08 => Some((8, "A running thread")),
                        _ => None,
                    };
                    if let Some((skip, why)) = root { roots.push((r.u4()?, why)); r.take(skip)?; continue }
                    match t {
                        0x90 => { r.u4()?; }
                        0xfe => { app = r.u4()? == 'A' as u32; r.u4()?; }
                        0x20 => {
                            let id = r.u4()?; r.u4()?;
                            let mut k = Kind { sup: r.u4()?, ..Default::default() };
                            r.take(20)?;
                            k.size = r.u4()?;
                            for _ in 0..r.u2()? { r.u2()?; let t = r.u1()?; r.take(width(t)?)?; }
                            let mut size = 0;
                            for _ in 0..r.u2()? { let n = r.u4()?; let t = r.u1()?; let v = r.take(width(t)?)?; size += v.len() as u32; if t == 2 { k.statics.push((n, be(v, 0))) } }
                            for _ in 0..r.u2()? { let n = r.u4()?; k.fields.push((n, r.u1()?)) }
                            kinds.insert(id, k);
                            objs.push(Obj { id, class: 0, at: 0, len: 0, size, what: What::Class, app });
                        }
                        0x21 => { let id = r.u4()?; r.u4()?; let class = r.u4()?; let len = r.u4()?; let at = base + r.i; r.take(len as usize)?; objs.push(Obj { id, class, at, len, size: 0, what: What::Inst, app }) }
                        0x22 => { let id = r.u4()?; r.u4()?; let len = r.u4()?; let class = r.u4()?; let at = base + r.i; r.take((len as usize).saturating_mul(4))?; objs.push(Obj { id, class, at, len, size: 12u32.saturating_add(len.saturating_mul(4)), what: What::Refs, app }) }
                        0x23 | 0xc3 => { let id = r.u4()?; r.u4()?; let len = r.u4()?; let ty = r.u1()?; let w = width(ty)?; let bytes = (len as usize).saturating_mul(w); if t == 0x23 { r.take(bytes)?; } objs.push(Obj { id, class: ty as u32, at: 0, len, size: (if w == 8 { 16 } else { 12u32 }).saturating_add(bytes as u32), what: What::Plain, app }) }
                        t => return Err(format!("The heap dump has an unknown record {t:#x}.")),
                    }
                }
            }
            _ => {}
        }
    }
    let text = |id: u32| strings.get(&id).map_or("?".into(), |s| String::from_utf8_lossy(s).to_string());
    let class_name = |c: u32| names.get(&c).map_or("?".to_string(), |n| text(*n).replace('/', "."));
    let index: HashMap<u32, u32> = objs.iter().enumerate().map(|(i, o)| (o.id, i as u32 + 1)).collect();
    // Where each class keeps its references, its own fields first, as they are stored.
    let mut layouts: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
    for c in kinds.keys() {
        let (mut v, mut at, mut k, mut depth) = (vec![], 0, *c, 0);
        while let Some(x) = kinds.get(&k) && depth < 200 {
            // A weak reference does not keep anything in memory.
            let weak = matches!(class_name(k).as_str(), "java.lang.ref.Reference") && !class_name(*c).contains("FinalizerReference");
            for (n, t) in &x.fields { if *t == 2 && !(weak && text(*n) == "referent") { v.push((*n, at)) } at += width(*t)? as u32 }
            (k, depth) = (x.sup, depth + 1);
        }
        layouts.insert(*c, v);
    }
    for o in &mut objs { if o.what == What::Inst { o.size = kinds.get(&o.class).map_or(o.len, |k| k.size.max(o.len)) } }
    // Follows references. Object 0 stands for everything that is kept for its own sake.
    let refs = |i: u32, f: &mut dyn FnMut(u32, u32)| {
        if i == 0 { for (r, _) in &roots { if let Some(j) = index.get(r) { f(*j, 0) } } return }
        let o = &objs[i as usize - 1];
        let mut to = |id: u32, how: u32| if id != 0 && let Some(j) = index.get(&id) { f(*j, how) };
        match o.what {
            What::Class => if let Some(k) = kinds.get(&o.id) { for (n, v) in &k.statics { to(*v, *n) } to(k.sup, 0) },
            What::Inst => { to(o.class, 0); if let Some(l) = layouts.get(&o.class) { for (n, at) in l { if at + 4 <= o.len { to(be(b, o.at + *at as usize), *n) } } } }
            What::Refs => for k in 0..o.len as usize { to(be(b, o.at + k * 4), k as u32) },
            What::Plain => {}
        }
    };
    let n = objs.len() + 1;
    // Shortest way to everything, for showing why an object is kept.
    let mut from: Vec<(u32, u32)> = vec![(u32::MAX, 0); n];
    from[0].0 = 0;
    let mut todo = VecDeque::from([0u32]);
    while let Some(i) = todo.pop_front() { refs(i, &mut |j, how| if from[j as usize].0 == u32::MAX { from[j as usize] = (i, how); todo.push_back(j) }) }
    let retained = retained(n, &refs, |i| if i == 0 || !objs[i as usize - 1].app { 0 } else { objs[i as usize - 1].size as u64 });
    let mut by: HashMap<(bool, u32), Class> = HashMap::new();
    let mut h = Heap::default();
    let closed = objs.iter().find(|o| o.what == What::Class && class_name(o.id) == "android.app.Activity").map(|o| o.id);
    let is = |mut c: u32, p: u32| { for _ in 0..200 { if c == p { return true } match kinds.get(&c) { Some(k) => c = k.sup, None => return false } } false };
    for (i, o) in objs.iter().enumerate() {
        if !o.app || from[i + 1].0 == u32::MAX { continue }
        h.objects += 1; h.bytes += o.size as u64;
        let e = by.entry((o.what == What::Plain, if o.what == What::Class { 0 } else { o.class })).or_default();
        e.count += 1; e.shallow += o.size as u64; e.retained = e.retained.max(retained[i + 1]);
        let Some(act) = closed.filter(|a| o.what == What::Inst && is(o.class, *a)) else { continue };
        // Finds Activity.mDestroyed, which follows the fields of its subclasses.
        let (mut at, mut c, mut dead) = (0, o.class, false);
        while let Some(k) = kinds.get(&c) { for (n, t) in &k.fields { if c == act && text(*n) == "mDestroyed" { dead = b.get(o.at + at) == Some(&1) } at += width(*t)? } if c == act { break } c = k.sup }
        if dead {
            let (mut path, mut j) = (vec![], i as u32 + 1);
            while j != 0 && path.len() < 60 {
                let (p, how) = from[j as usize];
                if p == 0 { let id = objs[j as usize - 1].id; path.push(roots.iter().find(|r| r.0 == id).map_or("Kept by the system", |r| r.1).to_string()) }
                else { let q = &objs[p as usize - 1]; path.push(match q.what { What::Class => format!("{}.{} (static)", class_name(q.id), if how == 0 { "class".into() } else { text(how) }), What::Refs => format!("{} item {how}", class_name(q.class)), _ => format!("{}.{}", class_name(q.class), text(how)) }) }
                j = p;
            }
            path.reverse();
            h.leaks.push(Leak { name: class_name(o.class), retained: retained[i + 1], path });
        }
    }
    h.classes = by.into_iter().map(|((plain, c), mut v)| { v.name = if plain { format!("{}[]", ["boolean", "char", "float", "double", "byte", "short", "int", "long"].get((c as usize).wrapping_sub(4)).unwrap_or(&"?")) } else if c == 0 { "Classes".into() } else { class_name(c) }; v }).collect();
    h.classes.sort_by(|a, b| (b.shallow, &a.name).cmp(&(a.shallow, &b.name)));
    h.leaks.sort_by_key(|l| std::cmp::Reverse(l.retained));
    Ok(h)
}

/// How much would be freed with each object: its own size and that of everything only it keeps.
/// Finds dominators with the method of Cooper, Harvey and Kennedy.
fn retained(n: usize, refs: &dyn Fn(u32, &mut dyn FnMut(u32, u32)), size: impl Fn(u32) -> u64) -> Vec<u64> {
    let mut order: Vec<u32> = Vec::with_capacity(n);
    let mut num = vec![u32::MAX; n];
    let mut seen = vec![false; n];
    let mut stack: Vec<(u32, Vec<u32>)> = vec![];
    let kids = |i: u32| { let mut v = vec![]; refs(i, &mut |j, _| v.push(j)); v };
    seen[0] = true;
    stack.push((0, kids(0)));
    while let Some((i, v)) = stack.last_mut() {
        match v.pop() {
            Some(j) => if !seen[j as usize] { seen[j as usize] = true; let k = kids(j); stack.push((j, k)) },
            None => { num[*i as usize] = order.len() as u32; order.push(*i); stack.pop(); }
        }
    }
    let mut start = vec![0u32; n + 1];
    for i in &order { refs(*i, &mut |j, _| start[j as usize + 1] += 1) }
    for i in 0..n { start[i + 1] += start[i] }
    let mut preds = vec![0u32; start[n] as usize];
    let mut at = start.clone();
    for i in &order { refs(*i, &mut |j, _| { preds[at[j as usize] as usize] = *i; at[j as usize] += 1 }) }
    let mut dom = vec![u32::MAX; n];
    dom[0] = 0;
    loop {
        let mut changed = false;
        for &i in order.iter().rev().filter(|i| **i != 0) {
            let mut d = u32::MAX;
            for &p in &preds[start[i as usize] as usize..start[i as usize + 1] as usize] {
                if dom[p as usize] == u32::MAX { continue }
                if d == u32::MAX { d = p; continue }
                let (mut a, mut c) = (p, d);
                while a != c { while num[a as usize] < num[c as usize] { a = dom[a as usize] } while num[c as usize] < num[a as usize] { c = dom[c as usize] } }
                d = a;
            }
            if dom[i as usize] != d { dom[i as usize] = d; changed = true }
        }
        if !changed { break }
    }
    let mut out: Vec<u64> = (0..n as u32).map(size).collect();
    for &i in order.iter().filter(|i| **i != 0) { out[dom[i as usize] as usize] += out[i as usize] }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn readings() {
        let mut l = Live::default();
        let mut feed = |own: u32, sum: u32, net: &str, up: &str| { for s in [format!("@pid 42"), format!("@up {up} 9"), format!("@stat 42 (a b) c) S 1 2 3 4 5 6 7 8 9 10 {own} 0 0"), format!("cpu  {} 0 0 {} 0 0 0 0 0 0", sum / 2, sum - sum / 2), "@net 10205".into(), net.into(), "Java Heap:  2324  18072".into(), "TOTAL PSS:  53829  TOTAL RSS: 1".into()] { assert!(!l.line(&s)) } l.line("@end"); *l.points.back().unwrap() };
        let p = feed(100, 1000, "10205 1000 1 500 1", "10.0");
        assert_eq!((p.cpu, p.java, p.total, p.rx), (0.0, 2324, 53829, 0.0));
        let p = feed(200, 1400, "      10205 5000 4 700 3", "12.0");
        assert_eq!((p.cpu, p.other, p.rx, p.tx), (25.0, 25.0, 2000.0, 100.0));
        for s in ["@pid ", "@up 14.0 1", "@end"] { l.line(s); }
        assert_eq!((l.pid, *l.points.back().unwrap()), (0, Point::default()));
    }
    #[test] fn samples() {
        let one = |t: &str, s: &[&str]| format!("sample:\n  thread_id: 7\n  thread_name: {t}\n  file: /a/libx.so\n  symbol: {}\n  callchain:\n{}", s[0], s[1..].iter().map(|x| format!("    file: /a/base.apk\n    symbol: {x}\n")).collect::<String>());
        let c = read_samples(format!("meta_info:\n  event_type: x\n{}{}{}", one("main", &["b", "a"]), one("main", &["b", "b", "a"]), one("io", &["libx.so[+1f]"])).as_bytes(), 3);
        assert_eq!((c.samples, c.threads.len(), c.threads[0].total), (3, 2, 2));
        let a = &c.threads[0].kids[0];
        assert_eq!((a.name.as_str(), a.total, a.own, a.kids[0].name.as_str(), a.kids[0].total, a.kids[0].own), ("a", 2, 0, "b", 2, 1));
        assert_eq!(c.hot[0], ("b".to_string(), 2, 2));
        assert_eq!(c.threads[1].kids[0].name, "[libx.so]");
    }
    #[test] fn retained_sizes() {
        // 0 → 1 → {2, 3} → 4, and 0 → 5 → 4 makes 4 shared.
        let g: [&[u32]; 6] = [&[1, 5], &[2, 3], &[4], &[4], &[], &[4]];
        let r = |i: u32, f: &mut dyn FnMut(u32, u32)| for j in g[i as usize] { f(*j, 0) };
        assert_eq!(retained(6, &r, |i| i as u64), [15, 6, 2, 3, 4, 5]);
    }
    #[test] fn broken_dumps_are_refused() {
        assert!(read_heap(b"nonsense").is_err());
        let mut d = b"JAVA PROFILE 1.0.3\0\0\0\0\x04\0\0\0\0\0\0\0\0\x0c\0\0\0\0\0\0\0\x05\x21\0\0\0\x01".to_vec();
        assert!(read_heap(&d).is_err());
        d.truncate(40);
        assert!(read_heap(&d).is_err());
    }
    /// Reads a real dump. Run with FS_HPROF set.
    #[test] #[ignore] fn reads_a_real_dump() {
        let b = std::fs::read(std::env::var("FS_HPROF").unwrap()).unwrap();
        let t = std::time::Instant::now();
        let h = read_heap(&b).unwrap();
        println!("{} objects, {} bytes, {:?}", h.objects, h.bytes, t.elapsed());
        for c in h.classes.iter().take(12) { println!("{c:?}") }
        println!("{:#?}", h.leaks);
        assert!(h.leaks.iter().any(|l| l.name.ends_with("LeakActivity") && l.path.iter().any(|p| p.contains("Keeper.kept"))));
    }
}
