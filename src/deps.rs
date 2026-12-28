//! Helpers for Gradle dependencies and the app manifest. All of them change text and leave the rest of a file alone.
use crate::proc::Cmd;
use regex::Regex;
use std::cmp::Ordering;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// A library that a module uses. `version` says where the version is written, in the build file or the version catalog.
#[derive(Debug, Clone, PartialEq)]
pub struct Dep { pub conf: String, pub id: String, pub version: Option<(String, PathBuf, Range<usize>)>, pub line: usize }
pub const CONFS: [&str; 6] = ["implementation", "api", "debugImplementation", "testImplementation", "androidTestImplementation", "ksp"];

/// The catalog entries as (alias, group:name, version with its place).
fn catalog(t: &str) -> Vec<(String, String, Option<(String, Range<usize>)>)> {
    static ENTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^\s*([\w.-]+)\s*=\s*(.*)$"#).unwrap());
    static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"([\w.]+)\s*=\s*"([^"]*)""#).unwrap());
    let (mut section, mut at) = (String::new(), 0);
    let (mut versions, mut libs): (Vec<(String, String, Range<usize>)>, Vec<(String, usize, String)>) = (vec![], vec![]);
    for l in t.split_inclusive('\n') {
        let line = l.trim();
        if line.starts_with('[') { section = line.trim_matches(['[', ']']).into() }
        else if let Some(c) = ENTRY.captures(l.trim_end()).filter(|_| !line.starts_with('#')) {
            let (k, v) = (c[1].to_string(), c.get(2).unwrap());
            if section == "versions" && let Some(q) = v.as_str().strip_prefix('"').and_then(|s| s.split('"').next()) { let s = at + v.start() + 1; versions.push((k, q.into(), s..s + q.len())) }
            else if section == "libraries" { libs.push((k, at + v.start(), v.as_str().into())) }
        }
        at += l.len();
    }
    libs.into_iter().filter_map(|(alias, at, v)| {
        if let Some(q) = v.strip_prefix('"').and_then(|s| s.split('"').next()) {
            let (id, ver) = q.rsplit_once(':')?;
            let s = at + 1 + id.len() + 1;
            return Some((alias, id.into(), Some((ver.into(), s..s + ver.len()))));
        }
        let f = |k: &str| FIELD.captures_iter(&v).find(|c| &c[1] == k).map(|c| { let m = c.get(2).unwrap(); (m.as_str().to_string(), at + m.start()..at + m.end()) });
        let id = f("module").map(|m| m.0).or_else(|| Some(format!("{}:{}", f("group")?.0, f("name")?.0)))?;
        let ver = match f("version.ref").or_else(|| v.contains("version").then(|| f("ref")).flatten()) { Some(r) => versions.iter().find(|x| x.0 == r.0).map(|x| (x.1.clone(), x.2.clone())), None => f("version") };
        Some((alias, id, ver))
    }).collect()
}
pub fn catalog_file(root: &Path) -> PathBuf { root.join("gradle/libs.versions.toml") }
/// The libraries in a module's build file.
pub fn read(file: &Path, text: &str, root: &Path, toml: &str) -> Vec<Dep> {
    static LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^\s*(\w*(?:[iI]mplementation|[aA]pi|[kK]sp|[kK]apt|[cC]ompileOnly|[rR]untimeOnly|[aA]nnotationProcessor|coreLibraryDesugaring))[\s(]+(?:(?:enforcedP|p)latform\s*\(\s*)?(?:["']([^"':]+:[^"':]+)(?::([^"'$@:]+))?[^"']*["']|libs\.([\w.]+))"#).unwrap());
    let cat = catalog(toml);
    let (mut out, mut at) = (vec![], 0);
    for (i, l) in text.split_inclusive('\n').enumerate() {
        if let Some(c) = LINE.captures(l) {
            let own = c.get(3).map(|v| (v.as_str().to_string(), file.to_path_buf(), at + v.start()..at + v.end()));
            let found = match (c.get(2), c.get(4)) {
                (Some(id), _) => Some((id.as_str().to_string(), own)),
                (_, Some(a)) => { let a = a.as_str().trim_end_matches(".get"); cat.iter().find(|x| x.0.replace(['-', '_'], ".") == a).map(|x| (x.1.clone(), x.2.clone().map(|v| (v.0, catalog_file(root), v.1)))) }
                _ => None,
            };
            if let Some((id, version)) = found { out.push(Dep { conf: c[1].into(), id, version, line: i + 1 }) }
        }
        at += l.len();
    }
    out
}
/// Adds a library to a build file, through the version catalog if the file uses it. Returns both texts.
pub fn add(text: &str, toml: Option<&str>, conf: &str, coord: &str, kts: bool) -> Result<(String, Option<String>), String> {
    let p: Vec<&str> = coord.trim().split(':').collect();
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c));
    if !(2..=3).contains(&p.len()) || !p.iter().all(|s| ok(s)) { return Err("Write it as group:name:version, such as com.squareup.okhttp3:okhttp:5.0.0.".into()) }
    let id = format!("{}:{}", p[0], p[1]);
    if read(Path::new(""), text, Path::new(""), toml.unwrap_or("")).iter().any(|d| d.id == id && d.conf == conf) { return Err(format!("The module has {id} already.")) }
    let mut new_toml = None;
    let what = match (toml.filter(|_| text.contains("libs.")), p.get(2)) {
        (Some(t), Some(v)) => {
            let cat = catalog(t);
            let alias = match cat.iter().find(|c| c.1 == id) {
                Some(c) => c.0.clone(),
                None => {
                    let last = p[0].rsplit('.').next().unwrap_or("");
                    let mut a = if p[1].starts_with(last) { p[1].to_string() } else { format!("{last}-{}", p[1]) }.replace(['.', '_', '+'], "-").to_lowercase();
                    while cat.iter().any(|c| c.0 == a) { a += "x" }
                    let line = format!("{a} = {{ group = \"{}\", name = \"{}\", version = \"{v}\" }}\n", p[0], p[1]);
                    let mut t = t.to_string();
                    if !t.ends_with('\n') { t.push('\n') }
                    match t.lines().position(|l| l.trim() == "[libraries]") {
                        Some(i) => { let at: usize = t.split_inclusive('\n').take(i + 1).map(str::len).sum(); t.insert_str(at, &line) }
                        None => t += &format!("\n[libraries]\n{line}"),
                    }
                    new_toml = Some(t);
                    a
                }
            };
            format!("libs.{}", alias.replace(['-', '_'], "."))
        }
        _ => { let q = if kts { '"' } else { '\'' }; format!("{q}{}{q}", p.join(":")) }
    };
    let line = if kts { format!("    {conf}({what})\n") } else { format!("    {conf} {what}\n") };
    // The block at the top level, not the one of the build script itself.
    let (mut depth, mut at, mut open, mut end) = (0i32, 0, false, None);
    for l in text.split_inclusive('\n') {
        let t = l.trim();
        if depth == 0 && t.starts_with("dependencies") && t.ends_with('{') { open = true }
        if !t.starts_with("//") { depth += l.matches('{').count() as i32 - l.matches('}').count() as i32 }
        if open && depth <= 0 { end = Some(at); break }
        at += l.len();
    }
    let mut s = text.to_string();
    match end {
        Some(i) if text[i..].trim_start().starts_with('}') => s.insert_str(i, &line),
        _ if open => return Err("The dependencies block of the build file is written in a way that has to be edited by hand.".into()),
        _ => { if !s.ends_with('\n') { s.push('\n') } s += &format!("\ndependencies {{\n{line}}}\n") }
    }
    Ok((s, new_toml))
}

fn unstable(v: &str) -> bool { let v = v.to_lowercase(); ["alpha", "beta", "rc", "dev", "snapshot", "eap", "preview", "-m", "canary", "pre"].iter().any(|x| v.contains(x)) }
fn numbers(v: &str) -> Vec<u64> { v.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).map(|p| p.parse().unwrap_or(0)).collect() }
pub fn compare(a: &str, b: &str) -> Ordering {
    let core = |v: &str| numbers(v.split(['-', '+']).next().unwrap_or(v));
    let (mut x, mut y) = (core(a), core(b));
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    x.cmp(&y).then_with(|| unstable(b).cmp(&unstable(a))).then_with(|| a.split_once('-').map(|x| x.1.trim_end_matches(|c: char| c.is_ascii_digit())).cmp(&b.split_once('-').map(|x| x.1.trim_end_matches(|c: char| c.is_ascii_digit())))).then_with(|| a.split_once('-').map(|x| numbers(x.1)).cmp(&b.split_once('-').map(|x| numbers(x.1))))
}
/// The newest release that suits the current version. Endings such as "-android" stay what they are.
fn best(all: &[String], now: Option<&str>) -> Option<String> {
    let end = |v: &str| v.split_once('-').map(|x| x.1.to_lowercase()).filter(|_| !unstable(v)).unwrap_or_default();
    let want = now.map(end).unwrap_or_default();
    let mut v: Vec<&String> = all.iter().filter(|v| !unstable(v) && end(v) == want && v.starts_with(|c: char| c.is_ascii_digit())).collect();
    if v.is_empty() { v = all.iter().collect() }
    v.sort_by(|a, b| compare(a, b));
    v.last().map(|s| s.to_string())
}
/// Asks Google's and Maven Central's public lists for the newest version, as Gradle itself would.
pub fn latest(id: &str, now: Option<&str>) -> Result<String, String> {
    let (g, n) = id.split_once(':').ok_or("Not a library name.")?;
    let path = g.replace('.', "/");
    let get = |url: String| Cmd::new("curl", &["-fsSL", "--proto", "=https", "-m", "20", &url]).output();
    let google = || -> Option<Vec<String>> {
        let t = get(format!("https://dl.google.com/dl/android/maven2/{path}/group-index.xml")).ok()?;
        let d = roxmltree::Document::parse(&t).ok()?;
        Some(d.root_element().children().find(|c| c.tag_name().name() == n)?.attribute("versions")?.split(',').map(String::from).collect())
    };
    let central = || -> Option<Vec<String>> {
        let t = get(format!("https://repo1.maven.org/maven2/{path}/{n}/maven-metadata.xml")).ok()?;
        let d = roxmltree::Document::parse(&t).ok()?;
        Some(d.descendants().filter(|x| x.has_tag_name("version")).filter_map(|x| Some(x.text()?.trim().to_string())).collect())
    };
    let ours = ["androidx.", "com.google.android", "com.google.firebase", "com.android"].iter().any(|p| g.starts_with(p));
    let all = if ours { google().or_else(central) } else { central().or_else(google) };
    all.and_then(|v| best(&v, now)).ok_or("Not found in Google's or Maven Central's lists.".into())
}

/// Permission, what it is for, and whether the app has to ask the person while it runs.
pub const PERMISSIONS: &[(&str, &str, bool)] = &[
    ("INTERNET", "Use the network", false), ("ACCESS_NETWORK_STATE", "See whether there is a connection", false), ("POST_NOTIFICATIONS", "Show notifications (Android 13 and up)", true), ("CAMERA", "Take pictures and video", true), ("RECORD_AUDIO", "Use the microphone", true),
    ("ACCESS_COARSE_LOCATION", "Approximate location", true), ("ACCESS_FINE_LOCATION", "Exact location. Needs the approximate one too", true), ("ACCESS_BACKGROUND_LOCATION", "Location while the app is closed", true), ("READ_MEDIA_IMAGES", "Pictures of the person (Android 13 and up)", true), ("READ_MEDIA_VIDEO", "Videos of the person (Android 13 and up)", true),
    ("READ_CONTACTS", "Read contacts", true), ("READ_CALENDAR", "Read the calendar", true), ("BLUETOOTH_CONNECT", "Talk to paired Bluetooth devices", true), ("BLUETOOTH_SCAN", "Find Bluetooth devices", true), ("VIBRATE", "Vibrate", false), ("WAKE_LOCK", "Keep the device awake", false), ("FOREGROUND_SERVICE", "Run a service with a notification", false),
    ("RECEIVE_BOOT_COMPLETED", "Start after the device starts", false), ("SCHEDULE_EXACT_ALARM", "Exact alarms. The person allows them in the settings", true), ("USE_BIOMETRIC", "Fingerprint and face unlock", false), ("NFC", "Use NFC", false), ("CALL_PHONE", "Make calls", true),
];
pub fn permissions(xml: &str) -> Vec<String> {
    let Ok(d) = roxmltree::Document::parse(xml) else { return vec![] };
    d.root_element().children().filter(|n| n.tag_name().name() == "uses-permission").filter_map(|n| Some(n.attributes().find(|a| a.name() == "name")?.value().to_string())).collect()
}
pub fn set_permission(xml: &str, name: &str, on: bool) -> Result<String, String> {
    let d = roxmltree::Document::parse(xml).map_err(|e| format!("The manifest is not valid XML: {e}"))?;
    let root = d.root_element();
    if root.tag_name().name() != "manifest" { return Err("This is not a manifest.".into()) }
    let mut s = xml.to_string();
    let same: Vec<Range<usize>> = root.children().filter(|n| n.tag_name().name() == "uses-permission" && n.attributes().any(|a| a.name() == "name" && a.value() == name)).map(|n| n.range()).collect();
    if !on {
        for r in same.into_iter().rev() { let from = xml[..r.start].rfind('\n').filter(|i| xml[*i..r.start].trim().is_empty()).unwrap_or(r.start); s.replace_range(from..r.end, "") }
    } else if same.is_empty() {
        let line = format!("    <uses-permission android:name=\"{name}\" />\n");
        // After the other permissions, or in front of the first element.
        let last = root.children().filter(|n| n.tag_name().name() == "uses-permission").last().map(|n| n.range().end);
        match (last, root.children().find(|n| n.is_element())) {
            (Some(e), _) => s.insert_str(e, &format!("\n{}", line.trim_end())),
            (None, Some(f)) => { let at = f.range().start; let l = xml[..at].rfind('\n').map_or(at, |i| i + 1); s.insert_str(l, &format!("{line}\n")) }
            _ => { let r = root.range(); let head = xml[r.clone()].trim_end_matches("/>").trim_end(); if head.len() == r.len() { let e = r.start + xml[r.clone()].rfind("</").ok_or("The manifest has no end.")?; s.insert_str(e, &format!("\n{line}")) } else { let t = format!("{head}>\n{line}</manifest>"); s.replace_range(r, &t) } }
        }
    }
    roxmltree::Document::parse(&s).map_err(|e| format!("The manifest would not be valid: {e}"))?;
    Ok(s)
}
/// Registers an activity that only the app itself can open.
pub fn add_activity(xml: &str, name: &str) -> Result<String, String> {
    let d = roxmltree::Document::parse(xml).map_err(|e| format!("The manifest is not valid XML: {e}"))?;
    let app = d.root_element().children().find(|n| n.tag_name().name() == "application").ok_or("The manifest has no application element.")?;
    if app.children().any(|n| n.attributes().any(|a| a.name() == "name" && a.value() == name)) { return Err("The manifest has an entry with this name already.".into()) }
    let r = app.range();
    let line = format!("        <activity\n            android:name=\"{name}\"\n            android:exported=\"false\" />\n");
    let mut s = xml.to_string();
    if xml[r.clone()].contains("</application") {
        let e = r.start + xml[r].rfind("</application").unwrap();
        let l = xml[..e].rfind('\n').filter(|i| xml[*i..e].trim().is_empty()).map(|i| i + 1);
        match l { Some(l) => s.insert_str(l, &line), None => s.insert_str(e, &format!("\n{line}    ")) }
    } else { let t = format!("{}>\n{line}    </application>", xml[r.clone()].trim_end_matches("/>").trim_end()); s.replace_range(r, &t) }
    roxmltree::Document::parse(&s).map_err(|e| format!("The manifest would not be valid: {e}"))?;
    Ok(s)
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ui { Compose, Xml, Plain }
pub struct Screen { pub code: String, pub layout: Option<(String, String)> }
/// The source of a new activity, and its layout.
pub fn screen(class: &str, pkg: &str, ns: &str, ui: Ui, java: bool) -> Screen {
    let mut file = String::from("activity");
    for c in class.trim_end_matches("Activity").chars() { if c.is_ascii_uppercase() { file.push('_') } file.push(c.to_ascii_lowercase()) }
    let r = if pkg == ns { String::new() } else { format!("import {ns}.R{}\n", if java { ";" } else { "" }) };
    let (base, import) = if ui == Ui::Plain { ("Activity", "android.app.Activity") } else { ("AppCompatActivity", "androidx.appcompat.app.AppCompatActivity") };
    if ui == Ui::Compose {
        let name = class.trim_end_matches("Activity");
        return Screen { code: format!("package {pkg}\n\nimport android.os.Bundle\nimport androidx.activity.ComponentActivity\nimport androidx.activity.compose.setContent\nimport androidx.activity.enableEdgeToEdge\nimport androidx.compose.foundation.layout.fillMaxSize\nimport androidx.compose.foundation.layout.padding\nimport androidx.compose.material3.MaterialTheme\nimport androidx.compose.material3.Scaffold\nimport androidx.compose.material3.Text\nimport androidx.compose.runtime.Composable\nimport androidx.compose.ui.Modifier\n\nclass {class} : ComponentActivity() {{\n    override fun onCreate(savedInstanceState: Bundle?) {{\n        super.onCreate(savedInstanceState)\n        enableEdgeToEdge()\n        setContent {{\n            MaterialTheme {{\n                Scaffold(modifier = Modifier.fillMaxSize()) {{ innerPadding -> {name}Screen(Modifier.padding(innerPadding)) }}\n            }}\n        }}\n    }}\n}}\n\n@Composable\nfun {name}Screen(modifier: Modifier = Modifier) {{\n    Text(\"{name}\", modifier)\n}}\n"), layout: None };
    }
    let end = if java { ";" } else { "" };
    let mut imports = [format!("import {import}{end}\n"), format!("import android.os.Bundle{end}\n")];
    imports.sort();
    let head = format!("package {pkg}{end}\n\n{}{r}", imports.concat());
    let code = if java { format!("{head}\npublic class {class} extends {base} {{\n    @Override\n    protected void onCreate(Bundle savedInstanceState) {{\n        super.onCreate(savedInstanceState);\n        setContentView(R.layout.{file});\n    }}\n}}\n") }
        else { format!("{head}\nclass {class} : {base}() {{\n    override fun onCreate(savedInstanceState: Bundle?) {{\n        super.onCreate(savedInstanceState)\n        setContentView(R.layout.{file})\n    }}\n}}\n") };
    let layout = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<LinearLayout xmlns:android=\"http://schemas.android.com/apk/res/android\"\n    android:layout_width=\"match_parent\"\n    android:layout_height=\"match_parent\"\n    android:fitsSystemWindows=\"true\"\n    android:orientation=\"vertical\">\n\n</LinearLayout>\n".to_string();
    Screen { code, layout: Some((format!("{file}.xml"), layout)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    const T: &str = "[versions]\nok = \"5.0.0\" # http\n\n[libraries]\nokhttp = { module = \"com.squareup.okhttp3:okhttp\", version.ref = \"ok\" }\ncore-ktx = { group = \"androidx.core\", name = \"core-ktx\", version = \"1.10.0\" }\nshort = \"a.b:c:1.2\"\n";
    const G: &str = "plugins { id(\"x\") }\nbuildscript {\n    dependencies {\n    }\n}\ndependencies {\n    implementation(libs.okhttp)\n    implementation(libs.core.ktx)\n    api(\"d.e:f:3.1\")\n    implementation(platform(\"g:bom:1\"))\n    debugImplementation(\"h:i\")\n    implementation(project(\":lib\"))\n    // implementation(\"no:no:1\")\n}\n";
    #[test] fn libraries_and_where_their_versions_are() {
        let d = read(Path::new("app.kts"), G, Path::new("/r"), T);
        let v: Vec<_> = d.iter().map(|d| (d.conf.as_str(), d.id.as_str(), d.version.as_ref().map(|v| v.0.as_str()), d.line)).collect();
        assert_eq!(v, [("implementation", "com.squareup.okhttp3:okhttp", Some("5.0.0"), 7), ("implementation", "androidx.core:core-ktx", Some("1.10.0"), 8), ("api", "d.e:f", Some("3.1"), 9), ("implementation", "g:bom", Some("1"), 10), ("debugImplementation", "h:i", None, 11)]);
        for x in &d { if let Some((v, f, r)) = &x.version { let t = if f.ends_with("libs.versions.toml") { T } else { G }; assert_eq!(&t[r.clone()], v) } }
        assert_eq!(catalog(T)[2].2.as_ref().map(|v| &T[v.1.clone()]), Some("1.2"));
    }
    #[test] fn a_library_is_added() {
        let (g, t) = add(G, Some(T), "implementation", "io.coil-kt:coil:2.7.0", true).unwrap();
        assert!(g.ends_with("(\"no:no:1\")\n    implementation(libs.coil.kt.coil)\n}\n"), "{g}");
        assert!(t.as_ref().unwrap().contains("[libraries]\ncoil-kt-coil = { group = \"io.coil-kt\", name = \"coil\", version = \"2.7.0\" }\nokhttp"), "{t:?}");
        assert!(read(Path::new(""), &g, Path::new(""), &t.unwrap()).iter().any(|d| d.id == "io.coil-kt:coil"));
        assert_eq!(add("plugins {}\n", None, "api", "a:b:1", false).unwrap().0, "plugins {}\n\ndependencies {\n    api 'a:b:1'\n}\n");
        assert!(add(G, Some(T), "implementation", "com.squareup.okhttp3:okhttp:1", true).is_err() && add(G, None, "api", "a b:c:1", true).is_err() && add(G, None, "api", "a", true).is_err());
        // Gradle takes a second block just as well.
        assert!(add("dependencies { api(\"a:b:1\") }\n", None, "api", "a:c:1", true).unwrap().0.ends_with("}\n\ndependencies {\n    api(\"a:c:1\")\n}\n"));
    }
    #[test] fn versions() {
        let v = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(best(&v("1.9.0 1.10.0 1.11.0-alpha01 1.2.0"), Some("1.9.0")).unwrap(), "1.10.0");
        assert_eq!(best(&v("33.0-jre 33.0-android 34.0-jre"), Some("32.0-android")).unwrap(), "33.0-android");
        assert_eq!(best(&v("1.0.0-alpha02 1.0.0-alpha10 1.0.0-beta01"), Some("1.0.0-alpha01")).unwrap(), "1.0.0-beta01");
        assert_eq!(compare("2.0", "2.0.0"), Ordering::Equal);
        assert_eq!(compare("1.0.0", "1.0.0-rc01"), Ordering::Greater);
    }
    #[test] fn manifests() {
        let m = "<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\">\n\n    <application android:label=\"a\">\n        <activity android:name=\".Main\" />\n    </application>\n</manifest>\n";
        let a = set_permission(m, "android.permission.CAMERA", true).unwrap();
        let b = set_permission(&a, "android.permission.INTERNET", true).unwrap();
        assert!(b.contains("\n    <uses-permission android:name=\"android.permission.CAMERA\" />\n    <uses-permission android:name=\"android.permission.INTERNET\" />\n\n    <application"), "{b}");
        assert_eq!((permissions(&b).len(), set_permission(&b, "android.permission.INTERNET", false).unwrap()), (2, a.clone()));
        assert_eq!(set_permission(&a, "android.permission.CAMERA", true).unwrap(), a);
        let c = add_activity(m, ".Second").unwrap();
        assert!(c.contains("\".Main\" />\n        <activity\n            android:name=\".Second\"\n            android:exported=\"false\" />\n    </application>"), "{c}");
        assert!(add_activity(&c, ".Second").is_err() && add_activity("<manifest/>", ".A").is_err());
        assert!(add_activity("<manifest xmlns:android=\"a\"><application/></manifest>", ".A").unwrap().contains("</application></manifest>"));
    }
    #[test] fn screens() {
        let s = screen("UserListActivity", "a.b.ui", "a.b", Ui::Xml, false);
        assert_eq!(s.layout.unwrap().0, "activity_user_list.xml");
        assert!(s.code.starts_with("package a.b.ui\n\nimport android.os.Bundle\nimport androidx.appcompat.app.AppCompatActivity\nimport a.b.R\n\nclass UserListActivity : AppCompatActivity() {"), "{}", s.code);
        assert!(screen("MainActivity", "a", "a", Ui::Plain, true).code.starts_with("package a;\n\nimport android.app.Activity;\nimport android.os.Bundle;\n\npublic class MainActivity extends Activity {"), "{}", screen("MainActivity", "a", "a", Ui::Plain, true).code);
        assert!(screen("DetailActivity", "a", "a", Ui::Compose, false).code.contains("DetailScreen(Modifier.padding(innerPadding))"));
    }
}
