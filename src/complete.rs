//! Code completion and import handling. Works from declarations, not a full type checker.
use crate::classfile::Library;
use crate::project::{Index, fuzzy};
use crate::syntax::Lang;
use regex::Regex;
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq)]
pub struct Item { pub label: String, pub detail: String, pub insert: String, pub import: Option<String>,
    /// For an entry from a language server: the text to match it by, and the entry as sent.
    pub remote: Option<Box<(String, crate::lsp::J)>> }

const VIEWS: &[&str] = &["TextView","Button","EditText","ImageView","ImageButton","CheckBox","RadioButton","RadioGroup","Switch","ProgressBar","SeekBar","Spinner","View","Space","LinearLayout","FrameLayout","RelativeLayout","ScrollView","HorizontalScrollView","WebView","androidx.constraintlayout.widget.ConstraintLayout","androidx.recyclerview.widget.RecyclerView","androidx.cardview.widget.CardView","androidx.core.widget.NestedScrollView","androidx.fragment.app.FragmentContainerView","androidx.appcompat.widget.Toolbar","androidx.viewpager2.widget.ViewPager2","com.google.android.material.button.MaterialButton","com.google.android.material.textfield.TextInputLayout","com.google.android.material.textfield.TextInputEditText","com.google.android.material.card.MaterialCardView","com.google.android.material.appbar.MaterialToolbar","com.google.android.material.floatingactionbutton.FloatingActionButton","include","merge"];
const ATTRS: &[&str] = &["android:id","android:layout_width","android:layout_height","android:layout_margin","android:layout_marginStart","android:layout_marginEnd","android:layout_marginTop","android:layout_marginBottom","android:layout_marginHorizontal","android:layout_marginVertical","android:layout_weight","android:layout_gravity","android:padding","android:paddingStart","android:paddingEnd","android:paddingTop","android:paddingBottom","android:paddingHorizontal","android:paddingVertical","android:gravity","android:orientation","android:text","android:textSize","android:textColor","android:textStyle","android:textAllCaps","android:hint","android:inputType","android:maxLines","android:ellipsize","android:background","android:src","android:scaleType","android:contentDescription","android:visibility","android:enabled","android:clickable","android:focusable","android:onClick","android:elevation","android:alpha","android:minWidth","android:minHeight","android:fitsSystemWindows","android:theme","android:name","android:exported","android:label","android:icon","app:layout_constraintStart_toStartOf","app:layout_constraintStart_toEndOf","app:layout_constraintEnd_toEndOf","app:layout_constraintEnd_toStartOf","app:layout_constraintTop_toTopOf","app:layout_constraintTop_toBottomOf","app:layout_constraintBottom_toBottomOf","app:layout_constraintBottom_toTopOf","app:layout_constraintHorizontal_bias","app:layout_constraintVertical_bias","app:cardCornerRadius","app:cardElevation","tools:text","tools:context"];

fn is_word(c: char) -> bool { c.is_alphanumeric() || c == '_' }

/// Byte offset where the identifier ending at `at` starts.
pub fn word_start(text: &str, at: usize) -> usize {
    text[..at].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(at, |(i, _)| i)
}
pub fn word_at(text: &str, at: usize) -> &str {
    let s = word_start(text, at);
    let e = at + text[at..].find(|c| !is_word(c)).unwrap_or(text.len() - at);
    &text[s..e]
}

fn receiver_type(text: &str, name: &str) -> Option<String> {
    let n = regex::escape(name);
    for p in [
        format!(r"\b{n}\s*:\s*([A-Z]\w*)"),
        format!(r"\b{n}\s*=\s*[^\n]*findViewById<(\w+)>"),
        format!(r"\b{n}\s*=\s*(?:new\s+)?([A-Z]\w*)\s*[(<]"),
        format!(r"\b([A-Z]\w*)(?:<[^>\n]*>)?(?:\[\])?\s+{n}\b"),
    ] {
        if let Some(c) = Regex::new(&p).unwrap().captures(text) { return Some(c[1].to_string()) }
    }
    None
}

fn imports_of(text: &str) -> Vec<&str> {
    text.lines().filter_map(|l| l.trim().strip_prefix("import ")).map(|l| l.trim_start_matches("static ").split(" as ").next().unwrap_or("").trim_end_matches(';').trim()).collect()
}

/// Fully qualified name for a simple class name as this file would see it.
fn resolve(text: &str, simple: &str, lib: &Library) -> Option<String> {
    if let Some(i) = imports_of(text).into_iter().find(|i| i.rsplit('.').next() == Some(simple)) { return Some(i.into()) }
    let c = lib.imports.get(simple)?;
    c.iter().find(|f| f.starts_with("java.lang.") || f.starts_with("kotlin.")).or(if c.len() == 1 { c.first() } else { None }).cloned()
}

pub fn complete(text: &str, at: usize, lang: Lang, ix: &Index, lib: &Library, explicit: bool) -> Vec<Item> {
    let start = word_start(text, at);
    let prefix = &text[start..at];
    let before = &text[..start];
    if lang == Lang::Xml { return complete_xml(before, prefix, ix) }
    if !matches!(lang, Lang::Kotlin | Lang::Java) { return vec![] }
    if prefix.starts_with(|c: char| c.is_ascii_digit()) { return vec![] }
    let line = &before[before.rfind('\n').map_or(0, |i| i + 1)..];
    if in_comment_or_string(line) { return vec![] }
    let mut out: Vec<(i32, Item)> = vec![];
    let mut add = |bonus: i32, label: &str, detail: String, import: Option<String>| {
        if let Some(s) = fuzzy(prefix, label) { out.push((s + bonus, Item { label: label.into(), detail, insert: label.into(), import, remote: None })) }
    };
    if let Some(recv) = before.strip_suffix('.') {
        let recv = recv.trim_end_matches(['?', '!']);
        let s = word_start(recv, recv.len());
        let (name, outer) = (&recv[s..], &recv[..s]);
        if outer.ends_with("R.") {
            let c = format!("R.{name}");
            for s in ix.symbols.iter().filter(|s| s.container == c) { add(0, &s.name, c.clone(), None) }
        } else if name == "R" {
            let kinds: HashSet<&str> = ix.symbols.iter().filter_map(|s| s.container.strip_prefix("R.")).collect();
            for k in kinds { add(0, k, "resource type".into(), None) }
        } else if !name.is_empty() && !outer.ends_with('.') {
            let is_type = name.starts_with(char::is_uppercase);
            let ty = if is_type { Some(name.to_string()) } else { receiver_type(text, name) };
            if let Some(ty) = ty {
                for s in ix.symbols.iter().filter(|s| s.container == ty) { add(10, &s.name, format!("{} in {ty}", s.kind), None) }
                if let Some(f) = resolve(text, &ty, lib) {
                    for m in lib.members(&f) {
                        if is_type != m.is_static { continue }
                        add(0, &m.name, m.detail.clone(), None);
                        // Kotlin reads getX() as the property x.
                        if lang == Lang::Kotlin && m.is_method && m.detail.starts_with("()") && let Some(r) = m.name.strip_prefix("get").filter(|r| r.starts_with(|c: char| c.is_ascii_uppercase())) {
                            let mut p = r.to_string();
                            p[..1].make_ascii_lowercase();
                            add(5, &p, m.detail[4..].to_string(), None);
                        }
                    }
                }
            }
        }
    } else if prefix.len() >= if explicit { 0 } else { 2 } {
        for k in lang.keywords() { if k.starts_with(prefix) { add(8, k, "keyword".into(), None) } }
        let mut seen = HashSet::new();
        for w in text.split(|c| !is_word(c)) {
            if w.len() > 2 && w != prefix && !w.starts_with(|c: char| c.is_ascii_digit()) && seen.insert(w) { add(4, w, "in this file".into(), None) }
        }
        for s in &ix.symbols {
            if matches!(s.kind, "class" | "interface" | "object" | "enum" | "fun" | "type") && s.name != prefix && !seen.contains(s.name.as_str()) { add(6, &s.name, format!("{} in {}", s.kind, s.file.file_name().unwrap_or_default().to_string_lossy()), None) }
        }
        if prefix.len() >= 2 {
            let have = imports_of(text);
            for (n, fulls) in &lib.imports {
                // Library names are many, so ask for the same first letter.
                if !n.is_char_boundary(1) || !n[..1].eq_ignore_ascii_case(&prefix[..prefix.chars().next().unwrap().len_utf8()]) { continue }
                for f in fulls {
                    if have.contains(&f.as_str()) { continue }
                    let near = if f.starts_with("androidx.compose.material3") || f.starts_with("android.") || f.starts_with("androidx.") { 3 } else { 0 };
                    add(near, n, f.clone(), Some(f.clone()));
                }
            }
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.label.cmp(&b.1.label)).then_with(|| a.1.detail.cmp(&b.1.detail)));
    out.dedup_by(|a, b| a.1.label == b.1.label && a.1.detail == b.1.detail);
    out.into_iter().take(60).map(|x| x.1).collect()
}

fn in_comment_or_string(line: &str) -> bool {
    let (mut q, mut esc) = (false, false);
    let b = line.as_bytes();
    for i in 0..b.len() {
        if esc { esc = false; continue }
        match b[i] { b'\\' if q => esc = true, b'"' => q = !q, b'/' if !q && b.get(i + 1) == Some(&b'/') => return true, _ => {} }
    }
    q
}

fn complete_xml(before: &str, prefix: &str, ix: &Index) -> Vec<Item> {
    let mut out: Vec<(i32, Item)> = vec![];
    let mut add = |label: &str, q: &str, insert: String, detail: &str| {
        if let Some(s) = fuzzy(q, label) { out.push((s, Item { label: label.into(), detail: detail.into(), insert, import: None, remote: None })) }
    };
    let quoted = before.rfind('<').is_some_and(|i| before[i..].matches('"').count() % 2 == 1);
    if quoted {
        let v = &before[before.rfind('"').unwrap() + 1..];
        if let Some(k) = v.strip_prefix('@').and_then(|k| k.strip_suffix('/')) {
            for s in ix.symbols.iter().filter(|s| s.kind == k.trim_start_matches('+')) { add(&s.name, prefix, s.name.clone(), &s.container) }
        } else if v == "@" {
            for k in ["string/", "color/", "dimen/", "drawable/", "id/", "+id/", "style/", "layout/", "mipmap/"] { add(k, prefix, k.into(), "resource") }
        } else if v.is_empty() {
            for k in ["match_parent", "wrap_content", "vertical", "horizontal", "center", "parent", "true", "false", "gone", "invisible"] { add(k, prefix, k.into(), "value") }
        }
    } else if let Some(i) = before.rfind('<').filter(|i| !before[*i..].contains('>')) {
        let tag = &before[i + 1..];
        if tag.contains(char::is_whitespace) {
            // `android:` may already be typed.
            let ns = tag.rsplit(char::is_whitespace).next().unwrap_or("");
            for a in ATTRS { if let Some(r) = a.strip_prefix(ns) { add(a, &format!("{ns}{prefix}"), format!("{r}=\"\""), "attribute") } }
        } else if !tag.starts_with(['/', '!', '?']) {
            for v in VIEWS { if let Some(r) = v.strip_prefix(tag) { let short = v.rsplit('.').next().unwrap(); if tag.is_empty() { add(short, prefix, r.into(), v) } else { add(r, prefix, r.into(), v) } } }
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.label.cmp(&b.1.label)));
    out.into_iter().take(60).map(|x| x.1).collect()
}

/// Where to add an import and what to add, or None if the file already sees the name.
pub fn import_edit(text: &str, full: &str, lang: Lang) -> Option<(usize, String)> {
    let (pkg, _) = full.rsplit_once('.')?;
    let implicit = pkg == "java.lang" || (lang == Lang::Kotlin && matches!(pkg, "kotlin" | "kotlin.collections" | "kotlin.text" | "kotlin.io" | "kotlin.sequences" | "kotlin.ranges" | "kotlin.comparisons" | "kotlin.jvm" | "kotlin.annotation"));
    let star = format!("{pkg}.*");
    if implicit || imports_of(text).iter().any(|i| *i == full || *i == star) { return None }
    let end = if lang == Lang::Java { ";" } else { "" };
    let (mut at, mut pos, mut after_package) = (0, 0, false);
    for l in text.split_inclusive('\n') {
        pos += l.len();
        let t = l.trim();
        if t.starts_with("package ") {
            if t.trim_start_matches("package ").trim_end_matches(';').trim() == pkg { return None }
            at = pos; after_package = true;
        } else if t.starts_with("import ") { at = pos; after_package = false; }
    }
    let nl = if at > 0 && !text[..at].ends_with('\n') { "\n" } else { "" };
    Some((at, if after_package { format!("{nl}\nimport {full}{end}\n") } else { format!("{nl}import {full}{end}\n") }))
}

/// Library names that could satisfy the word under the cursor.
pub fn import_choices(word: &str, lib: &Library) -> Vec<Item> {
    let mut v: Vec<Item> = lib.imports.get(word).into_iter().flatten().map(|f| Item { label: word.into(), detail: f.clone(), insert: word.into(), import: Some(f.clone()), remote: None }).collect();
    v.sort_by_key(|i| (!i.detail.starts_with("androidx.compose"), !i.detail.starts_with("android"), i.detail.clone()));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classfile::{Class, Member};
    use crate::project::Symbol;
    fn lib() -> Library {
        let mut l = Library::default();
        let m = |n: &str, d: &str| Member { name: n.into(), detail: d.into(), is_static: false, is_method: true };
        l.classes.insert("android.widget.TextView".into(), Class { fqcn: "android.widget.TextView".into(), supers: vec!["android.view.View".into()], members: vec![m("getText", "(): CharSequence"), m("setText", "(CharSequence): void")] });
        l.classes.insert("android.view.View".into(), Class { fqcn: "android.view.View".into(), supers: vec![], members: vec![m("requestFocus", "(): boolean")] });
        l.imports.insert("TextView".into(), vec!["android.widget.TextView".into()]);
        l
    }
    fn labels(src: &str, lang: Lang) -> Vec<String> {
        let at = src.find('|').unwrap();
        let ix = Index { symbols: vec![Symbol { name: "app_name".into(), kind: "string", container: "R.string".into(), file: "s.xml".into(), line: 1 }], ..Default::default() };
        complete(&src.replace('|', ""), at, lang, &ix, &lib(), false).into_iter().map(|i| i.label).collect()
    }
    #[test] fn members_through_inference_and_inheritance() {
        let l = labels("val t = findViewById<TextView>(1)\nt.|", Lang::Kotlin);
        for w in ["text", "setText", "requestFocus"] { assert!(l.iter().any(|x| x == w), "{w} in {l:?}") }
        assert!(!labels("TextView t;\nt.|", Lang::Java).contains(&"text".into()));
        assert!(labels("TextView t;\nt.set|", Lang::Java).contains(&"setText".into()));
    }
    #[test] fn resources() {
        assert_eq!(labels("getString(R.string.|)", Lang::Kotlin), ["app_name"]);
        assert_eq!(labels("<TextView android:text=\"@string/ap|\"", Lang::Xml), ["app_name"]);
        assert_eq!(labels("<TextView android:textSi|", Lang::Xml)[0], "android:textSize");
        assert_eq!(labels("<Butt|", Lang::Xml)[0], "Button");
    }
    #[test] fn quiet_in_strings_and_comments() { assert!(labels("val a = \"Tex|", Lang::Kotlin).is_empty()); assert!(labels("// Tex|", Lang::Kotlin).is_empty()); }
    #[test] fn imports() {
        let t = "package a.b\n\nclass X\n";
        let (at, s) = import_edit(t, "android.widget.TextView", Lang::Kotlin).unwrap();
        assert_eq!(format!("{}{s}{}", &t[..at], &t[at..]), "package a.b\n\nimport android.widget.TextView\n\nclass X\n");
        assert!(import_edit("import android.widget.*\n", "android.widget.TextView", Lang::Kotlin).is_none());
        assert!(import_edit("package a.b;\n", "a.b.C", Lang::Java).is_none());
        assert_eq!(import_edit("import x.Y;\n", "x.Z", Lang::Java).unwrap(), (12, "import x.Z;\n".into()));
    }
}
