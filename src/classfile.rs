//! Reads public classes, methods and fields out of .class files, for completion and auto-import.
use std::collections::HashMap;
use std::fs::File;
use std::io::{Cursor, Read, Seek};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Member { pub name: String, pub detail: String, pub is_static: bool, pub is_method: bool }

#[derive(Debug)]
pub struct Class { pub fqcn: String, pub supers: Vec<String>, pub members: Vec<Member> }

#[derive(Default)]
pub struct Library {
    pub classes: HashMap<String, Class>,
    /// Simple name to importable names: classes and Kotlin top-level functions.
    pub imports: HashMap<String, Vec<String>>,
}

struct Rd<'a>(&'a [u8], usize);
impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.0.get(self.1..self.1.checked_add(n)?)?;
        self.1 += n;
        Some(s)
    }
    fn u1(&mut self) -> Option<u8> { Some(self.take(1)?[0]) }
    fn u2(&mut self) -> Option<usize> { let s = self.take(2)?; Some(u16::from_be_bytes([s[0], s[1]]) as usize) }
    fn u4(&mut self) -> Option<usize> { let s = self.take(4)?; Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]) as usize) }
}

/// "(ILjava/lang/String;)V" becomes "(int, String): void".
pub fn describe(desc: &str) -> String {
    fn ty(s: &str) -> (String, usize) {
        let dims = s.bytes().take_while(|b| *b == b'[').count();
        let r = &s[dims..];
        let (n, l) = match r.as_bytes().first() {
            Some(b'L') => {
                let e = r.find(';').unwrap_or(r.len() - 1);
                (r[1..e].rsplit(['/', '$']).next().unwrap_or("").to_string(), e + 1)
            }
            Some(c) => (match c { b'I' => "int", b'Z' => "boolean", b'J' => "long", b'F' => "float", b'D' => "double", b'B' => "byte", b'C' => "char", b'S' => "short", _ => "void" }.to_string(), 1),
            None => (String::new(), 0),
        };
        (n + &"[]".repeat(dims), dims + l)
    }
    let Some(close) = desc.find(')') else { return ty(desc).0 };
    let (mut p, mut args) = (1, vec![]);
    while p < close { let (n, l) = ty(&desc[p..close]); if l == 0 { break } args.push(n); p += l; }
    format!("({}): {}", args.join(", "), ty(&desc[close + 1..]).0)
}

pub fn parse(bytes: &[u8]) -> Option<Class> {
    let mut r = Rd(bytes, 0);
    if r.u4()? != 0xCAFE_BABE { return None }
    r.u4()?;
    let n = r.u2()?;
    let mut utf: Vec<Option<&str>> = vec![None; n];
    let mut cls = vec![0usize; n];
    let mut i = 1;
    while i < n {
        match r.u1()? {
            1 => { let l = r.u2()?; utf[i] = std::str::from_utf8(r.take(l)?).ok(); }
            7 => cls[i] = r.u2()?,
            8 | 16 | 19 | 20 => { r.u2()?; }
            15 => { r.take(3)?; }
            5 | 6 => { r.take(8)?; i += 1; }
            3 | 4 | 9 | 10 | 11 | 12 | 17 | 18 => { r.take(4)?; }
            _ => return None,
        }
        i += 1;
    }
    let name = |i: usize| -> Option<String> { utf.get(*cls.get(i)?).copied().flatten().map(|s| s.replace(['/', '$'], ".")) };
    let access = r.u2()?;
    if access & 1 == 0 || access & 0x1000 != 0 { return None }
    let fqcn = name(r.u2()?)?;
    let mut supers: Vec<String> = name(r.u2()?).into_iter().collect();
    for _ in 0..r.u2()? { supers.extend(name(r.u2()?)); }
    let mut members = vec![];
    for is_method in [false, true] {
        for _ in 0..r.u2()? {
            let acc = r.u2()?;
            let (nm, ds) = (r.u2()?, r.u2()?);
            for _ in 0..r.u2()? { r.u2()?; let l = r.u4()?; r.take(l)?; }
            let (Some(Some(nm)), Some(Some(ds))) = (utf.get(nm), utf.get(ds)) else { continue };
            // Public or protected, not synthetic, and a name that can be written in source.
            if acc & 5 == 0 || acc & 0x1000 != 0 || nm.contains(['<', '$', '-']) { continue }
            members.push(Member { name: nm.to_string(), detail: describe(ds), is_static: acc & 8 != 0, is_method });
        }
    }
    Some(Class { fqcn, supers, members })
}

impl Library {
    fn add(&mut self, c: Class) {
        let (pkg, simple) = c.fqcn.rsplit_once('.').unwrap_or(("", &c.fqcn));
        let mut import = |name: &str| {
            let v = self.imports.entry(name.to_string()).or_default();
            let full = format!("{pkg}.{name}");
            if !v.contains(&full) { v.push(full) }
        };
        if simple.ends_with("Kt") {
            for m in c.members.iter().filter(|m| m.is_static && m.is_method) { import(&m.name) }
        } else { import(simple) }
        self.classes.insert(c.fqcn.clone(), c);
    }

    fn add_jar<R: Read + Seek>(&mut self, r: R) {
        let Ok(mut z) = zip::ZipArchive::new(r) else { return };
        for i in 0..z.len() {
            let Ok(mut f) = z.by_index(i) else { continue };
            let n = f.name();
            if n == "classes.jar" {
                let mut b = vec![];
                if f.read_to_end(&mut b).is_ok() { drop(f); self.add_jar(Cursor::new(b)); }
                continue;
            }
            // Anonymous classes are named with digits.
            if !n.ends_with(".class") || n.starts_with("META-INF") || n.split('$').skip(1).any(|p| p.starts_with(|c: char| c.is_ascii_digit())) { continue }
            let mut b = Vec::with_capacity(f.size().min(1 << 22) as usize);
            if f.read_to_end(&mut b).is_ok() && let Some(c) = parse(&b) { self.add(c) }
        }
    }

    /// Loads android.jar and the newest cached version of each AndroidX, Material and Kotlin library.
    pub fn load(android_jar: Option<PathBuf>, gradle_home: &Path) -> Library {
        let mut lib = Library::default();
        for p in android_jar.into_iter().chain(cached_libraries(gradle_home)) {
            if let Ok(f) = File::open(p) { lib.add_jar(std::io::BufReader::new(f)) }
        }
        lib
    }

    /// Members of a class, including what it inherits.
    pub fn members(&self, fqcn: &str) -> Vec<&Member> {
        let (mut out, mut todo, mut seen) = (vec![], vec![fqcn], vec![]);
        while let Some(n) = todo.pop() {
            if seen.contains(&n) { continue }
            seen.push(n);
            if let Some(c) = self.classes.get(n) {
                out.extend(&c.members);
                todo.extend(c.supers.iter().map(String::as_str));
            }
        }
        out
    }
}

pub fn version_key(v: &str) -> Vec<u64> {
    let nums = |s: &str| -> Vec<u64> { s.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap_or(0)).collect() };
    let (base, pre) = v.split_once('-').unwrap_or((v, ""));
    let mut k = nums(base);
    k.resize(4, 0);
    // A plain version is newer than its own previews, but "-android" and "-jre" are not previews.
    k.push(!["alpha", "beta", "rc", "dev"].iter().any(|p| pre.to_lowercase().starts_with(p)) as u64);
    k.extend(nums(pre));
    k
}

fn cached_libraries(gradle_home: &Path) -> Vec<PathBuf> {
    let dirs = |p: &Path| -> Vec<PathBuf> { std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect() };
    let mut out = vec![];
    for group in dirs(&gradle_home.join("caches/modules-2/files-2.1")) {
        let g = group.file_name().unwrap_or_default().to_string_lossy().to_string();
        let wanted = (g.starts_with("androidx.") && !g.starts_with("androidx.databinding")) || g == "com.google.android.material"
            || g == "org.jetbrains.kotlinx" || g == "org.jetbrains.kotlin" || g.starts_with("com.squareup");
        if !wanted { continue }
        for art in dirs(&group) {
            let a = art.file_name().unwrap_or_default().to_string_lossy().to_string();
            if g == "org.jetbrains.kotlin" && a != "kotlin-stdlib" { continue }
            let mut versions = dirs(&art);
            versions.sort_by_key(|v| version_key(&v.file_name().unwrap_or_default().to_string_lossy()));
            // A version directory may hold only a .pom, so fall back to the next newest.
            if let Some(f) = versions.iter().rev().find_map(|v| dirs(v).iter().flat_map(|h| dirs(h)).find(|f| {
                let n = f.file_name().unwrap_or_default().to_string_lossy().to_string();
                (n.ends_with(".aar") || n.ends_with(".jar")) && !n.contains("-sources") && !n.contains("-javadoc")
            })) { out.push(f) }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn descriptors() {
        assert_eq!(describe("(ILjava/lang/String;[J)V"), "(int, String, long[]): void");
        assert_eq!(describe("Landroid/view/View$OnClickListener;"), "OnClickListener");
        assert_eq!(describe("()[[Z"), "(): boolean[][]");
    }
    #[test] fn versions_sort_numerically_and_prefer_stable() {
        assert!(version_key("1.10.0") > version_key("1.9.3"));
        assert!(version_key("1.2.0") > version_key("1.2.0-alpha04"));
    }
    #[test] fn garbage_is_rejected() { assert!(parse(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0]).is_none()); assert!(parse(b"").is_none()); }
}
