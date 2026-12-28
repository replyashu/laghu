//! String translations: reads them from all `values` folders and changes one entry at a time.
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct Row { pub key: String, pub fixed: bool, /** One per language: the text as written, and its file. */ pub cells: Vec<Option<(String, PathBuf)>> }
#[derive(Debug, Clone, Default)]
pub struct Table { pub dir: PathBuf, /** Folder endings such as "de" or "pt-rBR". The first is the default, "". */ pub langs: Vec<String>, pub rows: Vec<Row> }

/// Whether a folder ending is only a language, and not a screen size or a version.
pub fn language(s: &str) -> bool {
    let abc = |s: &str, n: std::ops::RangeInclusive<usize>| n.contains(&s.len()) && s.chars().all(|c| c.is_ascii_lowercase());
    match s.split_once('-') {
        _ if s.starts_with("b+") => s[2..].split('+').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric())),
        None => abc(s, 2..=3) && s != "car",
        Some((l, r)) => abc(l, 2..=3) && r.strip_prefix('r').is_some_and(|r| r.len() == 2 && r.chars().all(|c| c.is_ascii_uppercase())),
    }
}
pub fn table(dir: &Path) -> Table {
    let mut langs: Vec<(String, PathBuf)> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| {
        let n = e.file_name().to_string_lossy().to_string();
        let l = if n == "values" { "" } else { n.strip_prefix("values-").filter(|l| language(l))? };
        Some((l.to_string(), e.path()))
    }).collect();
    langs.sort();
    if langs.first().is_none_or(|l| !l.0.is_empty()) { langs.insert(0, (String::new(), dir.join("values"))) }
    let mut rows: Vec<Row> = vec![];
    for (i, (_, d)) in langs.iter().enumerate() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "xml")).collect();
        files.sort();
        for f in files {
            let Ok(t) = std::fs::read_to_string(&f) else { continue };
            for (key, text, fixed) in strings(&t) {
                let r = match rows.iter().position(|r| r.key == key) { Some(r) => r, None => { rows.push(Row { key, fixed: false, cells: vec![None; langs.len()] }); rows.len() - 1 } };
                rows[r].fixed |= fixed;
                rows[r].cells[i].get_or_insert((text, f.clone()));
            }
        }
    }
    Table { dir: dir.into(), langs: langs.into_iter().map(|l| l.0).collect(), rows }
}
/// Name, text as written, and whether it is marked as not to be translated.
fn strings(xml: &str) -> Vec<(String, String, bool)> {
    let Ok(d) = roxmltree::Document::parse(xml) else { return vec![] };
    if d.root_element().tag_name().name() != "resources" { return vec![] }
    d.root_element().children().filter(|n| n.tag_name().name() == "string").filter_map(|n| Some((n.attribute("name")?.to_string(), xml[inner(xml, n.range())?].to_string(), n.attribute("translatable") == Some("false")))).collect()
}
/// What is between the tags of an element.
fn inner(xml: &str, r: std::ops::Range<usize>) -> Option<std::ops::Range<usize>> {
    let s = &xml[r.clone()];
    if s.ends_with("/>") && !s.contains("</") { return Some(r.end..r.end) }
    // Attribute values may contain a ">".
    let mut quote = None;
    let open = s.char_indices().find(|(_, c)| match quote { Some(q) => { if *c == q { quote = None } false } None => { if matches!(c, '"' | '\'') { quote = Some(*c) } *c == '>' } })?.0;
    Some(r.start + open + 1..r.start + s.rfind("</")?)
}
/// Makes typed text safe for a string resource. Tags and escapes that are written properly stay.
pub fn escape(s: &str) -> String {
    let mut out = String::new();
    let mut c = s.char_indices().peekable();
    let quoted = s.len() > 1 && s.starts_with('"') && s.ends_with('"');
    while let Some((i, ch)) = c.next() {
        match ch {
            '\\' => { out.push(ch); if let Some((_, n)) = c.next() { out.push(n) } }
            '\'' if !quoted => out += "\\'",
            '\n' => out += "\\n",
            '&' => { let rest = &s[i + 1..]; let ok = rest.find(';').is_some_and(|e| e > 0 && e < 10 && rest[..e].chars().all(|c| c.is_ascii_alphanumeric() || c == '#')); out += if ok { "&" } else { "&amp;" } }
            _ => out.push(ch),
        }
    }
    if out.starts_with(['@', '?']) && !out.starts_with("@string/") && !out.starts_with("@android:string/") { out.insert(0, '\\') }
    if roxmltree::Document::parse(&format!("<a xmlns:xliff=\"x\" xmlns:tools=\"y\">{out}</a>")).is_err() { out = out.replace('<', "&lt;") }
    out
}
/// Sets one string in the text of a values file, or takes it out.
pub fn set(xml: &str, key: &str, value: Option<&str>) -> Result<String, String> {
    let empty = "<resources>\n</resources>\n";
    let xml = if xml.trim().is_empty() { empty } else { xml };
    let d = roxmltree::Document::parse(xml).map_err(|e| format!("The file is not valid XML: {e}"))?;
    let root = d.root_element();
    if root.tag_name().name() != "resources" { return Err("This is not a file of resources.".into()) }
    let old = root.children().find(|n| n.tag_name().name() == "string" && n.attribute("name") == Some(key)).map(|n| n.range());
    let mut s = xml.to_string();
    match (old, value) {
        (Some(r), Some(v)) => match inner(xml, r.clone()) {
            Some(i) if i.start < r.end => s.replace_range(i, &escape(v)),
            _ => { let head = xml[r.clone()].trim_end_matches("/>").trim_end().to_string(); s.replace_range(r, &format!("{head}>{}</string>", escape(v))) }
        },
        (Some(r), None) => {
            let from = xml[..r.start].rfind('\n').filter(|i| xml[*i..r.start].trim().is_empty()).unwrap_or(r.start);
            s.replace_range(from..r.end, "")
        }
        (None, Some(v)) => {
            let line = format!("    <string name=\"{key}\">{}</string>\n", escape(v));
            match xml.rfind("</resources") {
                Some(i) => { let i = xml[..i].rfind('\n').filter(|n| xml[*n..i].trim().is_empty()).map_or(i, |n| n + 1); let lead = if i > 0 && !xml[..i].ends_with('\n') { "\n" } else { "" }; s.insert_str(i, &format!("{lead}{line}")) }
                None => { let r = root.range(); let head = xml[r.clone()].trim_end_matches("/>").trim_end().to_string(); s.replace_range(r, &format!("{head}>\n{line}</resources>")) }
            }
        }
        (None, None) => {}
    }
    roxmltree::Document::parse(&s).map_err(|e| format!("That text is not valid here: {e}"))?;
    Ok(s)
}
/// Names of resources have to work as names in Java too.
pub fn name_error(n: &str, file: bool) -> Option<&'static str> {
    if n.is_empty() || !n.starts_with(|c: char| c.is_ascii_alphabetic()) { return Some("The name has to start with a letter.") }
    if file && !n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') { return Some("The name can have small letters, digits and underscores.") }
    if !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || (c == '.' && !file)) { return Some("The name can have letters, digits and underscores.") }
    if crate::design::reserved(n) { return Some("This name is a reserved word in Java.") }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    const X: &str = "<?xml version=\"1.0\"?>\n<resources xmlns:tools=\"t\">\n    <!-- the name -->\n    <string name=\"app\" translatable=\"false\">My <b>App</b></string>\n    <string name=\"e\"/>\n    <color name=\"app\">#fff</color>\n</resources>\n";
    #[test] fn languages() {
        for l in ["de", "fil", "pt-rBR", "b+sr+Latn"] { assert!(language(l), "{l}") }
        for l in ["night", "v21", "sw600dp", "land", "car", "de-night", "en-rus", ""] { assert!(!language(l), "{l}") }
    }
    #[test] fn one_string_changes() {
        assert_eq!(strings(X), [("app".into(), "My <b>App</b>".into(), true), ("e".into(), "".into(), false)]);
        assert_eq!(set(X, "app", Some("It's <i>A</i> & B")).unwrap(), X.replace("My <b>App</b>", "It\\'s <i>A</i> &amp; B"));
        assert_eq!(set(X, "e", Some("1 < 2")).unwrap(), X.replace("name=\"e\"/>", "name=\"e\">1 &lt; 2</string>"));
        assert_eq!(set(X, "new", Some("@home")).unwrap(), X.replace("</resources>", "    <string name=\"new\">\\@home</string>\n</resources>"));
        assert_eq!(set(X, "e", None).unwrap(), X.replace("    <string name=\"e\"/>\n", ""));
        assert_eq!(set("", "a", Some("b")).unwrap(), "<resources>\n    <string name=\"a\">b</string>\n</resources>\n");
        assert_eq!(set("<resources/>", "a", Some("b")).unwrap(), "<resources>\n    <string name=\"a\">b</string>\n</resources>");
        assert!(set("<resources>", "a", Some("b")).is_err());
        assert_eq!(escape("a\\'b &lt; %1$s \\n"), "a\\'b &lt; %1$s \\n");
    }
    #[test] fn a_table_of_languages() {
        let d = std::env::temp_dir().join(format!("laghu-res-{}", std::process::id()));
        for (f, t) in [("values", X), ("values-de", "<resources><string name=\"e\">E</string><string name=\"only\">x</string></resources>"), ("values-night", "<resources><string name=\"n\">x</string></resources>")] { std::fs::create_dir_all(d.join(f)).unwrap(); std::fs::write(d.join(f).join("strings.xml"), t).unwrap() }
        let t = table(&d);
        assert_eq!((t.langs, t.rows.iter().map(|r| (r.key.as_str(), r.fixed, r.cells.iter().map(|c| c.is_some()).collect::<Vec<_>>())).collect::<Vec<_>>()), (vec!["".to_string(), "de".into()], vec![("app", true, vec![true, false]), ("e", false, vec![true, true]), ("only", false, vec![false, true])]));
        std::fs::remove_dir_all(&d).unwrap();
        assert!(name_error("class", true).is_some() && name_error("aB", true).is_some() && name_error("a.B", false).is_none());
    }
}
