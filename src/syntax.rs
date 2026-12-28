//! A small hand-written lexer, enough to colour Kotlin, Java, XML and config files.
use std::ops::Range;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang { Kotlin, Java, Xml, Config, Json, Plain }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { Text, Keyword, Type, Str, Num, Comment, Annotation, Tag, Attr, Func }

impl Lang {
    pub fn of(path: &Path) -> Lang {
        match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
            "kt" | "kts" | "gradle" | "groovy" => Lang::Kotlin,
            "java" | "aidl" => Lang::Java,
            "xml" | "html" | "svg" => Lang::Xml,
            "properties" | "toml" | "pro" | "yml" | "yaml" | "gitignore" | "sh" => Lang::Config,
            "json" => Lang::Json,
            _ => Lang::Plain,
        }
    }
    pub fn line_comment(self) -> Option<&'static str> {
        match self {
            Lang::Kotlin | Lang::Java => Some("//"),
            Lang::Config => Some("#"),
            _ => None,
        }
    }
    pub fn keywords(self) -> &'static [&'static str] {
        match self {
            Lang::Kotlin => &["abstract","annotation","as","break","by","catch","class","companion","const","constructor","continue","crossinline","data","do","else","enum","expect","actual","external","false","final","finally","for","fun","get","if","import","in","infix","init","inline","inner","interface","internal","is","lateinit","noinline","null","object","open","operator","out","override","package","private","protected","public","reified","return","sealed","set","super","suspend","tailrec","this","throw","true","try","typealias","val","value","var","vararg","when","where","while"],
            Lang::Java => &["abstract","assert","boolean","break","byte","case","catch","char","class","const","continue","default","do","double","else","enum","extends","false","final","finally","float","for","if","implements","import","instanceof","int","interface","long","native","new","null","package","permits","private","protected","public","record","return","sealed","short","static","strictfp","super","switch","synchronized","this","throw","throws","transient","true","try","var","void","volatile","while"],
            Lang::Json => &["true","false","null"],
            _ => &[],
        }
    }
}

/// Splits `src` into contiguous spans that cover the whole text.
pub fn lex(src: &str, lang: Lang) -> Vec<(Range<usize>, Kind)> {
    let mut out = Vec::new();
    match lang {
        Lang::Plain => out.push((0..src.len(), Kind::Text)),
        Lang::Xml => lex_xml(src, &mut out),
        Lang::Config => lex_config(src, &mut out),
        _ => lex_code(src, lang, &mut out),
    }
    out
}

fn push(out: &mut Vec<(Range<usize>, Kind)>, r: Range<usize>, k: Kind) {
    if r.is_empty() { return; }
    if let Some(last) = out.last_mut() {
        if last.1 == k && last.0.end == r.start { last.0.end = r.end; return; }
    }
    out.push((r, k));
}

fn find(src: &str, from: usize, pat: &str) -> usize {
    src[from..].find(pat).map_or(src.len(), |i| from + i + pat.len())
}

/// End of a quoted string starting at `i`, stepping over escapes and `${...}` templates.
fn string_end(src: &str, i: usize, quote: u8) -> usize {
    let b = src.as_bytes();
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            b'\n' => return j,
            b'$' if quote == b'"' && b.get(j + 1) == Some(&b'{') => {
                let mut depth = 0;
                while j < b.len() && b[j] != b'\n' {
                    if b[j] == b'{' { depth += 1 }
                    if b[j] == b'}' { depth -= 1; if depth == 0 { break } }
                    j += 1;
                }
            }
            c if c == quote => return j + 1,
            _ => j += 1,
        }
    }
    // An escape can step past the end or into a multi-byte character.
    let mut j = j.min(b.len());
    while !src.is_char_boundary(j) { j += 1 }
    j
}

fn lex_code(src: &str, lang: Lang, out: &mut Vec<(Range<usize>, Kind)>) {
    let b = src.as_bytes();
    let kws = lang.keywords();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let (end, kind) = if src[i..].starts_with("//") {
            (src[i..].find('\n').map_or(b.len(), |n| i + n), Kind::Comment)
        } else if src[i..].starts_with("/*") {
            (find(src, i + 2, "*/"), Kind::Comment)
        } else if src[i..].starts_with("\"\"\"") {
            (find(src, i + 3, "\"\"\""), Kind::Str)
        } else if c == b'"' || c == b'\'' {
            (string_end(src, i, c), Kind::Str)
        } else if c.is_ascii_digit() {
            let mut j = i;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || (b[j] == b'.' && b.get(j + 1).is_some_and(u8::is_ascii_digit))) { j += 1 }
            (j, Kind::Num)
        } else if c == b'@' && b.get(i + 1).is_some_and(|c| c.is_ascii_alphabetic()) {
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] == b'.' || b[j] == b':') { j += 1 }
            (j, Kind::Annotation)
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let mut j = i;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') { j += 1 }
            let w = &src[i..j];
            let k = if kws.contains(&w) { Kind::Keyword }
                else if c.is_ascii_uppercase() { Kind::Type }
                else if b.get(j) == Some(&b'(') { Kind::Func }
                else { Kind::Text };
            (j, k)
        } else {
            (i + src[i..].chars().next().map_or(1, char::len_utf8), Kind::Text)
        };
        push(out, i..end, kind);
        i = end;
    }
}

fn lex_xml(src: &str, out: &mut Vec<(Range<usize>, Kind)>) {
    let b = src.as_bytes();
    let mut i = 0;
    let mut in_tag = false;
    while i < b.len() {
        let c = b[i];
        let (end, kind) = if !in_tag {
            if src[i..].starts_with("<!--") { (find(src, i + 4, "-->"), Kind::Comment) }
            else if c == b'<' {
                in_tag = true;
                let mut j = i + 1;
                while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' && !(b[j] == b'/' && j > i + 1) { j += 1 }
                (j, Kind::Tag)
            } else { (src[i..].find('<').map_or(b.len(), |n| i + n), Kind::Text) }
        } else if c == b'"' || c == b'\'' {
            (src[i + 1..].find(c as char).map_or(b.len(), |n| i + n + 2), Kind::Str)
        } else if c == b'>' { in_tag = false; (i + 1, Kind::Tag) }
        else if c == b'/' || c == b'?' { (i + 1, Kind::Tag) }
        else if c.is_ascii_alphabetic() {
            let mut j = i;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'_' | b':' | b'-' | b'.')) { j += 1 }
            (j, Kind::Attr)
        } else { (i + src[i..].chars().next().map_or(1, char::len_utf8), Kind::Text) };
        push(out, i..end, kind);
        i = end;
    }
}

fn lex_config(src: &str, out: &mut Vec<(Range<usize>, Kind)>) {
    let mut at = 0;
    for line in src.split_inclusive('\n') {
        let t = line.trim_start();
        let end = at + line.len();
        if t.starts_with('#') || t.starts_with('!') { push(out, at..end, Kind::Comment) }
        else if t.starts_with('[') { push(out, at..end, Kind::Tag) }
        else if let Some(eq) = line.find('=') {
            push(out, at..at + eq, Kind::Attr);
            push(out, at + eq..at + eq + 1, Kind::Text);
            push(out, at + eq + 1..end, Kind::Str);
        } else { push(out, at..end, Kind::Text) }
        at = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn check(src: &str, lang: Lang) -> Vec<(String, Kind)> {
        let spans = lex(src, lang);
        let mut at = 0;
        for (r, _) in &spans { assert_eq!(r.start, at); at = r.end; }
        assert_eq!(at, src.len());
        spans.into_iter().map(|(r, k)| (src[r].to_string(), k)).collect()
    }
    #[test] fn kotlin() {
        let t = check("@Composable fun Hi(n: Int) { /* é */ Text(\"a ${f(\"x\")} b\") } // end", Lang::Kotlin);
        assert!(t.contains(&("fun".into(), Kind::Keyword)));
        assert!(t.contains(&("@Composable".into(), Kind::Annotation)));
        assert!(t.contains(&("\"a ${f(\"x\")} b\"".into(), Kind::Str)));
        assert_eq!(t.last().unwrap().1, Kind::Comment);
    }
    #[test] fn unfinished_input_is_covered() {
        for s in ["\"abc", "\"abc\\", "\"\\é", "/* x", "\"\"\"x", "\"${", "'", "<a b=\"", "<!--", "<a é"] {
            check(s, Lang::Kotlin); check(s, Lang::Xml); check(s, Lang::Config);
        }
    }
    #[test] fn xml() {
        let t = check("<a b=\"c\"/>text", Lang::Xml);
        assert_eq!(t[0], ("<a".into(), Kind::Tag));
        assert!(t.contains(&("\"c\"".into(), Kind::Str)));
        assert_eq!(t.last().unwrap(), &("text".into(), Kind::Text));
    }
}
