//! Looks inside a running app: the views on screen, its files and its databases.
//! Files are reached with `run-as`, which only works for debuggable apps.
use crate::proc::Cmd;
use crate::sdk;
use std::path::{Path, PathBuf};

/// Where to look: adb, the device and the app.
#[derive(Clone, Debug)]
pub struct At { pub adb: PathBuf, pub serial: String, pub app: String }

/// Quotes one word for the device's shell.
pub fn q(s: &str) -> String { format!("'{}'", s.replace('\'', "'\\''")) }

impl At {
    pub fn sh(&self, line: &str, input: &[u8]) -> Result<Vec<u8>, String> { sdk::adb(&self.adb, &self.serial, &["shell", line]).bytes(input) }
    /// Runs a program as the app, in its data folder.
    fn run(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
        let line = std::iter::once(format!("run-as {}", q(&self.app))).chain(args.iter().map(|a| q(a))).collect::<Vec<_>>().join(" ");
        self.sh(&line, input).map_err(|e| if e.contains("not debuggable") { "This build of the app is not debuggable, so its files cannot be read.".into() } else if e.contains("unknown package") { "The app is not installed on this device.".into() } else { e })
    }
}

// ---- Views on screen ----

#[derive(Debug, Default, Clone)]
pub struct View { pub class: String, pub id: String, pub text: String, pub desc: String, pub rect: [i32; 4], pub flags: Vec<&'static str>, pub kids: Vec<View> }
pub struct Shot { pub root: View, pub size: [usize; 2], pub rgba: Vec<u8> }

pub fn views(xml: &str) -> Result<View, String> {
    // Some versions print a line before or after the document.
    let xml = xml.find('<').and_then(|i| Some(&xml[i..xml.rfind('>')? + 1])).ok_or("The device sent no layout.")?;
    let d = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    fn read(n: roxmltree::Node) -> View {
        let a = |k: &str| n.attribute(k).unwrap_or("").to_string();
        let r: Vec<i32> = a("bounds").split(['[', ']', ',']).filter_map(|x| x.parse().ok()).collect();
        let flags = ["clickable", "long-clickable", "scrollable", "checkable", "checked", "selected", "focused", "password"].into_iter().filter(|k| n.attribute(*k) == Some("true")).chain((n.attribute("enabled") == Some("false")).then_some("disabled")).collect();
        View { class: a("class"), id: a("resource-id"), text: a("text"), desc: a("content-desc"), rect: r.try_into().unwrap_or_default(), flags, kids: n.children().filter(|c| c.is_element()).map(read).collect() }
    }
    let mut v = read(d.root_element());
    if v.kids.is_empty() { return Err("There is nothing on the screen to inspect.".into()) }
    if v.kids.len() == 1 { v = v.kids.remove(0) } else { v.class = "Screen".into() }
    Ok(v)
}
/// The innermost view at a point, as steps from the root.
pub fn hit(v: &View, x: i32, y: i32) -> Option<Vec<usize>> {
    let inside = |r: &[i32; 4]| x >= r[0] && x < r[2] && y >= r[1] && y < r[3];
    // Later views are drawn on top.
    for (i, k) in v.kids.iter().enumerate().rev() { if let Some(mut p) = hit(k, x, y) { p.insert(0, i); return Some(p) } }
    inside(&v.rect).then(Vec::new)
}
pub fn view<'a>(v: &'a View, path: &[usize]) -> Option<&'a View> { path.iter().try_fold(v, |v, i| v.kids.get(*i)) }

/// The raw image of `screencap`: sizes, then four bytes for each dot.
pub fn picture(b: &[u8]) -> Option<([usize; 2], Vec<u8>)> {
    let n = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize);
    let (w, h) = (n(0)?, n(4)?);
    let len = w.checked_mul(h)?.checked_mul(4)?;
    if len == 0 || w > 16384 || h > 16384 || n(8)? != 1 { return None }
    // Newer versions have one more number in front.
    let from = b.len().checked_sub(len).filter(|f| matches!(f, 12 | 16))?;
    Some(([w, h], b[from..].to_vec()))
}
pub fn screen(at: &At) -> Result<Shot, String> {
    let f = format!("/data/local/tmp/ferrostudio-{}.xml", std::process::id());
    let shot = at.sh("screencap", &[])?;
    let xml = at.sh(&format!("uiautomator dump {f} >&2 && cat {f}; rm -f {f}"), &[])?;
    let xml = String::from_utf8_lossy(&xml);
    if xml.trim().is_empty() { return Err("The device could not read the layout. This happens while something on the screen keeps moving. Try again when it is still.".into()) }
    let (size, rgba) = picture(&shot).ok_or("The device sent a picture in an unknown format.")?;
    Ok(Shot { root: views(&xml)?, size, rgba })
}

// ---- Files ----

#[derive(Debug, Clone, PartialEq)]
pub struct Entry { pub name: String, pub dir: bool, pub size: u64, pub time: u64 }

/// Lists a folder of the app's data. The empty path is the top.
pub fn list(at: &At, dir: &str) -> Result<Vec<Entry>, String> {
    let d = if dir.is_empty() { "." } else { dir };
    let out = at.run(&["find", d, "-mindepth", "1", "-maxdepth", "1", "-exec", "stat", "-c", "%F|%s|%Y|%n", "{}", "+"], &[])?;
    Ok(entries(&String::from_utf8_lossy(&out)))
}
fn entries(s: &str) -> Vec<Entry> {
    let mut v: Vec<Entry> = s.lines().filter_map(|l| { let mut p = l.splitn(4, '|'); let (k, s, t, n) = (p.next()?, p.next()?, p.next()?, p.next()?); Some(Entry { name: n.rsplit('/').next()?.into(), dir: k == "directory", size: s.parse().ok()?, time: t.parse().unwrap_or(0) }) }).collect();
    v.sort_by(|a, b| (!a.dir, a.name.to_lowercase()).cmp(&(!b.dir, b.name.to_lowercase())));
    v
}
pub fn read(at: &At, path: &str) -> Result<Vec<u8>, String> { at.run(&["cat", path], &[]) }
/// Replaces or creates a file. The old one stays whole until all of the new one has arrived.
pub fn write(at: &At, path: &str, data: &[u8]) -> Result<(), String> {
    let t = format!("{path}.ferrostudio-new");
    let r = at.run(&["sh", "-c", "cat > \"$1\"", "sh", &t], data).and_then(|_| at.run(&["stat", "-c", "%s", &t], &[]));
    let whole = r.and_then(|n| if String::from_utf8_lossy(&n).trim() == data.len().to_string() { Ok(()) } else { Err("Not all of the file reached the device, so nothing was changed.".into()) });
    // Copying into the old file keeps its permissions.
    let r = whole.and_then(|_| at.run(&["sh", "-c", "cat \"$1\" > \"$2\"", "sh", &t, path], &[]).map(|_| ()));
    let _ = at.run(&["rm", "-f", &t], &[]);
    r
}
pub fn delete(at: &At, path: &str) -> Result<(), String> {
    if path.is_empty() || path.split('/').any(|p| matches!(p, "" | "." | "..")) { return Err("This cannot be deleted.".into()) }
    at.run(&["rm", "-r", path], &[]).map(|_| ())
}

// ---- Databases ----

/// A copy of a database on this computer. The copy is removed with it.
#[derive(Debug)]
pub struct Db { pub at: At, pub path: String, pub tables: Vec<String>, pub live: bool, sqlite: PathBuf, dir: PathBuf }
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Rows { pub cols: Vec<String>, pub rows: Vec<Vec<Option<String>>>, pub ids: Vec<i64> }

const NULL: &str = "\u{1}null";
pub fn sqlite(t: &sdk::Tools) -> Option<PathBuf> {
    let n = if cfg!(windows) { "sqlite3.exe" } else { "sqlite3" };
    t.sdk.as_ref().map(|s| s.join("platform-tools").join(n)).filter(|p| p.is_file()).or_else(|| std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(n)).find(|p| p.is_file()))
}
fn local(sqlite: &Path, file: &Path, sql: &str, write: bool) -> Result<Rows, String> {
    let mut a = vec!["-batch", "-bail", "-header", "-ascii", "-nullvalue", NULL];
    if !write { a.push("-readonly") }
    let f = file.display().to_string();
    a.push(&f);
    // Sent as input, so that a long statement does not hit the limits of a command line.
    let out = Cmd::new(sqlite, &a).bytes(format!("{sql}\n;").as_bytes())?;
    Ok(table(&String::from_utf8_lossy(&out)))
}
fn table(s: &str) -> Rows {
    let mut l = s.split('\u{1e}').filter(|r| !r.is_empty()).map(|r| r.split('\u{1f}').map(|c| (c != NULL).then(|| c.to_string())).collect::<Vec<_>>());
    Rows { cols: l.next().unwrap_or_default().into_iter().flatten().collect(), rows: l.collect(), ids: vec![] }
}
pub fn name(n: &str) -> String { format!("\"{}\"", n.replace('"', "\"\"")) }
pub fn text(v: &str) -> String { format!("'{}'", v.replace('\'', "''")) }
/// Whether a statement only reads. Anything unclear counts as a change.
pub fn reads(sql: &str) -> bool {
    let first = |s: &str| s.trim_start().split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("").to_lowercase();
    let one = !sql.trim().trim_end_matches(';').contains(';');
    match first(sql).as_str() { "select" | "explain" => one, "pragma" => one && !sql.contains('='), "with" => one && !["insert", "update", "delete", "replace"].iter().any(|w| sql.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|x| x == *w)), _ => false }
}
/// Dot commands are for the sqlite3 program itself and can reach outside the database.
fn plain(sql: &str) -> Result<(), String> { if sql.lines().any(|l| l.trim_start().starts_with('.')) { Err("Commands that start with a dot are not supported here.".into()) } else if sql.trim().is_empty() { Err("There is no statement to run.".into()) } else { Ok(()) } }

pub fn databases(at: &At) -> Result<Vec<String>, String> {
    let all = match list(at, "databases") { Ok(v) => v, Err(e) if e.contains("No such file") => vec![], Err(e) => return Err(e) };
    Ok(all.into_iter().filter(|e| !e.dir && !["-wal", "-shm", "-journal", ".lck"].iter().any(|x| e.name.ends_with(x))).map(|e| format!("databases/{}", e.name)).collect())
}
fn fetch(at: &At, path: &str, dir: &Path) -> Result<(), String> {
    let put = |n: &str, b: &[u8]| std::fs::write(dir.join(n), b).map_err(|e| e.to_string());
    let main = read(at, path)?;
    if !main.is_empty() && !main.starts_with(b"SQLite format 3\0") { return Err("This is not a SQLite database, or it is encrypted.".into()) }
    // Recent changes may still be in the log beside it.
    let _ = std::fs::remove_file(dir.join("db-wal"));
    let _ = std::fs::remove_file(dir.join("db-shm"));
    put("db", &main)?;
    if let Ok(w) = read(at, &format!("{path}-wal")) && !w.is_empty() { put("db-wal", &w)? }
    Ok(())
}
impl Db {
    pub fn open(at: &At, path: &str, sqlite: PathBuf) -> Result<Db, String> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("ferrostudio-db-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut d = Db { at: at.clone(), path: path.into(), tables: vec![], live: at.run(&["sh", "-c", "command -v sqlite3"], &[]).is_ok(), sqlite, dir };
        d.refresh()?;
        Ok(d)
    }
    fn file(&self) -> PathBuf { self.dir.join("db") }
    pub fn refresh(&mut self) -> Result<(), String> {
        fetch(&self.at, &self.path, &self.dir)?;
        // Reading a log needs its index, which only a writer may build, so the copy is folded together first.
        let _ = local(&self.sqlite, &self.file(), "PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE", true);
        self.tables = local(&self.sqlite, &self.file(), "SELECT name FROM sqlite_master WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name", false)?.rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect();
        Ok(())
    }
    /// A page of a table. Rows that can be told apart have ids.
    pub fn page(&self, t: &str, from: usize, n: usize) -> Result<Rows, String> {
        let sql = |c: &str| format!("SELECT {c} FROM {} LIMIT {n} OFFSET {from}", name(t));
        let Ok(mut r) = local(&self.sqlite, &self.file(), &sql("rowid AS ferro_id, *"), false) else { return local(&self.sqlite, &self.file(), &sql("*"), false) };
        if r.cols.is_empty() { r.cols = local(&self.sqlite, &self.file(), &format!("SELECT name FROM pragma_table_info({})", text(t)), false)?.rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect(); return Ok(r) }
        r.cols.remove(0);
        // Views have a rowid column too, but it is empty.
        let ids: Option<Vec<i64>> = r.rows.iter_mut().map(|x| x.remove(0)?.parse().ok()).collect();
        r.ids = ids.unwrap_or_default();
        Ok(r)
    }
    pub fn query(&self, sql: &str) -> Result<Rows, String> { plain(sql)?; let mut r = local(&self.sqlite, &self.file(), sql, false)?; r.rows.truncate(1000); Ok(r) }
    /// Changes the database on the device, all or nothing.
    pub fn change(&mut self, sql: &str) -> Result<(), String> {
        plain(sql)?;
        let all = format!("BEGIN IMMEDIATE;\n{}\n;COMMIT;\n", sql.trim().trim_end_matches(';'));
        if self.live {
            self.at.run(&["sqlite3", "-batch", "-bail", "-cmd", ".timeout 3000", &self.path], all.as_bytes())?;
        } else {
            // Without sqlite3 on the device the app must not have the file open while it is replaced.
            self.at.sh(&format!("am force-stop {}", q(&self.at.app)), &[])?;
            fetch(&self.at, &self.path, &self.dir)?;
            let mode = local(&self.sqlite, &self.file(), "PRAGMA journal_mode", true)?.rows.first().and_then(|r| r[0].clone()).unwrap_or_default();
            local(&self.sqlite, &self.file(), &all, true)?;
            local(&self.sqlite, &self.file(), "PRAGMA wal_checkpoint(TRUNCATE)", true)?;
            if mode == "wal" && std::fs::metadata(self.dir.join("db-wal")).is_ok_and(|m| m.len() > 0) { return Err("The change could not be folded into one file, so nothing was written.".into()) }
            write(&self.at, &self.path, &std::fs::read(self.file()).map_err(|e| e.to_string())?)?;
            for x in ["-wal", "-shm", "-journal"] { self.at.run(&["rm", "-f", &format!("{}{x}", self.path)], &[])?; }
        }
        self.refresh()
    }
}
impl Drop for Db { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); } }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn layouts() {
        let v = views("UI dumped to: x\n<?xml version='1.0'?><hierarchy rotation=\"0\"><node class=\"A\" bounds=\"[0,0][100,200]\" enabled=\"true\"><node class=\"B\" bounds=\"[0,0][50,50]\" text=\"&lt;hi&gt;\"/><node class=\"C\" resource-id=\"p:id/c\" clickable=\"true\" enabled=\"false\" bounds=\"[10,-5][60,60]\"/></node></hierarchy>\n").unwrap();
        assert_eq!((v.class.as_str(), v.kids[0].text.as_str(), v.kids[1].rect, v.kids[1].flags.as_slice()), ("A", "<hi>", [10, -5, 60, 60], ["clickable", "disabled"].as_slice()));
        assert_eq!((hit(&v, 20, 20), hit(&v, 5, 5), hit(&v, 90, 90), hit(&v, 200, 0)), (Some(vec![1]), Some(vec![0]), Some(vec![]), None));
        assert!(views("ERROR: could not get idle state.").is_err());
    }
    #[test] fn pictures() {
        let mut b = vec![2, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        b.extend([9; 8]);
        assert_eq!(picture(&b), Some(([2, 1], vec![9; 8])));
        assert_eq!(picture(&b[..18]), None);
    }
    #[test] fn listings() {
        let v = entries("regular file|12|5|./b c|d\ndirectory|4096|6|./z\nregular empty file|0|7|./A\n");
        assert_eq!(v.iter().map(|e| (e.name.as_str(), e.dir, e.size)).collect::<Vec<_>>(), [("z", true, 4096), ("A", false, 0), ("b c|d", false, 12)]);
        assert_eq!(q("it's $HOME"), "'it'\\''s $HOME'");
    }
    #[test] fn only_plain_queries_count_as_reading() {
        for s in ["select 1", " SELECT * FROM a;", "with x as (select 1) select * from x", "pragma table_info(a)"] { assert!(reads(s), "{s}") }
        for s in ["delete from a", "select 1; drop table a", "pragma user_version = 3", "with x as (select 1) delete from a", "", "vacuum"] { assert!(!reads(s), "{s}") }
        assert!(plain("select 1;\n .shell rm x").is_err());
    }
    /// Files and databases of a real app. Run with FS_SERIAL and FS_APP set.
    #[test] #[ignore] fn reads_and_changes_app_data() {
        let env = |k| std::env::var(k).unwrap();
        let t = sdk::Tools::detect(None, None);
        let at = At { adb: t.adb().unwrap(), serial: env("FS_SERIAL"), app: env("FS_APP") };
        let odd = "files/it's $HOME \"x\".txt";
        at.run(&["mkdir", "-p", "files"], &[]).unwrap();
        let data: Vec<u8> = (0..200_000u32).map(|i| (i * 7) as u8).collect();
        write(&at, odd, &data).unwrap();
        assert_eq!(read(&at, odd).unwrap(), data);
        assert!(list(&at, "files").unwrap().iter().any(|e| e.name == "it's $HOME \"x\".txt" && e.size == 200_000));
        write(&at, odd, b"short").unwrap();
        assert_eq!(read(&at, odd).unwrap(), b"short");
        assert_eq!(list(&at, "files").unwrap().iter().filter(|e| e.name.contains("ferrostudio-new")).count(), 0);
        delete(&at, odd).unwrap();
        assert!(read(&at, odd).is_err() && delete(&at, "").is_err() && delete(&at, "../other").is_err() && list(&at, "nothing here").is_err());
        let _ = at.run(&["mkdir", "-p", "databases"], &[]);
        for x in ["", "-wal", "-shm"] { let _ = at.run(&["rm", "-f", &format!("databases/t.db{x}")], &[]); }
        assert!(at.run(&["sqlite3", "databases/t.db"], b"PRAGMA journal_mode=WAL; CREATE TABLE \"my notes\"(id INTEGER PRIMARY KEY, body TEXT, n REAL); INSERT INTO \"my notes\"(body,n) VALUES('it''s',1.5),(NULL,2); CREATE TABLE empty(a,b); CREATE VIEW v AS SELECT body FROM \"my notes\"; CREATE TABLE k(a TEXT PRIMARY KEY) WITHOUT ROWID; INSERT INTO k VALUES('x');").is_ok());
        assert!(databases(&at).unwrap().contains(&"databases/t.db".to_string()));
        for live in [true, false] {
            let mut d = Db::open(&at, "databases/t.db", sqlite(&t).unwrap()).unwrap();
            assert!(d.live);
            d.live = live;
            assert_eq!(d.tables, ["empty", "k", "my notes", "v"]);
            let r = d.page("my notes", 0, 10).unwrap();
            assert_eq!((r.cols.len(), r.rows[1][1].is_none(), r.ids.clone()), (3, live, vec![1, 2]));
            assert_eq!(d.page("empty", 0, 10).unwrap().cols, ["a", "b"]);
            assert_eq!((d.page("k", 0, 10).unwrap().ids.len(), d.page("v", 0, 10).unwrap().ids.len()), (0, 0));
            let v = format!("say \"{live}\"; it's\nnew");
            d.change(&format!("UPDATE {} SET {} = {} WHERE rowid = 2", name("my notes"), name("body"), text(&v))).unwrap();
            assert_eq!(d.page("my notes", 1, 10).unwrap().rows[0][1].as_deref(), Some(v.as_str()));
            // A failing change leaves nothing behind, not even its first half.
            assert!(d.change("DELETE FROM k; INSERT INTO nowhere VALUES(1)").is_err());
            d.refresh().unwrap();
            assert_eq!(d.query("SELECT count(*) AS c FROM k").unwrap(), Rows { cols: vec!["c".into()], rows: vec![vec![Some("1".into())]], ids: vec![] });
            assert!(d.query("DELETE FROM k").is_err());
            let dir = d.dir.clone();
            drop(d);
            assert!(!dir.exists());
        }
        for x in ["", "-wal", "-shm"] { let _ = at.run(&["rm", "-f", &format!("databases/t.db{x}")], &[]); }
        let s = screen(&at);
        println!("{:?}", s.as_ref().map(|s| (s.size, s.root.class.clone(), s.root.kids.len())).map_err(|e| e.clone()));
        s.unwrap();
    }
}
