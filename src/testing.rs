//! Finds tests in source files and reads the results that Gradle leaves behind.
use crate::preview::blank;
use crate::syntax::Lang;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

#[derive(Debug, Clone, PartialEq)]
pub struct Case { pub class: String, pub name: String, pub secs: f32, pub state: State, pub detail: String }
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State { Passed, Failed, Skipped }
/// What to run: a module's tests, or only some classes or `class#method`s of it. On a device or on this computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Run { pub module: String, pub dir: PathBuf, pub variant: String, pub serial: Option<String>, pub only: Vec<String> }

impl Run {
    pub fn args(&self) -> Vec<String> {
        let mut v = self.variant.clone();
        if let Some(f) = v.get_mut(..1) { f.make_ascii_uppercase() }
        let at = if self.module == ":" { "" } else { &self.module };
        if self.serial.is_some() {
            let mut a = vec![format!("{at}:connected{v}AndroidTest")];
            if !self.only.is_empty() { a.push(format!("-Pandroid.testInstrumentationRunnerArguments.class={}", self.only.join(","))) }
            return a;
        }
        let mut a = vec![if v.is_empty() { format!("{at}:test") } else { format!("{at}:test{v}UnitTest") }];
        for o in &self.only { a.extend(["--tests".into(), o.replace('#', ".")]) }
        a
    }
    /// The results of this run. None if there are no new ones, such as after a failed build.
    pub fn results(&self, since: SystemTime, ok: bool) -> Option<Vec<Case>> {
        let mut v = self.variant.clone();
        if let Some(f) = v.get_mut(..1) { f.make_ascii_uppercase() }
        let dir = if self.serial.is_some() { self.dir.join("build/outputs/androidTest-results/connected") } else { self.dir.join("build/test-results").join(if v.is_empty() { "test".into() } else { format!("test{v}UnitTest") }) };
        let mut files = vec![];
        fn walk(d: &Path, out: &mut Vec<PathBuf>) { for e in std::fs::read_dir(d).into_iter().flatten().flatten() { let p = e.path(); if p.is_dir() { walk(&p, out) } else if e.file_name().to_string_lossy().starts_with("TEST-") && p.extension().is_some_and(|x| x == "xml") { out.push(p) } } }
        walk(&dir, &mut files);
        let new = |p: &PathBuf| p.metadata().and_then(|m| m.modified()).is_ok_and(|t| t >= since);
        // Gradle skips tests when nothing changed, and then the old results still count.
        if !ok || self.serial.is_some() { files.retain(new) }
        if files.is_empty() { return None }
        files.sort();
        Some(files.iter().filter_map(|f| std::fs::read_to_string(f).ok()).flat_map(|t| parse(&t)).collect())
    }
}
pub fn parse(xml: &str) -> Vec<Case> {
    let Ok(d) = roxmltree::Document::parse(xml) else { return vec![] };
    d.descendants().filter(|n| n.has_tag_name("testcase")).map(|n| {
        let bad = n.children().find(|c| c.has_tag_name("failure") || c.has_tag_name("error"));
        let skipped = n.children().any(|c| c.has_tag_name("skipped"));
        Case {
            class: n.attribute("classname").unwrap_or("").into(), name: n.attribute("name").unwrap_or("").into(), secs: n.attribute("time").and_then(|t| t.parse().ok()).unwrap_or(0.0),
            state: if bad.is_some() { State::Failed } else if skipped { State::Skipped } else { State::Passed },
            detail: bad.map_or(String::new(), |b| b.text().filter(|t| !t.trim().is_empty()).or(b.attribute("message")).unwrap_or("").trim().into()),
        }
    }).collect()
}
/// The line of `file` that a stack trace names first.
pub fn line(detail: &str, file: &str) -> Option<usize> {
    detail.lines().filter(|l| l.trim_start().starts_with("at ")).find_map(|l| l.rsplit_once(&format!("({file}:"))?.1.trim_end().trim_end_matches(')').parse().ok())
}

/// The class around a place in a source file, and the test method there if there is one.
pub fn at(text: &str, lang: Lang, pos: usize) -> Option<(String, Option<String>)> {
    static CLASS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:class|object)\s+(\w+)").unwrap());
    static TEST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@(?:[\w.]+\.)?(?:Test|ParameterizedTest|RepeatedTest)\b").unwrap());
    static FUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:fun|void)\s+(?:`([^`\n]+)`|(\w+))\s*\(").unwrap());
    static PKG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*package\s+([\w.]+)").unwrap());
    let code = blank(text, lang)?;
    if !TEST.is_match(&code) { return None }
    // From a declaration to the brace that closes it.
    let end = |from: usize| {
        let open = from + code[from..].find('{')?;
        let mut depth = 0;
        code[open..].bytes().position(|b| { depth += (b == b'{') as i32 - (b == b'}') as i32; depth == 0 }).map(|i| open + i + 1)
    };
    let mut classes: Vec<(usize, &str)> = CLASS.captures_iter(&code).filter_map(|c| { let m = c.get(0)?; (m.start() <= pos && pos <= end(m.start())?).then_some((m.start(), c.get(1)?.as_str())) }).collect();
    if classes.is_empty() { let c = CLASS.captures(&code)?; classes.push((0, c.get(1)?.as_str())) }
    let start = classes.last()?.0;
    let name = classes.iter().map(|c| c.1).collect::<Vec<_>>().join("$");
    let class = PKG.captures(&code).map_or(name.clone(), |p| format!("{}.{name}", &p[1]));
    let method = TEST.find_iter(&code).filter(|m| m.start() >= start).filter_map(|m| {
        let line = code[..m.start()].rfind('\n').map_or(0, |i| i + 1);
        let f = FUN.captures(&code[m.end()..])?;
        let sig = m.end() + f.get(0)?.end();
        // A test written as `fun a() = b` ends with its line.
        let eol = sig + code[sig..].find('\n').unwrap_or(code.len() - sig);
        let stop = if code[sig..eol].contains('{') || !code[sig..eol].contains('=') { end(sig)? } else { eol };
        (line <= pos && pos <= stop).then(|| f.get(1).or(f.get(2)).unwrap().as_str().to_string())
    }).last();
    Some((class, method))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn finds_the_test_at_the_cursor() {
        let k = "package a.b\n// class No { @Test fun no() {} }\nclass FooTest {\n    @Test fun one() { if (x) { } }\n    val s = 1\n    @Test\n    fun `two words`() = check(\"{\")\n    class Inner {\n        @org.junit.Test\n        fun deep() {\n        }\n    }\n}\n";
        let f = |m: &str| at(k, Lang::Kotlin, k.find(m).unwrap()).unwrap();
        assert_eq!(f("if (x)"), ("a.b.FooTest".into(), Some("one".into())));
        assert_eq!(f("val s"), ("a.b.FooTest".into(), None));
        assert_eq!(f("check"), ("a.b.FooTest".into(), Some("two words".into())));
        assert_eq!(f("deep"), ("a.b.FooTest$Inner".into(), Some("deep".into())));
        assert_eq!(f("package").0, "a.b.FooTest");
        assert_eq!(at("class A { @Test public void x() throws E { } }", Lang::Java, 30).unwrap(), ("A".into(), Some("x".into())));
        assert!(at("class A { fun x() {} }", Lang::Kotlin, 12).is_none());
    }
    #[test] fn reads_results() {
        let c = parse("<testsuite name=\"a.B\"><testcase name=\"ok\" classname=\"a.B\" time=\"0.5\"/><testcase name=\"no\" classname=\"a.B\" time=\"0\"><failure message=\"m\">java.lang.AssertionError: m\n\tat org.junit.Assert.fail(Assert.java:89)\n\tat a.B.no(B.kt:12)\n</failure></testcase><testcase name=\"s\" classname=\"a.B\"><skipped/></testcase></testsuite>");
        assert_eq!(c.iter().map(|c| c.state).collect::<Vec<_>>(), [State::Passed, State::Failed, State::Skipped]);
        assert_eq!((c[0].secs, line(&c[1].detail, "B.kt"), line(&c[1].detail, "C.kt")), (0.5, Some(12), None));
    }
    #[test] fn arguments() {
        let mut r = Run { module: ":app".into(), dir: "".into(), variant: "debug".into(), serial: None, only: vec!["a.B#c d".into()] };
        assert_eq!(r.args(), [":app:testDebugUnitTest", "--tests", "a.B.c d"]);
        r.serial = Some("x".into());
        assert_eq!(r.args(), [":app:connectedDebugAndroidTest", "-Pandroid.testInstrumentationRunnerArguments.class=a.B#c d"]);
    }
}
