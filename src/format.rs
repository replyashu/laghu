//! Formatting for XML and JSON, which have no language server here. The result is compared with the original, so nothing but white space can change.
use crate::lsp::J;

enum Tok<'a> { Open { name: &'a str, attrs: Vec<&'a str>, one: bool, closed: bool }, Close(&'a str), Other(&'a str), Text(&'a str) }

fn tokens(s: &str) -> Result<Vec<(Tok<'_>, usize, usize)>, String> {
    let (mut out, mut i) = (vec![], 0);
    let bad = |at: usize| format!("The tag in line {} is not complete.", s[..at].matches('\n').count() + 1);
    while i < s.len() {
        let rest = &s[i..];
        let (t, n) = if !rest.starts_with('<') { let n = rest.find('<').unwrap_or(rest.len()); (Tok::Text(&rest[..n]), n) }
        else if let Some(end) = [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>"), ("<!", ">")].iter().find(|p| rest.starts_with(p.0)).map(|p| p.1) { let n = rest.find(end).ok_or_else(|| bad(i))? + end.len(); (Tok::Other(&rest[..n]), n) }
        else {
            let (mut q, mut n) = (None, None);
            for (j, c) in rest.bytes().enumerate() { match (q, c) { (Some(x), c) if x == c => q = None, (None, b'"' | b'\'') => q = Some(c), (None, b'>') => { n = Some(j); break } _ => {} } }
            let n = n.ok_or_else(|| bad(i))?;
            let inner = &rest[1..n];
            if let Some(c) = inner.strip_prefix('/') { (Tok::Close(c.trim()), n + 1) } else {
                let closed = inner.ends_with('/');
                let inner = inner.strip_suffix('/').unwrap_or(inner);
                let name = inner.split(char::is_whitespace).next().unwrap_or("");
                let (mut attrs, mut from, mut q) = (vec![], None, None);
                for (j, c) in inner.char_indices().skip(name.chars().count()) {
                    match (q, c) {
                        (Some(x), c) if x == c => { q = None; if let Some(f) = from.take() { attrs.push(&inner[f..j + c.len_utf8()]) } }
                        (Some(_), _) => {}
                        (None, '"' | '\'') => q = Some(c),
                        (None, c) if !c.is_whitespace() && from.is_none() => from = Some(j),
                        _ => {}
                    }
                }
                if from.is_some() { return Err(bad(i)) }
                (Tok::Open { name, attrs, one: !inner.contains('\n'), closed }, n + 1)
            }
        };
        out.push((t, i, i + n));
        i += n;
    }
    Ok(out)
}
/// `wrap` puts each attribute on a line of its own, as Android Studio does in layouts and manifests.
pub fn xml(s: &str, wrap: bool) -> Result<String, String> {
    let before = roxmltree::Document::parse(s).map_err(|e| format!("This is not valid XML: {e}"))?;
    let t = tokens(s)?;
    let mut out = String::new();
    let (mut depth, mut i) = (0usize, 0);
    let mut gap = 0;
    while i < t.len() {
        let line = |out: &mut String, d: usize, gap: usize| { if !out.is_empty() { out.push('\n') } if gap > 1 && !out.is_empty() { out.push('\n') } *out += &"    ".repeat(d) };
        match &t[i].0 {
            Tok::Text(x) => { gap = x.matches('\n').count(); i += 1; continue }
            Tok::Other(x) => { if gap == 0 && !out.is_empty() { out.push(' ') } else { line(&mut out, depth, gap) } out += x }
            Tok::Close(n) => { depth = depth.saturating_sub(1); line(&mut out, depth, 1); out += &format!("</{n}>") }
            Tok::Open { name, attrs, one, closed } => {
                line(&mut out, depth, gap);
                out += &format!("<{name}");
                let many = if wrap { attrs.len() > 1 || !one } else { !one && attrs.len() > 1 };
                for (n, a) in attrs.iter().enumerate() {
                    if many && !(n == 0 && a.starts_with("xmlns")) { out.push('\n'); out += &"    ".repeat(depth + 1) } else { out.push(' ') }
                    let (k, v) = a.split_once('=').ok_or("An attribute has no value.")?;
                    out += &format!("{}={}", k.trim(), v.trim());
                }
                if *closed { out += " />" } else {
                    out.push('>');
                    // The end of this element, and whether it holds text of its own.
                    let (mut d, mut j, mut text) = (1, i + 1, false);
                    while j < t.len() && d > 0 { match &t[j].0 { Tok::Open { closed: false, .. } => d += 1, Tok::Close(_) => d -= 1, Tok::Text(x) if d == 1 && !x.trim().is_empty() => text = true, Tok::Other(x) if d == 1 && x.starts_with("<![") => text = true, _ => {} } j += 1 }
                    if text || j == i + 2 || attrs.iter().any(|a| a.starts_with("xml:space")) { out += &s[t[i].2..t[j - 1].2]; i = j; gap = 0; continue }
                    depth += 1;
                }
            }
        }
        gap = 0;
        i += 1;
    }
    out.push('\n');
    let after = roxmltree::Document::parse(&out).map_err(|_| "This file cannot be formatted safely.")?;
    if !alike(before.root(), after.root()) { return Err("This file cannot be formatted safely.".into()) }
    Ok(out)
}
fn alike(a: roxmltree::Node, b: roxmltree::Node) -> bool {
    let kids = |n: roxmltree::Node| n.children().filter(|c| !c.is_text() || !c.text().unwrap_or("").trim().is_empty()).map(|c| c.id()).collect::<Vec<_>>();
    let (x, y) = (kids(a), kids(b));
    a.node_type() == b.node_type() && a.tag_name() == b.tag_name() && a.text().filter(|t| !t.trim().is_empty()) == b.text().filter(|t| !t.trim().is_empty())
        && a.attributes().map(|t| (t.namespace(), t.name(), t.value())).eq(b.attributes().map(|t| (t.namespace(), t.name(), t.value())))
        && x.len() == y.len() && x.iter().zip(&y).all(|(p, q)| alike(a.document().get_node(*p).unwrap(), b.document().get_node(*q).unwrap()))
}
pub fn json(s: &str) -> Result<String, String> {
    J::parse(s).ok_or("This is not valid JSON.")?;
    let (mut out, mut depth, mut text, mut esc) = (String::new(), 0usize, false, false);
    let nl = |out: &mut String, d: usize| { out.push('\n'); *out += &"  ".repeat(d) };
    let mut it = s.chars().filter({ let (mut t, mut e) = (false, false); move |c| { let keep = t || !c.is_whitespace(); if t { if e { e = false } else if *c == '\\' { e = true } else if *c == '"' { t = false } } else if *c == '"' { t = true } keep } }).peekable();
    while let Some(c) = it.next() {
        if text { out.push(c); if esc { esc = false } else if c == '\\' { esc = true } else if c == '"' { text = false } continue }
        match c {
            '"' => { text = true; out.push(c) }
            '{' | '[' => { out.push(c); if matches!(it.peek(), Some('}' | ']')) { out.push(it.next().unwrap()) } else { depth += 1; nl(&mut out, depth) } }
            '}' | ']' => { depth = depth.saturating_sub(1); nl(&mut out, depth); out.push(c) }
            ',' => { out.push(c); nl(&mut out, depth) }
            ':' => out += ": ",
            c => out.push(c),
        }
    }
    out.push('\n');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn layouts() {
        let s = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- top -->\n<L xmlns:android=\"http://schemas.android.com/apk/res/android\" android:a=\"1 > 0\"\n  android:b = '2'>\n\n\n<T android:t=\"é\"/> <!-- here -->\n      <U android:c=\"1\" android:d=\"2\"></U>\n<V>\n<W/></V></L>";
        let f = xml(s, true).unwrap();
        assert_eq!(f, "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- top -->\n<L xmlns:android=\"http://schemas.android.com/apk/res/android\"\n    android:a=\"1 > 0\"\n    android:b='2'>\n\n    <T android:t=\"é\" /> <!-- here -->\n    <U\n        android:c=\"1\"\n        android:d=\"2\"></U>\n    <V>\n        <W />\n    </V>\n</L>\n");
        assert_eq!(xml(&f, true).unwrap(), f, "formatting twice changes nothing");
    }
    #[test] fn text_is_left_alone() {
        let s = "<resources>\n<string name=\"a\" translatable=\"false\">  two  <b>x</b>\n y </string>\n<string name=\"b\"><![CDATA[ <i> ]]></string>\n\n  <!-- n\n  m -->\n<item>1</item></resources>\n";
        assert_eq!(xml(s, false).unwrap(), "<resources>\n    <string name=\"a\" translatable=\"false\">  two  <b>x</b>\n y </string>\n    <string name=\"b\"><![CDATA[ <i> ]]></string>\n\n    <!-- n\n  m -->\n    <item>1</item>\n</resources>\n");
        assert!(xml("<a><b></a>", true).is_err() && xml("", true).is_err() && xml("<a b='", true).is_err());
    }
    #[test] fn json_files() {
        assert_eq!(json("{\"a\":[1,-2.50 ,{}],\n\"b\\\"{\" : \"x , y\",\"c\":[ ]}").unwrap(), "{\n  \"a\": [\n    1,\n    -2.50,\n    {}\n  ],\n  \"b\\\"{\": \"x , y\",\n  \"c\": []\n}\n");
        assert!(json("{a}").is_err());
    }
}
