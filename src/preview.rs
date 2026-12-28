//! Compose previews. The debug build of the app runs one on a device, the way Android Studio's "Run preview" does,
//! and the picture is brought back. Nothing in the project changes.
use crate::inspect::{At, picture, q};
use crate::syntax::{self, Kind, Lang};
use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, Clone, PartialEq)]
pub struct Preview { pub label: String, /** Where its first annotation starts. */ pub from: usize, pub line: usize, pub method: String, pub provider: Option<String> }

/// The text with blanks for its comments and strings, so that their brackets and words do not count.
pub fn blank(text: &str, lang: Lang) -> Option<String> {
    let mut code = text.as_bytes().to_vec();
    for (r, k) in syntax::lex(text, lang) { if matches!(k, Kind::Comment | Kind::Str) { for b in &mut code[r] { if *b != b'\n' { *b = b' ' } } } }
    String::from_utf8(code).ok()
}
/// Finds the top-level previews of a Kotlin file.
pub fn find(text: &str) -> Vec<Preview> {
    static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@(?:[\w.]+\.)?Preview(\w*)").unwrap());
    static FUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bfun\s+(\w+)\s*\(").unwrap());
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\bname\s*=\s*"([^"$\\]*)""#).unwrap());
    static PROVIDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@PreviewParameter\s*\(\s*(?:provider\s*=\s*)?([\w.]+)::class").unwrap());
    if !text.contains("@Preview") { return vec![] }
    let Some(code) = blank(text, Lang::Kotlin) else { return vec![] };
    let head = |k: &str| code.lines().find_map(|l| l.trim().strip_prefix(k).map(|r| r.trim().trim_end_matches(';').to_string()));
    let pkg = head("package ").unwrap_or_default();
    let dot = |c: &str| if pkg.is_empty() { c.to_string() } else { format!("{pkg}.{c}") };
    let imports: Vec<String> = code.lines().filter_map(|l| Some(l.trim().strip_prefix("import ")?.split_whitespace().next()?.to_string())).collect();
    let mut out: Vec<Preview> = vec![];
    let mut from = 0;
    for m in MARK.captures_iter(&code) {
        let at = m.get(0).unwrap();
        if &m[1] == "Parameter" || at.start() < from || code[..at.start()].bytes().fold(0i32, |d, b| d + (b == b'{') as i32 - (b == b'}') as i32) != 0 { continue }
        let Some(f) = FUN.captures(&code[at.end()..]) else { break };
        let start = at.end() + f.get(0).unwrap().start();
        // A brace in between means that the mark belongs to something else, such as an annotation class.
        if code[at.end()..start].contains('{') || code[at.end()..start].contains("class ") { continue }
        let name = &f[1];
        let open = at.end() + f.get(0).unwrap().end();
        let mut depth = 1;
        let close = code[open..].char_indices().find(|(_, c)| { depth += (*c == '(') as i32 - (*c == ')') as i32; depth == 0 }).map_or(code.len(), |x| open + x.0);
        let provider = PROVIDER.captures(&code[open..close]).map(|p| { let p = &p[1]; let (first, rest) = p.split_once('.').map_or((p, String::new()), |(a, b)| (a, format!("${}", b.replace('.', "$")))); if first.starts_with(|c: char| c.is_lowercase()) { return p.to_string() } imports.iter().find(|i| i.rsplit('.').next() == Some(first)).cloned().unwrap_or_else(|| dot(first)) + &rest });
        let label = NAME.captures(&text[at.end()..start]).map(|n| format!("{name}: {}", &n[1])).unwrap_or(name.into());
        out.push(Preview { label, from: text[..at.start()].matches('\n').count() + 1, line: text[..start].matches('\n').count() + 1, method: name.into(), provider });
        from = open;
    }
    out
}
/// The JVM class that holds a file's top-level functions.
pub fn class(text: &str, stem: &str) -> String {
    static JVM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?m)^\s*@file:(?:\w+\.)*JvmName\(\s*(?:name\s*=\s*)?"(\w+)"\s*\)"#).unwrap());
    static PKG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*package\s+([\w.]+)").unwrap());
    let c = JVM.captures(text).map(|c| c[1].to_string()).unwrap_or_else(|| { let mut n: String = stem.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect(); if let Some(f) = n.get_mut(..1) { f.make_ascii_uppercase() } n + "Kt" });
    PKG.captures(text).map_or(c.clone(), |p| format!("{}.{c}", &p[1]))
}

/// Shows a preview on the device and returns its picture.
pub fn run(at: &At, method: &str, provider: Option<&str>) -> Result<([usize; 2], Vec<u8>), String> {
    let text = |l: &str| at.sh(l, &[]).map(|b| String::from_utf8_lossy(&b).trim().to_string());
    let since = text("date '+%m-%d %H:%M:%S.000'")?;
    let more = provider.map_or(String::new(), |p| format!(" --es parameterProviderClassName {}", q(p)));
    let out = text(&format!("am start -W -S -n {}/androidx.compose.ui.tooling.PreviewActivity --es composable {}{more} 2>&1", q(&at.app), q(method))).unwrap_or_else(|e| e);
    if out.contains("does not exist") { return Err("This build of the app cannot show previews. Add debugImplementation(\"androidx.compose.ui:ui-tooling\") to the module's dependencies and choose a debug variant.".into()) }
    if out.contains("Error") { return Err(out.lines().find(|l| l.contains("Error")).unwrap_or("The preview did not start.").into()) }
    // Images and fonts may still be loading when the first frame is up.
    std::thread::sleep(std::time::Duration::from_millis(900));
    let log = text(&format!("logcat -d -b crash -v raw -T {}", q(&since))).unwrap_or_default();
    if let Some(e) = crash(&log, &at.app) { return Err(e) }
    let top = text("dumpsys activity activities | grep -m1 -E 'topResumedActivity|mResumedActivity'").unwrap_or_default();
    if !top.is_empty() && !top.contains("PreviewActivity") { return Err("Something else is in front on the device, such as the lock screen. Unlock it and try again.".into()) }
    picture(&at.sh("screencap", &[])?).ok_or("The device sent a picture in an unknown format.".into())
}
/// The innermost cause of the last crash of `app`, with the first line of its own code.
fn crash(log: &str, app: &str) -> Option<String> {
    let l: Vec<&str> = log.lines().collect();
    let i = l.iter().rposition(|l| l.starts_with("Process: ") && l[9..].split(',').next() == Some(app))?;
    let l = &l[i + 1..];
    let c = l.iter().rposition(|l| l.starts_with("Caused by: ")).unwrap_or(0);
    let what = l.get(c)?.trim_start_matches("Caused by: ");
    let lib = ["android.", "androidx.", "java.", "kotlin.", "kotlinx.", "com.android.", "dalvik."];
    let place = l[c + 1..].iter().filter_map(|l| l.trim().strip_prefix("at ")).find(|l| !lib.iter().any(|p| l.starts_with(p))).and_then(|l| Some(l.rsplit_once('(')?.1.trim_end_matches(')')));
    Some(format!("The preview crashed: {what}{}", place.map_or(String::new(), |p| format!(" ({p})"))))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn finds_previews() {
        let t = "@file:JvmName(\"Shown\")\npackage a.b\nimport c.d.Names\n// @Preview fun No() {}\nval s = \"@Preview { fun Nor()\"\n@Preview(name = \"Dark { one\", showBackground = true)\n@Composable\nprivate fun First() = Card()\n\nannotation class X\n@Preview @Preview(name = \"b\") @Composable fun Second(@PreviewParameter(Names::class) n: String, k: Int = f(1)) { }\n@PreviewLightDark\n@Composable internal fun Third(@PreviewParameter(provider = Own.In::class, limit = 2) x: Int) {}\nclass K { @Preview @Composable fun Inside() {} }\n@Preview annotation class Multi\n@Composable fun Plain() {}\n";
        let v = find(t);
        assert_eq!(v.iter().map(|p| (p.label.as_str(), p.from, p.line, p.provider.as_deref())).collect::<Vec<_>>(), [("First: Dark { one", 6, 8, None), ("Second: b", 11, 11, Some("c.d.Names")), ("Third", 12, 13, Some("a.b.Own$In"))]);
        assert_eq!((class(t, "my-file"), class("package x", "my-file")), ("a.b.Shown".into(), "x.My_fileKt".into()));
    }
    #[test] fn crashes_name_their_cause() {
        let l = "FATAL EXCEPTION: main\nProcess: a.b, PID: 7\njava.lang.RuntimeException: x\n\tat android.os.H.a(H.java:1)\nCaused by: java.lang.IllegalStateException: no data\n\tat androidx.C.c(C.kt:2)\n\tat a.b.CardsKt.Broken(Cards.kt:25)\n";
        assert_eq!(crash(l, "a.b").unwrap(), "The preview crashed: java.lang.IllegalStateException: no data (Cards.kt:25)");
        assert_eq!(crash(l, "a"), None);
    }
}
