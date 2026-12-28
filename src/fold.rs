//! Folding of blocks, comments, imports and XML elements. The text stays complete, and folded lines are drawn with no height.
use crate::syntax::{self, Kind, Lang};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

/// Lines count from 1. `on` holds the first lines of folded blocks, `blocks` the last hidden line for each first line.
#[derive(Default)]
pub struct Folds { pub on: BTreeSet<usize>, pub blocks: BTreeMap<usize, usize>, text: Option<String>, pub rev: u64 }

pub fn blocks(src: &str, lang: Lang) -> BTreeMap<usize, usize> {
    let mut out = BTreeMap::new();
    let starts: Vec<usize> = std::iter::once(0).chain(src.bytes().enumerate().filter(|b| b.1 == b'\n').map(|b| b.0 + 1)).collect();
    let line = |at: usize| starts.partition_point(|s| *s <= at);
    let first = |at: usize| src.as_bytes()[starts[line(at) - 1]..at].iter().all(u8::is_ascii_whitespace);
    // The closing line stays visible if it starts with the closer.
    let mut add = |from: usize, close: usize| { let (a, mut b) = (line(from), line(close)); if first(close) { b -= 1 } if b > a { let e = out.entry(a).or_insert(b); *e = (*e).max(b) } };
    match lang {
        Lang::Kotlin | Lang::Java | Lang::Json => {
            let mut open: Vec<(u8, usize)> = vec![];
            for (r, k) in syntax::lex(src, lang) {
                if k == Kind::Comment { add(r.start, r.end - 1); continue }
                if k == Kind::Str { continue }
                for (i, c) in src[r.clone()].bytes().enumerate().map(|(i, c)| (r.start + i, c)) {
                    match c {
                        b'{' | b'(' | b'[' => open.push((c, i)),
                        b'}' | b')' | b']' => {
                            let want = match c { b'}' => b'{', b')' => b'(', _ => b'[' };
                            if let Some(n) = open.iter().rposition(|o| o.0 == want) { let o = open[n].1; open.truncate(n); if first(i) { add(o, i) } }
                        }
                        _ => {}
                    }
                }
            }
            // Three or more imports in a row.
            let mut run: Option<(usize, usize, usize)> = None;
            let mut at = 0;
            for l in src.split_inclusive('\n').chain(["."]) {
                let t = l.trim();
                if t.starts_with("import ") { run = Some(run.map_or((at, at + l.trim_end().len().max(1) - 1, 1), |r| (r.0, at + l.trim_end().len().max(1) - 1, r.2 + 1))) }
                else if !t.is_empty() { if let Some((a, b, n)) = run.take() && n > 2 { add(a, b) } if t.contains('{') { break } }
                at += l.len();
            }
        }
        Lang::Xml => {
            let mut open: Vec<(&str, usize)> = vec![];
            let mut i = 0;
            while let Some(n) = src[i..].find('<') {
                let a = i + n;
                let rest = &src[a..];
                if rest.starts_with("<!--") || rest.starts_with("<![CDATA[") || rest.starts_with("<?") || rest.starts_with("<!") {
                    let end = if rest.starts_with("<!--") { "-->" } else if rest.starts_with("<![") { "]]>" } else { ">" };
                    let Some(e) = rest.find(end) else { break };
                    i = a + e + end.len();
                    add(a, i - 1);
                    continue;
                }
                // The end of the tag, past any quoted values.
                let (mut q, mut e) = (None, None);
                for (j, c) in rest.bytes().enumerate() { match (q, c) { (Some(x), c) if x == c => q = None, (None, b'"' | b'\'') => q = Some(c), (None, b'>') => { e = Some(j); break } _ => {} } }
                let Some(e) = e else { break };
                let name = rest[1..e].trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
                if rest.starts_with("</") { if let Some(n) = open.iter().rposition(|o| o.0 == name) { let o = open[n].1; open.truncate(n); add(o, a) } }
                else if rest[..e].ends_with('/') { add(a, a + e) }
                else { open.push((name, a)) }
                i = a + e + 1;
            }
        }
        _ => {}
    }
    out
}

impl Folds {
    /// Lines the folds up with the text after an edit.
    pub fn sync(&mut self, text: &str, lang: Lang) {
        if self.text.as_deref() == Some(text) { return }
        if let (Some(old), false) = (&self.text, self.on.is_empty()) { self.on = crate::debug::follow(&self.on, old, text) }
        self.blocks = blocks(text, lang);
        self.on.retain(|l| self.blocks.contains_key(l));
        self.text = Some(text.into());
        self.rev += 1;
    }
    /// The folded block that hides a line.
    pub fn hides(&self, line: usize) -> Option<(usize, usize)> { self.on.range(..line).filter_map(|l| Some((*l, *self.blocks.get(l)?))).find(|b| line <= b.1) }
    pub fn toggle(&mut self, line: usize) { if !self.on.remove(&line) && self.blocks.contains_key(&line) { self.on.insert(line); } self.rev += 1 }
    /// Opens whatever hides a line. Returns true if something did.
    pub fn reveal(&mut self, line: usize) -> bool { let mut any = false; while let Some((l, _)) = self.hides(line) { self.on.remove(&l); self.rev += 1; any = true } any }
    /// Folds the smallest open block around a line, or opens the one that starts there.
    pub fn at(&mut self, line: usize, fold: bool) {
        if fold { if let Some((l, _)) = self.blocks.iter().filter(|(a, b)| **a <= line && line <= **b + 1 && !self.on.contains(a)).max_by_key(|b| *b.0) { self.on.insert(*l); } } else { self.on.remove(&line); }
        self.rev += 1;
    }
    pub fn all(&mut self, fold: bool) { self.on = if fold { self.blocks.keys().copied().collect() } else { BTreeSet::new() }; self.rev += 1 }
    /// The hidden parts of the text, in order and without overlaps.
    pub fn hidden(&self, text: &str) -> Vec<Range<usize>> {
        if self.on.is_empty() { return vec![] }
        let starts: Vec<usize> = std::iter::once(0).chain(text.bytes().enumerate().filter(|b| b.1 == b'\n').map(|b| b.0 + 1)).chain([text.len()]).collect();
        let mut out: Vec<Range<usize>> = vec![];
        for l in &self.on {
            let Some(last) = self.blocks.get(l) else { continue };
            let (a, b) = (starts[(*l).min(starts.len() - 1)], starts[(*last).min(starts.len() - 1)]);
            match out.last_mut() { Some(o) if a <= o.end => o.end = o.end.max(b), _ => out.push(a..b) }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn v(s: &str, l: Lang) -> Vec<(usize, usize)> { blocks(s, l).into_iter().collect() }
    #[test] fn code() {
        let s = "package a\n\nimport a.b\nimport a.c\n\nimport a.d\n\n/* one\n two */\nfun f(\n    a: Int,\n) {\n    if (a) {\n        \"}\"\n    } else {\n        // }\n    }\n}\nval x = listOf(1,\n    2)\n";
        assert_eq!(v(s, Lang::Kotlin), [(3, 6), (8, 9), (10, 11), (12, 17), (13, 14), (15, 16)]);
        assert_eq!(v("{\n \"a\": [\n  1\n ]\n}", Lang::Json), [(1, 4), (2, 3)]);
        assert!(v("fun a() {\n\n(", Lang::Kotlin).is_empty() && v("}\n)\n", Lang::Java).is_empty() && v("a {\n}", Lang::Plain).is_empty());
    }
    #[test] fn xml() {
        let s = "<?xml version=\"1.0\"?>\n<!-- a\n b -->\n<L\n    a=\">\"\n    b=\"2\">\n\n    <T\n        c=\"1\" />\n    <U></U>\n</L>\n";
        assert_eq!(v(s, Lang::Xml), [(2, 3), (4, 10), (8, 9)]);
        assert!(v("<a>\n<b\n", Lang::Xml).is_empty());
    }
    #[test] fn folds_follow_edits() {
        let a = "x\nfun a() {\n    1\n}\n";
        let mut f = Folds::default();
        f.sync(a, Lang::Kotlin);
        f.toggle(2);
        assert_eq!((f.hidden(a), f.hides(3), f.hides(2), f.hides(4)), (vec![12..18], Some((2, 3)), None, None));
        let b = format!("\n\n{a}");
        f.sync(&b, Lang::Kotlin);
        assert_eq!((f.on.clone(), &b[f.hidden(&b)[0].clone()]), ([4].into(), "    1\n"));
        assert!(f.reveal(5) && !f.reveal(5) && f.on.is_empty());
        f.all(true);
        f.sync("x", Lang::Kotlin);
        assert!(f.on.is_empty());
    }
    #[test] fn blocks_in_blocks() {
        let s = "a {\n  b {\n    c\n  }\n}\n";
        let mut f = Folds::default();
        f.sync(s, Lang::Kotlin);
        f.at(3, true);
        assert_eq!(f.on, [2].into());
        f.at(3, true);
        assert_eq!((f.on.clone(), f.hidden(s)), ([1, 2].into(), vec![4..20]));
        f.at(1, false);
        assert_eq!(f.on, [2].into());
    }
    /// Text is cut off anywhere while someone types.
    #[test] fn unfinished_text_is_no_problem() {
        let k = "import é.a\nimport b.ü\nimport c.é\n/* é\n é */\nfun f(\n é: Int) {\n \"é${x}\"\n 'é'\n}\n/* ü\n é";
        let x = "<?xml?>\n<!-- é\n é -->\n<é a='ü>'\n b=\"é\">\n<b/>é\n<![CDATA[é\n]]></é>\n<!-- é";
        for s in [k, x] { for (i, _) in s.char_indices().chain([(s.len(), ' ')]) { for t in [&s[..i], &s[i..]] {
            for l in [Lang::Kotlin, Lang::Java, Lang::Json, Lang::Xml, Lang::Plain] { let mut f = Folds::default(); f.sync(t, l); f.all(true); for r in f.hidden(t) { assert!(t.is_char_boundary(r.start) && t.is_char_boundary(r.end)) } }
            let _ = (crate::format::xml(t, true), crate::format::json(t));
        } } }
    }
    /// Run with --release --ignored --nocapture.
    #[test] #[ignore] fn speed_on_a_big_file() {
        let s = "fun f(a: Int) {\n    if (a > 1) {\n        println(\"$a é\")\n    }\n}\n".repeat(4000);
        let t = std::time::Instant::now();
        let mut f = Folds::default();
        f.sync(&s, Lang::Kotlin);
        println!("sync {:?} for {} lines", t.elapsed(), s.lines().count());
        f.all(true);
        let t = std::time::Instant::now();
        f.hidden(&s);
        println!("hidden {:?}", t.elapsed());
        let (mut x, mut v) = (s.clone(), vec![(5, 5), (900, 900)]);
        let t = std::time::Instant::now();
        crate::carets::apply(&mut x, &mut v, &crate::carets::Op::Insert("a".into()), Lang::Kotlin);
        println!("typing {:?}", t.elapsed());
    }
}
