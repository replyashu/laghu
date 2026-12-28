//! Gradle modules, the symbol index and text search.
use crate::proc::Cmd;
use crate::syntax::Lang;
use regex::Regex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

macro_rules! re { ($n:ident, $s:expr) => { static $n: LazyLock<Regex> = LazyLock::new(|| Regex::new($s).unwrap()); } }
re!(INCLUDE, r#"(?m)^\s*include\b\s*\(?((?:\s*["'][^"']+["']\s*,?)+)"#);
re!(QUOTED, r#"["']([^"']+)["']"#);
re!(APP_PLUGIN, r#"com\.android\.application["')]|libs\.plugins\.[\w.]*application|androidApplication"#);
re!(NAMED, r#"(?m)^\s*(?:(?:create|register|getByName|maybeCreate)\s*\(\s*["'](\w+)["']\s*\)|(?:val\s+)?(\w+)(?:\s+by\s+\w+)?)\s*\{"#);
re!(DECL, r"(?m)^[ \t]*((?:(?:@[\w.]+(?:\([^)\n]*\))?|public|private|protected|internal|open|abstract|final|sealed|data|inline|static|suspend|override|enum|annotation|const|lateinit|operator|infix|value|inner|companion|external|tailrec|synchronized|native|default|actual|expect)\s+)*)(class|interface|object|fun|val|var|typealias|record|enum)\s+(?:<[^>\n]*>\s*)?(?:[\w<>?,. ]+\.)?(\w+)");
re!(JAVA_METHOD, r"(?m)^[ \t]+(?:(?:@\w+|public|private|protected|static|final|abstract|synchronized|native|default)\s+)+(?:<[^>\n]+>\s*)?[\w.<>\[\],? ]+?\s+(\w+)\s*\(");
re!(XML_ID, r#"@\+id/(\w+)"#);
re!(XML_VALUE, r#"<(string|color|dimen|style|bool|integer|array|string-array|plurals|attr|declare-styleable)\s[^>]*?name="([\w.]+)""#);
re!(KT_ERR, r"^([ew]): (?:file://)?(/?.+?\.(?:kts?|java)):(\d+):(\d+):? (.*)$");
re!(JAVA_ERR, r"^(.+?\.(?:java|xml|kt)):(\d+)(?::(\d+))?: (?:AAPT: )?(error|warning): (.*)$");
re!(AAPT_ERR, r"^ERROR: ?(.+?\.xml):(\d+)(?::(\d+))?: (.*)$");

#[derive(Clone, Debug, PartialEq)]
pub struct Module { pub name: String, pub dir: PathBuf, pub app: bool, pub variants: Vec<String> }

#[derive(Clone, Debug, PartialEq)]
pub struct Symbol { pub name: String, pub kind: &'static str, pub container: String, pub file: PathBuf, pub line: usize }

#[derive(Clone, Debug, PartialEq)]
pub struct Problem { pub error: bool, pub file: PathBuf, pub line: usize, pub col: usize, pub msg: String }

#[derive(Default)]
pub struct Index { pub files: Vec<PathBuf>, pub symbols: Vec<Symbol>, pub resources: HashMap<String, String> }

const SKIP: [&str; 7] = ["build", "node_modules", "target", "captures", ".gradle", ".git", ".idea"];
pub fn skipped(p: &Path) -> bool {
    let n = p.file_name().unwrap_or_default().to_string_lossy();
    SKIP.contains(&n.as_ref()) || n == ".DS_Store" || n == ".kotlin"
}

pub fn walk(root: &Path) -> Vec<PathBuf> {
    let (mut out, mut todo) = (vec![], vec![root.to_path_buf()]);
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let (p, Ok(t)) = (e.path(), e.file_type()) else { continue };
            // Symlinks are left alone so a loop cannot hang the scan.
            if skipped(&p) || t.is_symlink() { continue }
            if t.is_dir() { todo.push(p) } else { out.push(p) }
        }
    }
    out.sort();
    out
}

/// The text between the braces of `name { ... }`.
fn block<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let at = Regex::new(&format!(r"\b{name}\s*\{{")).unwrap().find(s)?.end();
    let mut depth = 1;
    for (i, c) in s[at..].char_indices() {
        match c { '{' => depth += 1, '}' => { depth -= 1; if depth == 0 { return Some(&s[at..at + i]) } } _ => {} }
    }
    None
}

/// Names of the direct children of a Gradle block.
fn children(b: &str) -> Vec<String> {
    let (mut depth, mut top) = (0i32, String::new());
    for c in b.chars() {
        if c == '}' { depth -= 1 }
        if depth == 0 { top.push(c) }
        if c == '{' { depth += 1 }
    }
    NAMED.captures_iter(&top.replace('}', "}\n")).filter_map(|c| c.get(1).or(c.get(2))).map(|m| m.as_str().to_string())
        .filter(|n| !["all", "configureEach", "forEach"].contains(&n.as_str())).collect()
}

fn cap(s: &str) -> String { let mut c = s.chars(); c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str()) }

pub fn variants(gradle: &str) -> Vec<String> {
    let mut types = vec!["debug".to_string(), "release".into()];
    for t in block(gradle, "buildTypes").map(children).unwrap_or_default() { if !types.contains(&t) { types.push(t) } }
    let flavors = block(gradle, "productFlavors").map(children).unwrap_or_default();
    if flavors.is_empty() { return types }
    flavors.iter().flat_map(|f| types.iter().map(move |t| format!("{f}{}", cap(t)))).collect()
}

fn read_gradle(dir: &Path, stem: &str) -> Option<String> {
    ["gradle.kts", "gradle"].iter().find_map(|e| std::fs::read_to_string(dir.join(format!("{stem}.{e}"))).ok())
}

pub fn modules(root: &Path) -> Vec<Module> {
    let strip = |s: String| s.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    let settings = strip(read_gradle(root, "settings").unwrap_or_default());
    let mut names: Vec<String> = INCLUDE.captures_iter(&settings)
        .flat_map(|c| QUOTED.captures_iter(c.get(1).unwrap().as_str()).map(|q| q[1].to_string()).collect::<Vec<_>>()).collect();
    if names.is_empty() { names.push(":".into()) }
    names.into_iter().map(|n| {
        let n = if n.starts_with(':') { n } else { format!(":{n}") };
        let dir = n.split(':').filter(|s| !s.is_empty()).fold(root.to_path_buf(), |d, s| d.join(s));
        let g = strip(read_gradle(&dir, "build").unwrap_or_default());
        // Convention plugins hide the plugin id, but only applications set an applicationId.
        Module { app: APP_PLUGIN.is_match(&g) || g.contains("applicationId"), variants: variants(&g), name: n, dir }
    }).collect()
}

pub fn gradle(root: &Path, args: &[&str]) -> Cmd {
    let w = root.join(if cfg!(windows) { "gradlew.bat" } else { "gradlew" });
    let mut a = vec!["--console=plain"];
    if !w.is_file() { a.extend(args); return Cmd::new("gradle", &a).cwd(root) }
    if cfg!(windows) { a.extend(args); return Cmd::new(w, &a).cwd(root) }
    // Through sh, because a downloaded project often loses gradlew's executable bit.
    let w = w.display().to_string();
    let mut b = vec![w.as_str()];
    b.extend(a);
    b.extend(args);
    Cmd::new("/bin/sh", &b).cwd(root)
}

/// Finds the APK and application id that Gradle recorded for a variant.
pub fn built_apk(m: &Module, variant: &str) -> Option<(PathBuf, String)> {
    let v = Regex::new(r#""variantName"\s*:\s*"([^"]+)""#).unwrap();
    let id = Regex::new(r#""applicationId"\s*:\s*"([^"]+)""#).unwrap();
    let out = Regex::new(r#""outputFile"\s*:\s*"([^"]+)""#).unwrap();
    let mut todo = vec![m.dir.join("build/outputs/apk")];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() { todo.push(p); continue }
            if p.file_name().is_none_or(|n| n != "output-metadata.json") { continue }
            let s = std::fs::read_to_string(&p).unwrap_or_default();
            if v.captures(&s).is_some_and(|c| &c[1] == variant) {
                return Some((d.join(&out.captures(&s)?[1]), id.captures(&s)?[1].to_string()));
            }
        }
    }
    None
}

pub fn problem(line: &str, root: &Path) -> Option<Problem> {
    let line = line.trim();
    let mk = |error, f: &str, l: &str, c: Option<&str>, msg: &str| Some(Problem {
        error, file: root.join(f), line: l.parse().ok()?, col: c.and_then(|c| c.parse().ok()).unwrap_or(1), msg: msg.trim().into(),
    });
    if let Some(c) = KT_ERR.captures(line) { return mk(&c[1] == "e", &c[2], &c[3], Some(&c[4]), &c[5]) }
    if let Some(c) = AAPT_ERR.captures(line) { return mk(true, &c[1], &c[2], c.get(3).map(|m| m.as_str()), &c[4]) }
    if let Some(c) = JAVA_ERR.captures(line) { return mk(&c[4] == "error", &c[1], &c[2], c.get(3).map(|m| m.as_str()), &c[5]) }
    None
}

pub fn symbols(path: &Path, src: &str) -> Vec<Symbol> {
    let mut out: Vec<Symbol> = vec![];
    let line_of = |at: usize| src[..at].matches('\n').count() + 1;
    match Lang::of(path) {
        Lang::Kotlin | Lang::Java => {
            for c in DECL.captures_iter(src) {
                let (m, k) = (c.get(3).unwrap(), c.get(2).unwrap());
                let kind = match k.as_str() { "class" if c[1].contains("enum") => "enum", "class" | "record" => "class", "interface" => "interface", "object" => "object", "fun" => "fun", "val" => "val", "var" => "var", "enum" => { if m.as_str() == "class" { continue } "enum" } _ => "type" };
                // Deeply indented values are locals.
                let line_start = src[..k.start()].rfind('\n').map_or(0, |i| i + 1);
                let indent = src[line_start..].bytes().take_while(|b| *b == b' ' || *b == b'\t').count();
                if matches!(kind, "val" | "var") && indent > 4 { continue }
                out.push(Symbol { name: m.as_str().into(), kind, container: String::new(), file: path.into(), line: line_of(m.start()) });
            }
            if Lang::of(path) == Lang::Java {
                for c in JAVA_METHOD.captures_iter(src) {
                    let m = c.get(1).unwrap();
                    out.push(Symbol { name: m.as_str().into(), kind: "fun", container: String::new(), file: path.into(), line: line_of(m.start()) });
                }
            }
            out.sort_by_key(|s| s.line);
            let mut cur = String::new();
            for s in &mut out {
                let col0 = src.lines().nth(s.line - 1).is_some_and(|l| !l.starts_with([' ', '\t']));
                if col0 { cur.clear() }
                s.container = cur.clone();
                if matches!(s.kind, "class" | "interface" | "object" | "enum") { cur = s.name.clone() }
            }
        }
        Lang::Xml => {
            for c in XML_ID.captures_iter(src) { let m = c.get(1).unwrap(); out.push(Symbol { name: m.as_str().into(), kind: "id", container: "R.id".into(), file: path.into(), line: line_of(m.start()) }) }
            let folder = path.parent().and_then(|p| p.file_name()).unwrap_or_default().to_string_lossy().to_string();
            let folder = folder.split('-').next().unwrap_or("");
            if folder == "values" {
                for c in XML_VALUE.captures_iter(src) {
                    let kind = match &c[1] { "string" => "string", "color" => "color", "dimen" => "dimen", "style" => "style", "bool" => "bool", "integer" => "integer", "plurals" => "plurals", "attr" => "attr", "declare-styleable" => "styleable", _ => "array" };
                    out.push(Symbol { name: c[2].replace('.', "_"), kind, container: format!("R.{kind}"), file: path.into(), line: line_of(c.get(2).unwrap().start()) });
                }
            }
        }
        _ => {}
    }
    if path.components().any(|c| c.as_os_str() == "res") {
        let folder = path.parent().and_then(|p| p.file_name()).unwrap_or_default().to_string_lossy().to_string();
        let kind = match folder.split('-').next().unwrap_or("") { "layout" => "layout", "drawable" => "drawable", "mipmap" => "mipmap", "menu" => "menu", "navigation" => "navigation", "raw" => "raw", "font" => "font", "xml" => "xml", "anim" => "anim", "color" => "color", _ => "" };
        if !kind.is_empty() {
            let name = path.file_name().unwrap_or_default().to_string_lossy().split('.').next().unwrap_or("").to_string();
            out.push(Symbol { name, kind, container: format!("R.{kind}"), file: path.into(), line: 1 });
        }
    }
    out
}

/// "@string/x" to its value, for the layout preview. Unqualified `values` folders win.
fn resource_values(path: &Path, src: &str, out: &mut HashMap<String, String>) {
    let dir = path.parent().and_then(|p| p.file_name()).unwrap_or_default().to_string_lossy().to_string();
    if !dir.starts_with("values") { return }
    let Ok(d) = roxmltree::Document::parse(src) else { return };
    for n in d.root_element().children().filter(|n| n.is_element()) {
        let kind = n.tag_name().name();
        if let (true, Some(name)) = (["string", "color", "dimen"].contains(&kind), n.attribute("name")) {
            let v: String = n.descendants().filter(|t| t.is_text()).filter_map(|t| t.text()).collect();
            let v = v.trim().trim_matches('"').replace("\\'", "'").replace("\\n", "\n").replace("\\\"", "\"");
            let key = format!("@{kind}/{name}");
            if dir == "values" { out.insert(key, v); } else { out.entry(key).or_insert(v); }
        }
    }
}

fn readable(p: &Path) -> Option<String> {
    if std::fs::metadata(p).ok()?.len() > 2_000_000 { return None }
    std::fs::read_to_string(p).ok()
}

pub fn index(root: &Path) -> Index {
    let mut ix = Index { files: walk(root), ..Default::default() };
    for f in &ix.files {
        let code = matches!(Lang::of(f), Lang::Kotlin | Lang::Java | Lang::Xml);
        let src = if code { readable(f).unwrap_or_default() } else { String::new() };
        ix.symbols.extend(symbols(f, &src));
        if Lang::of(f) == Lang::Xml { resource_values(f, &src, &mut ix.resources) }
    }
    ix
}

#[derive(Clone, Debug)]
pub struct Hit { pub file: PathBuf, pub line: usize, pub text: String }

pub fn search_regex(q: &str, case: bool, word: bool, regex: bool) -> Result<Regex, String> {
    let mut p = if regex { q.to_string() } else { regex::escape(q) };
    if word { p = format!(r"\b(?:{p})\b") }
    regex::RegexBuilder::new(&p).case_insensitive(!case).build().map_err(|e| e.to_string())
}

pub fn search(files: &[PathBuf], re: &Regex, limit: usize) -> Vec<Hit> {
    let mut out = vec![];
    for f in files {
        let Some(s) = readable(f) else { continue };
        for (i, l) in s.lines().enumerate() {
            if re.is_match(l) {
                out.push(Hit { file: f.clone(), line: i + 1, text: l.trim().chars().take(240).collect() });
                if out.len() >= limit { return out }
            }
        }
    }
    out
}

/// Subsequence match. Higher is better; None is no match.
pub fn fuzzy(q: &str, s: &str) -> Option<i32> {
    if q.is_empty() { return Some(0) }
    let (mut score, mut last) = (0, -2i32);
    let sc: Vec<char> = s.chars().collect();
    let mut i = 0;
    for qc in q.chars() {
        while i < sc.len() && !sc[i].eq_ignore_ascii_case(&qc) { i += 1 }
        if i == sc.len() { return None }
        let start = i == 0 || !sc[i - 1].is_alphanumeric() || (sc[i].is_uppercase() && sc[i - 1].is_lowercase());
        score += 1 + if i as i32 == last + 1 { 5 } else { 0 } + if start { 4 } else { 0 } + (sc[i] == qc) as i32;
        last = i as i32;
        i += 1;
    }
    if s.len() >= q.len() && s.is_char_boundary(q.len()) && s[..q.len()].eq_ignore_ascii_case(q) { score += 20 }
    Some(score * 8 - sc.len() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn finds_modules_and_variants() {
        let d = std::env::temp_dir().join(format!("laghu-mod-{}", std::process::id()));
        for m in ["app", "core/ui"] { std::fs::create_dir_all(d.join(m)).unwrap() }
        std::fs::write(d.join("settings.gradle.kts"), "include(\":app\")\n// include(\":old\")\ninclude(\":core:ui\")").unwrap();
        std::fs::write(d.join("app/build.gradle.kts"), "plugins { id(\"com.android.application\") }\nandroid { buildTypes { release { isMinifyEnabled = false }\n create(\"staging\") { } }\n productFlavors { create(\"free\") { dimension = \"x\" }\n create(\"paid\") { } } }").unwrap();
        std::fs::write(d.join("core/ui/build.gradle.kts"), "plugins { id(\"com.android.library\") }").unwrap();
        let m = modules(&d);
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(m.iter().map(|m| (m.name.as_str(), m.app)).collect::<Vec<_>>(), [(":app", true), (":core:ui", false)]);
        assert_eq!(m[0].variants, ["freeDebug", "freeRelease", "freeStaging", "paidDebug", "paidRelease", "paidStaging"]);
        assert_eq!(m[1].variants, ["debug", "release"]);
    }
    #[test] fn groovy_modules_and_build_types() {
        assert_eq!(variants("android { buildTypes { debug { }\n release { minifyEnabled false }\n qa { } } }"), ["debug", "release", "qa"]);
        assert_eq!(INCLUDE.captures("include ':app', ':lib'").map(|c| QUOTED.find_iter(&c[1]).count()), Some(2));
    }
    #[test] fn compiler_output() {
        let r = Path::new("/p");
        let p = problem("e: file:///p/app/src/A.kt:12:5 Unresolved reference 'x'.", r).unwrap();
        assert_eq!((p.error, p.file.to_str().unwrap(), p.line, p.col, p.msg.as_str()), (true, "/p/app/src/A.kt", 12, 5, "Unresolved reference 'x'."));
        assert!(!problem("w: file:///p/A.kt:1:2 'foo' is deprecated.", r).unwrap().error);
        assert_eq!(problem("/p/B.java:7: error: ';' expected", r).unwrap().line, 7);
        assert_eq!(problem("ERROR: /p/res/a.xml:5: AAPT: error: resource not found", r).unwrap().line, 5);
        assert_eq!(problem("ERROR:/p/res/a.xml:5: AAPT: error: resource not found", r).unwrap().file, Path::new("/p/res/a.xml"));
        assert!(problem("BUILD SUCCESSFUL in 1s", r).is_none());
    }
    #[test] fn symbol_index() {
        let s = symbols(Path::new("A.kt"), "package a\n\n@Composable\nfun <T> List<T>.go(x: Int) {\n        val local = 1\n}\n\ndata class User(val n: Int) {\n    val age = 1\n    private suspend fun load() {}\n}\nenum class E { A }\nfun top() {}\n");
        let v: Vec<_> = s.iter().map(|s| (s.name.as_str(), s.kind, s.container.as_str(), s.line)).collect();
        assert_eq!(v, [("go", "fun", "", 4), ("User", "class", "", 8), ("age", "val", "User", 9), ("load", "fun", "User", 10), ("E", "enum", "", 12), ("top", "fun", "", 13)]);
        let j = symbols(Path::new("A.java"), "public class A {\n    public static List<String> get(int i) { return null; }\n    void quiet() {}\n}\n");
        assert_eq!(j.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["A", "get"]);
    }
    #[test] fn fuzzy_prefers_word_starts() {
        assert!(fuzzy("ma", "MainActivity.kt") > fuzzy("ma", "Format.kt"));
        assert!(fuzzy("mact", "MainActivity.kt").is_some());
        assert!(fuzzy("zz", "MainActivity.kt").is_none());
    }
}
