//! Finds the installed JDKs and picks the one that suits a project.
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq)]
pub struct Jdk { pub home: PathBuf, pub version: String, pub major: u32 }

/// "17.0.12" is 17 and "1.8.0_392" is 8.
pub fn major(v: &str) -> Option<u32> {
    let mut n = v.split(|c: char| !c.is_ascii_digit()).map(|n| n.parse::<u32>().ok());
    match n.next()?? { 1 => n.next()?, m => Some(m) }
}
/// Reads the version from the JDK's own `release` file, without starting it.
pub fn at(home: &Path) -> Option<Jdk> {
    let exe = if cfg!(windows) { "bin/javac.exe" } else { "bin/javac" };
    if !home.join(exe).is_file() { return None }
    let s = std::fs::read_to_string(home.join("release")).ok()?;
    let version = s.lines().find_map(|l| l.strip_prefix("JAVA_VERSION="))?.trim().trim_matches('"').to_string();
    Some(Jdk { home: home.into(), major: major(&version)?, version })
}
pub fn gradle_home() -> PathBuf { std::env::var_os("GRADLE_USER_HOME").map(PathBuf::from).unwrap_or(crate::sdk::home().join(".gradle")) }
/// Every installed JDK, oldest first.
pub fn installed() -> Vec<Jdk> {
    let home = crate::sdk::home();
    let mut places: Vec<PathBuf> = std::env::var_os("JAVA_HOME").map(PathBuf::from).into_iter().collect();
    let dirs = ["/Library/Java/JavaVirtualMachines".into(), home.join("Library/Java/JavaVirtualMachines"), "/Applications".into(), home.join("Applications"), "/opt/homebrew/opt".into(), "/usr/local/opt".into(),
        home.join(".sdkman/candidates/java"), home.join(".jdks"), gradle_home().join("jdks"), "/usr/lib/jvm".into(), "/opt".into(), "C:/Program Files/Java".into(), "C:/Program Files/Eclipse Adoptium".into(), "C:/Program Files/Android".into()];
    for d in dirs {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            places.extend(["Contents/Home", "Contents/jbr/Contents/Home", "libexec/openjdk.jdk/Contents/Home", "jbr"].map(|s| p.join(s)));
            // Gradle unpacks its downloads one folder deeper.
            if p.parent().is_some_and(|d| d.ends_with("jdks")) { for e in std::fs::read_dir(&p).into_iter().flatten().flatten() { places.extend([e.path().join("Contents/Home"), e.path()]) } }
            places.push(p);
        }
    }
    let (mut seen, mut out) = (std::collections::HashSet::new(), vec![]);
    for p in places { if let Some(j) = at(&p) && seen.insert(p.canonicalize().unwrap_or(p)) { out.push(j) } }
    out.sort_by_key(|j| (j.major, crate::classfile::version_key(&j.version)));
    out
}

/// What a project says about Java, and the versions that decide which one it can use.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Needs {
    pub gradle: Option<String>, pub agp: Option<String>, pub kotlin: Option<String>,
    /// The newest Java version the project compiles for without a toolchain of its own.
    pub target: u32,
    /// gradle-daemon-jvm.properties. Gradle follows it before anything else.
    pub daemon: Option<u32>,
    /// org.gradle.java.home of the project, the choice made in Android Studio, and org.gradle.java.home for all projects.
    pub own: Option<PathBuf>, pub studio: Option<PathBuf>, pub everywhere: Option<PathBuf>,
}

fn read(p: PathBuf) -> String { std::fs::read_to_string(p).unwrap_or_default() }
fn property(s: &str, k: &str) -> Option<String> {
    s.lines().rev().find_map(|l| { let (a, b) = l.split_once('=')?; (a.trim() == k).then(|| b.trim().replace("\\:", ":").replace("\\ ", " ").replace("\\\\", "\\")) }).filter(|v| !v.is_empty())
}
fn number(v: &str) -> bool { v.starts_with(|c: char| c.is_ascii_digit()) }
/// Finds the version of a plugin in build scripts, following a variable or the version catalog.
fn plugin(scripts: &str, catalog: &str, props: &str, id: &str, art: &str) -> Option<String> {
    let look = |v: &str| -> Option<String> {
        let v = v.trim_matches(|c: char| "\"'(){}$ ".contains(c));
        if number(v) { return Some(v.into()) }
        let n = v.rsplit('.').next()?.trim_matches(|c: char| "\"'(){}$[] ".contains(c));
        if n.is_empty() { return None }
        let r = Regex::new(&format!(r#"(?m)\b{}["'\])]*\s*(?:=|:|by extra\()\s*["']?(\d[\w.+-]*)"#, regex::escape(n))).ok()?;
        r.captures(scripts).or_else(|| r.captures(props)).map(|c| c[1].to_string())
    };
    let short = if art.starts_with("org.jetbrains.kotlin") { r#"|\bkotlin\(\s*["'][\w.-]+["']\s*\)"# } else { "" };
    let r = Regex::new(&format!(r#"(?:["']{id}["']\s*\)?{short})\s*\.?version[\s(]*([^\s)]+)"#)).ok()?;
    if let Some(v) = r.captures_iter(scripts).find_map(|c| look(&c[1])) { return Some(v) }
    let r = Regex::new(&format!(r#"["']{}:([^"'@]+)["']"#, regex::escape(art))).ok()?;
    if let Some(v) = r.captures_iter(scripts).find_map(|c| look(&c[1])) { return Some(v) }
    let line = Regex::new(&format!(r#"["'](?:{id}|{})(?::([^"']+))?["']"#, regex::escape(art))).ok()?;
    let (by, direct) = (Regex::new(r#"version\.ref\s*=\s*["']([^"']+)"#).ok()?, Regex::new(r#"version\s*=\s*["']([^"']+)"#).ok()?);
    catalog.lines().find_map(|l| {
        let c = line.captures(l)?;
        if let Some(v) = c.get(1) { return look(v.as_str()) }
        if let Some(v) = direct.captures(l) { return look(&v[1]) }
        let k = by.captures(l)?[1].to_string();
        catalog.lines().find_map(|l| { let (a, b) = l.split_once('=')?; (a.trim().trim_matches('"') == k).then(|| Regex::new(r#"\d[\w.+-]*"#).unwrap().find(b).map(|m| m.as_str().to_string()))? })
    })
}

impl Needs {
    pub fn read(root: &Path, gradle_home: &Path) -> Needs {
        let clean = |s: String| s.lines().filter(|l| !l.trim_start().starts_with("//")).map(|l| format!("{l}\n")).collect::<String>();
        let build = |d: PathBuf| clean(read(d.join("build.gradle")) + "\n" + &read(d.join("build.gradle.kts")));
        let mut scripts = build(root.into()) + &clean(read(root.join("settings.gradle")) + "\n" + &read(root.join("settings.gradle.kts")));
        for d in ["buildSrc", "build-logic", "build-logic/convention"] { scripts += &build(root.join(d)) }
        let modules: Vec<String> = crate::project::modules(root).into_iter().map(|m| build(m.dir)).collect();
        for m in &modules { scripts += m }
        let (catalog, props) = (read(root.join("gradle/libs.versions.toml")), read(root.join("gradle.properties")));
        let wrapper = property(&read(root.join("gradle/wrapper/gradle-wrapper.properties")), "distributionUrl").unwrap_or_default();
        let gradle = Regex::new(r"gradle-(\d[\w.+-]*?)-(?:bin|all)\.zip").unwrap().captures(&wrapper).map(|c| c[1].to_string());
        let target = Regex::new(r#"VERSION_(?:1_)?(\d+)|JVM_(?:1_)?(\d+)|jvmTarget\s*=\s*["'](?:1\.)?(\d+)["']"#).unwrap();
        // With a toolchain Gradle finds a second JDK for compiling, so the one it runs on does not matter for that.
        let target = modules.iter().filter(|m| !m.contains("jvmToolchain") && !m.contains("JavaLanguageVersion"))
            .flat_map(|m| target.captures_iter(m).filter_map(|c| c.iter().skip(1).flatten().next()?.as_str().parse().ok()).collect::<Vec<u32>>()).max().unwrap_or(0);
        let from_studio = read(root.join(".idea/gradle.xml")).contains("#GRADLE_LOCAL_JAVA_HOME");
        let daemon = property(&read(root.join("gradle/gradle-daemon-jvm.properties")), "toolchainVersion").and_then(|v| v.parse().ok())
            .filter(|_| gradle.as_deref().is_none_or(|g| key(g) >= (8, 8, 0)));
        Needs {
            agp: plugin(&scripts, &catalog, &props, r"com\.android\.(?:application|library)", "com.android.tools.build:gradle"),
            kotlin: plugin(&scripts, &catalog, &props, r"org\.jetbrains\.kotlin[\w.-]*", "org.jetbrains.kotlin:kotlin-gradle-plugin"),
            gradle, target, daemon,
            own: property(&props, "org.gradle.java.home").map(Into::into),
            studio: from_studio.then(|| property(&read(root.join(".gradle/config.properties")), "java.home")).flatten().map(Into::into),
            everywhere: property(&read(gradle_home.join("gradle.properties")), "org.gradle.java.home").map(Into::into),
        }
    }
    /// The oldest Java that works, and what asks for it.
    pub fn min(&self) -> (u32, String) {
        let mut v = vec![(8, "Gradle".to_string())];
        // https://docs.gradle.org/current/userguide/compatibility.html
        if let Some(g) = &self.gradle && key(g) >= (9, 0, 0) { v.push((17, format!("Gradle {g}"))) }
        // https://developer.android.com/build/releases/past-releases
        if let Some(a) = &self.agp { let k = key(a); v.push((if k >= (8, 0, 0) { 17 } else if k >= (7, 0, 0) { 11 } else { 8 }, format!("Android Gradle plugin {a}"))) }
        if self.target > 0 { v.push((self.target, format!("the project's Java {} setting", self.target))) }
        v.into_iter().rev().max_by_key(|x| x.0).unwrap()
    }
    /// The newest Java that is supported, and what sets the limit.
    pub fn max(&self) -> (u32, String) {
        let mut v = vec![];
        if let Some(g) = &self.gradle { v.push((newest(g, &GRADLE), format!("Gradle {g}"))) }
        if let Some(k) = &self.kotlin { v.push((newest(k, &KOTLIN), format!("Kotlin {k}"))) }
        // The reason that is named first is the one people know from the error: Kotlin.
        v.into_iter().rev().min_by_key(|x| x.0).unwrap_or((u32::MAX, String::new()))
    }
    /// Why a Java version does not suit the project.
    pub fn misfit(&self, major: u32) -> Option<String> {
        let ((lo, a), (hi, b)) = (self.min(), self.max());
        if major < lo { return Some(format!("{a} needs Java {lo} or newer")) }
        (major > hi).then(|| format!("{b} supports Java up to {hi}"))
    }
}
fn key(v: &str) -> (u64, u64, u64) { let k = crate::classfile::version_key(v); (k[0], k[1], k[2]) }
type Table = [((u64, u64, u64), u32)];
/// First Gradle version that runs on each Java version, from Gradle's compatibility page.
const GRADLE: [((u64, u64, u64), u32); 20] = [((9, 8, 0), 27), ((9, 4, 0), 26), ((9, 1, 0), 25), ((8, 14, 0), 24), ((8, 10, 0), 23), ((8, 8, 0), 22), ((8, 5, 0), 21), ((8, 3, 0), 20), ((7, 6, 0), 19), ((7, 5, 0), 18), ((7, 3, 0), 17), ((7, 0, 0), 16), ((6, 7, 0), 15), ((6, 3, 0), 14), ((6, 0, 0), 13), ((5, 4, 0), 12), ((5, 0, 0), 11), ((4, 7, 0), 10), ((4, 3, 0), 9), ((0, 0, 0), 8)];
/// First Kotlin version that knows each Java version, from Kotlin's "What's new" pages.
const KOTLIN: [((u64, u64, u64), u32); 11] = [((2, 5, 0), 28), ((2, 4, 0), 26), ((2, 3, 0), 25), ((2, 2, 0), 24), ((2, 1, 0), 23), ((2, 0, 0), 22), ((1, 9, 20), 21), ((1, 9, 0), 20), ((1, 8, 0), 19), ((1, 6, 0), 17), ((0, 0, 0), 16)];
fn newest(v: &str, t: &Table) -> u32 { let k = key(v); t.iter().find(|x| k >= x.0).map_or(8, |x| x.1) }

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    pub jdk: Option<Jdk>, pub why: String,
    /// Set when the chosen Java will probably not work.
    pub warn: Option<String>,
    /// A JDK that fits better, for the button beside the warning.
    pub better: Option<Jdk>,
    /// The version to look for when no installed JDK fits.
    pub get: Option<u32>,
    /// Gradle has to be told, because its own settings may name another JDK.
    pub tell: bool,
}

/// The best of `all` within the limits: the lowest from 17 up, long-term versions first, then the closest older one.
fn best(all: &[Jdk], n: &Needs, below: u32, above: u32) -> Option<Jdk> {
    let known = n.gradle.is_some() || n.agp.is_some();
    let rank = |j: &Jdk| if !known && j.major == 21 { (0, 0, 0) } else { ((j.major < 17) as u32, !matches!(j.major, 17 | 21 | 25) as u32, j.major.abs_diff(17)) };
    // The list is sorted, so the last of equals is the newest update.
    all.iter().rev().filter(|j| n.misfit(j.major).is_none() && j.major < below && j.major > above).min_by_key(|j| rank(j)).cloned()
}
fn wanted(n: &Needs) -> u32 { let (lo, hi) = (n.min().0, n.max().0); [17, 21, 25].into_iter().find(|v| (lo..=hi).contains(v)).unwrap_or(if hi < lo { lo } else { hi.min(lo.max(11)) }) }

/// Picks the Java for a project. `here` was picked in Laghu for this project, `all_projects` for every project.
pub fn choose(n: &Needs, all: &[Jdk], here: Option<&Path>, all_projects: Option<&Path>) -> Choice {
    let same = |p: &Path| all.iter().find(|j| j.home == p).cloned().or_else(|| at(p));
    let auto = best(all, n, u32::MAX, 0);
    let named = |jdk: Jdk, why: &str, tell: bool| {
        let warn = n.misfit(jdk.major).map(|m| format!("Java {} may not work here: {m}.", jdk.version));
        let better = if warn.is_some() && tell { auto.clone() } else { None };
        Choice { get: (warn.is_some() && auto.is_none()).then(|| wanted(n)), jdk: Some(jdk), why: why.into(), warn, better, tell }
    };
    if let Some(d) = n.daemon {
        let why = format!("the project asks for Java {d} in gradle-daemon-jvm.properties");
        return match all.iter().rev().find(|j| j.major == d) {
            Some(j) => named(j.clone(), &why, false),
            None => Choice { jdk: auto, warn: Some(format!("The project asks for Java {d}, which is not installed. Gradle may try to download it.")), why, get: Some(d), ..Default::default() },
        }
    }
    let mut gone = None;
    for (p, why) in [(here, "you picked it for this project"), (n.own.as_deref(), "the project's gradle.properties names it"), (all_projects, "you picked it for all projects")] {
        let Some(p) = p else { continue };
        match same(p) { Some(j) => return named(j, why, true), None => gone = gone.or(Some(format!("The Java folder {} is missing, so another one is used.", p.display()))) }
    }
    // These two were not chosen for this project in Laghu, so they count only if they fit.
    for (p, why) in [(&n.studio, "Android Studio uses it for this project"), (&n.everywhere, "your Gradle settings name it for all projects")] {
        if let Some(j) = p.as_deref().and_then(same).filter(|j| n.misfit(j.major).is_none()) { return Choice { warn: gone, ..named(j, why, true) } }
    }
    match auto {
        Some(j) => {
            let v: Vec<String> = [("Gradle", &n.gradle), ("Android Gradle plugin", &n.agp), ("Kotlin", &n.kotlin)].into_iter().filter_map(|(a, v)| Some(format!("{a} {}", v.as_ref()?))).collect();
            let why = if v.is_empty() { "the project's versions could not be read".into() } else { format!("it suits {}", v.join(", ")) };
            Choice { jdk: Some(j), why, warn: gone, tell: true, ..Default::default() }
        }
        None => {
            let ((lo, a), (hi, b), w) = (n.min(), n.max(), wanted(n));
            let msg = if all.is_empty() { format!("No JDK was found. This project needs Java {w}.") }
                else if hi < lo { format!("No Java version suits this project: {a} needs Java {lo} or newer, but {b} supports Java up to {hi}.") }
                else { format!("No installed Java suits this project. Java {w} does.") };
            // The nearest one, so that the build can still be tried.
            let jdk = all.iter().min_by_key(|j| if j.major > hi { j.major - hi } else { 100 + lo.abs_diff(j.major) }).cloned();
            Choice { jdk, why: "no installed Java fits".into(), warn: Some(msg), get: Some(w), tell: true, ..Default::default() }
        }
    }
}
/// What Gradle has to be told to use the chosen Java. On the command line this wins over every gradle.properties, and Gradle never reuses a daemon that runs on another JDK.
pub fn args(c: &Choice, n: &Needs, all: &[Jdk], dir: &Path) -> Vec<String> {
    let Some(j) = c.jdk.as_ref().filter(|_| c.tell) else { return vec![] };
    let mut v = vec![format!("-Dorg.gradle.java.home={}", j.home.display())];
    // Kotlin's own daemon is reused whatever Java it runs on, so one left by a failed build would fail again. A place for each Java keeps them apart.
    let limit = n.kotlin.as_ref().map_or(u32::MAX, |k| newest(k, &KOTLIN));
    if all.iter().any(|j| j.major > limit) {
        let d = dir.join(j.major.to_string());
        if std::fs::create_dir_all(&d).is_ok() { v.push(format!("-Dkotlin.daemon.options=runFilesPath={}", d.display())) }
    }
    v
}
/// The Java for a folder with no project in it: 21, else 17, else another long-term version.
pub fn general(all: &[Jdk]) -> Option<Jdk> { best(all, &Needs { target: 11, ..Default::default() }, u32::MAX, 0) }
/// The Java server needs a newer JDK than many projects can build with.
pub fn for_java_server() -> Option<PathBuf> { let v = installed(); v.iter().find(|j| j.major == 25).or(v.iter().find(|j| j.major > 25)).map(|j| j.home.clone()) }

#[derive(Clone, Debug, PartialEq)]
pub enum Trouble { TooNew(u32), TooOld(u32) }
/// Recognises Java version errors in Gradle's output, which arrive over several lines.
#[derive(Default)]
pub struct Watch { version: Option<u32>, wrong: bool }
impl Watch {
    pub fn line(&mut self, l: &str) -> Option<Trouble> {
        static ILLEGAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"IllegalArgumentException: (\d+(?:\.\d+)*(?:[+_-]\S*)?)$").unwrap());
        static CLASS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Unsupported class file major version (\d+)").unwrap());
        static OLD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:Android Gradle plugin|Gradle) requires (?:Java|JVM) (\d+)").unwrap());
        static BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:> )?(\d+\.\d+\.\d+(?:\.\d+)*)$").unwrap());
        let l = l.trim();
        if let Some(c) = OLD.captures(l) { return c[1].parse().ok().map(Trouble::TooOld) }
        if let Some(c) = CLASS.captures(l) { return c[1].parse::<u32>().ok().filter(|n| *n > 44).map(|n| Trouble::TooNew(n - 44)) }
        // An older Kotlin stops at the version number itself. The next line of the trace tells it from other errors.
        if let Some(c) = ILLEGAL.captures(l) { self.version = major(&c[1]); return None }
        if let Some(v) = self.version.take() && l.starts_with("at ") && l.contains("JavaVersion.parse") { return Some(Trouble::TooNew(v)) }
        if self.wrong && let Some(c) = BARE.captures(l) { self.wrong = false; return major(&c[1]).filter(|m| *m > 8).map(Trouble::TooNew) }
        // The reason may be nested several lines deep. It ends at an empty line.
        self.wrong = l == "* What went wrong:" || self.wrong && !l.is_empty();
        None
    }
}
/// One clear line for an error, with a JDK to use instead.
pub fn explain(t: &Trouble, n: &Needs, all: &[Jdk], now: &Choice) -> Choice {
    let used = now.jdk.as_ref().map(|j| j.major);
    // Another JDK or a download would not help here, because the chosen one is not what failed.
    if let (Trouble::TooNew(v), Some(j)) = (t, &now.jdk) && j.major < *v {
        return Choice { warn: Some(format!("Part of this build ran on Java {v}, although Java {} was chosen. Look for a Java setting in the project's build files.", j.version)), better: None, get: None, ..now.clone() }
    }
    let (msg, below, above) = match t {
        Trouble::TooNew(v) => {
            let who = match (&n.kotlin, &n.gradle) { (Some(k), _) if newest(k, &KOTLIN) < *v => format!("Kotlin {k}"), (_, Some(g)) if newest(g, &GRADLE) < *v => format!("Gradle {g}"), _ => "a tool in this project".into() };
            (format!("Java {v} is too new for {who}."), *v, 0)
        }
        Trouble::TooOld(v) => (format!("This project needs Java {v} or newer{}.", used.map_or(String::new(), |u| format!(", but Java {u} was used"))), u32::MAX, v.saturating_sub(1)),
    };
    let better = best(all, n, below, above).filter(|j| now.jdk.as_ref() != Some(j));
    let get = if better.is_some() { None } else { Some(match t { Trouble::TooOld(v) => wanted(n).max(*v), Trouble::TooNew(v) => { let w = wanted(n); if w < *v { w } else if *v > 21 { 21 } else { 17 } } }) };
    // The project's own file decides, so a button here would do nothing.
    if n.daemon.is_some() { return Choice { warn: Some(format!("{msg} The project sets its Java version in gradle/gradle-daemon-jvm.properties.")), ..now.clone() } }
    Choice { warn: Some(msg), better, get, ..now.clone() }
}
pub fn download_page(v: u32) -> String { format!("https://adoptium.net/temurin/releases/?version={v}") }

#[cfg(test)]
mod tests {
    use super::*;
    fn j(v: &str) -> Jdk { Jdk { home: format!("/jdk/{v}").into(), version: v.into(), major: major(v).unwrap() } }
    fn needs(g: &str, a: &str, k: &str) -> Needs { let o = |s: &str| (!s.is_empty()).then(|| s.to_string()); Needs { gradle: o(g), agp: o(a), kotlin: o(k), ..Default::default() } }
    fn picked(n: &Needs, all: &[Jdk]) -> String { choose(n, all, None, None).jdk.map_or("none".into(), |j| j.version) }

    #[test] fn java_versions() {
        for (s, m) in [("17.0.12", 17), ("1.8.0_392", 8), ("25", 25), ("27.0.1.1", 27), ("21-ea", 21)] { assert_eq!(major(s), Some(m), "{s}") }
        assert_eq!(major("x"), None);
        for (g, m) in [("8.6", 21), ("8.8", 22), ("9.0.0", 24), ("9.1.0", 25), ("9.6.0", 26), ("9.8.0", 27), ("7.6.4", 19), ("6.1.1", 13)] { assert_eq!(newest(g, &GRADLE), m, "{g}") }
        for (k, m) in [("1.9.21", 21), ("1.9.10", 20), ("2.0.21", 22), ("2.3.20", 25), ("2.5.0", 28), ("1.5.31", 16)] { assert_eq!(newest(k, &KOTLIN), m, "{k}") }
    }
    #[test] fn the_lowest_java_that_fits_is_picked() {
        let all = ["11.0.2", "17.0.12", "17.0.18", "21.0.11", "25.0.1", "27.0.1.1"].map(j);
        assert_eq!(picked(&needs("8.6", "8.3.0", "1.9.21"), &all), "17.0.18");
        assert_eq!(picked(&needs("9.6.0", "9.4.1", "2.3.20"), &all), "17.0.18");
        assert_eq!(picked(&Needs { target: 21, ..needs("9.6.0", "9.4.1", "2.3.20") }, &all), "21.0.11");
        assert_eq!(picked(&needs("6.1.1", "4.0.0", ""), &all), "11.0.2");
        assert_eq!(picked(&Needs::default(), &all), "21.0.11", "21 when nothing is known");
        assert_eq!(picked(&Needs::default(), &all[..3]), "17.0.18");
        assert_eq!(general(&all[4..]).unwrap().major, 25);
        // Nothing fits: say what to get.
        let c = choose(&needs("8.6", "8.3.0", "1.9.21"), &all[4..], None, None);
        assert_eq!((c.get, c.jdk.unwrap().major), (Some(17), 25));
        assert!(c.warn.unwrap().contains("Java 17"));
        let c = choose(&needs("8.6", "8.3.0", "1.9.21"), &[], None, None);
        assert!(c.jdk.is_none() && c.warn.unwrap().contains("needs Java 17"));
    }
    #[test] fn gradle_is_told_which_java_to_use() {
        let d = std::env::temp_dir().join(format!("laghu-kd-{}", std::process::id()));
        let all = ["17.0.12", "25.0.1"].map(j);
        let old = needs("8.6", "8.3.0", "1.9.21");
        let c = choose(&old, &all, None, None);
        let kotlin = format!("-Dkotlin.daemon.options=runFilesPath={}", d.join("17").display());
        assert_eq!(args(&c, &old, &all, &d), ["-Dorg.gradle.java.home=/jdk/17.0.12", &kotlin]);
        assert!(d.join("17").is_dir());
        assert_eq!(args(&c, &old, &all[..1], &d).len(), 1, "no newer Java, so no daemon to keep away from");
        let n = Needs { daemon: Some(25), ..old };
        assert!(args(&choose(&n, &all, None, None), &n, &all, &d).is_empty());
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test] fn settings_are_respected() {
        let all = ["17.0.12", "21.0.11", "25.0.1"].map(j);
        let old = needs("8.6", "8.3.0", "1.9.21");
        let p = |v: &str| Some(PathBuf::from(format!("/jdk/{v}")));
        // A setting for all projects gives way when it does not fit.
        let c = choose(&Needs { everywhere: p("25.0.1"), ..old.clone() }, &all, None, None);
        assert_eq!((c.jdk.unwrap().major, c.tell, c.warn), (17, true, None));
        assert_eq!(choose(&Needs { everywhere: p("21.0.11"), ..old.clone() }, &all, None, None).jdk.unwrap().major, 21);
        assert_eq!(choose(&Needs { studio: p("21.0.11"), everywhere: p("25.0.1"), ..old.clone() }, &all, None, None).jdk.unwrap().major, 21);
        // The project's own setting and a picked one stay, with a warning.
        for c in [choose(&Needs { own: p("25.0.1"), ..old.clone() }, &all, None, None), choose(&old, &all, p("25.0.1").as_deref(), None), choose(&old, &all, None, p("25.0.1").as_deref())] {
            assert_eq!((c.jdk.unwrap().major, c.better.unwrap().major), (25, 17));
            assert!(c.warn.unwrap().contains("Kotlin 1.9.21 supports Java up to 21"));
        }
        assert_eq!(choose(&Needs { own: p("25.0.1"), ..old.clone() }, &all, p("21.0.11").as_deref(), None).jdk.unwrap().major, 21);
        // Gradle follows the daemon file, so nothing is passed to it.
        let c = choose(&Needs { daemon: Some(25), ..needs("9.6.0", "9.4.1", "2.3.20") }, &all, p("17.0.12").as_deref(), None);
        assert_eq!((c.jdk.unwrap().major, c.tell, c.warn), (25, false, None));
        let c = choose(&Needs { daemon: Some(24), ..old.clone() }, &all, None, None);
        assert!(c.warn.unwrap().contains("Java 24") && c.get == Some(24));
        assert!(choose(&old, &all, p("9.9.9").as_deref(), None).warn.unwrap().contains("missing"));
    }
    #[test] fn versions_are_read_from_projects() {
        let d = std::env::temp_dir().join(format!("laghu-jdk-{}", std::process::id()));
        let put = |f: &str, s: &str| { let p = d.join(f); std::fs::create_dir_all(p.parent().unwrap()).unwrap(); std::fs::write(p, s).unwrap() };
        let get = || Needs::read(&d, &d.join("home"));
        put("gradle/wrapper/gradle-wrapper.properties", "distributionUrl=https\\://services.gradle.org/distributions/gradle-8.6-bin.zip\n");
        put("settings.gradle", "include ':app'\n");
        // Plugins block and catalog, as in many projects.
        put("build.gradle", "plugins {\n  alias(libs.plugins.android.application) apply false\n  // id \"org.jetbrains.kotlin.android\" version \"9.9.9\"\n  id \"org.jetbrains.kotlin.android\" version \"1.9.21\" apply false\n}\n");
        put("gradle/libs.versions.toml", "[versions]\nagp = \"8.3.0\"\nkotlin = \"2.0.0\"\n[plugins]\nandroid-application = { id = \"com.android.application\", version.ref = \"agp\" }\nk = { id = \"org.jetbrains.kotlin.android\", version.ref = \"kotlin\" }\n");
        put("app/build.gradle", "android { compileOptions { sourceCompatibility JavaVersion.VERSION_17 }\n kotlinOptions { jvmTarget = \"17\" } }");
        put("home/gradle.properties", "org.gradle.java.home=/A B/Home\n");
        put(".idea/gradle.xml", "<option name=\"gradleJvm\" value=\"#GRADLE_LOCAL_JAVA_HOME\" />");
        put(".gradle/config.properties", "#x\njava.home=/seventeen\n");
        assert_eq!(get(), Needs { target: 17, studio: Some("/seventeen".into()), everywhere: Some("/A B/Home".into()), ..needs("8.6", "8.3.0", "1.9.21") });
        // Only the catalog names Kotlin.
        put("build.gradle", "plugins { alias(libs.plugins.k) apply false }\n");
        assert_eq!(get().kotlin.as_deref(), Some("2.0.0"));
        // Old style, with a variable.
        std::fs::remove_file(d.join("gradle/libs.versions.toml")).unwrap();
        put("build.gradle", "buildscript {\n ext.kotlin_version = '1.7.10'\n dependencies {\n classpath 'com.android.tools.build:gradle:7.2.2'\n classpath \"org.jetbrains.kotlin:kotlin-gradle-plugin:$kotlin_version\"\n } }\n");
        put("gradle.properties", "org.gradle.java.home=/own\n");
        let n = get();
        assert_eq!((n.agp.as_deref(), n.kotlin.as_deref(), n.own), (Some("7.2.2"), Some("1.7.10"), Some("/own".into())));
        // Kotlin scripts, and a toolchain that compiles with its own JDK.
        std::fs::remove_file(d.join("build.gradle")).unwrap();
        put("build.gradle.kts", "plugins {\n id(\"com.android.library\") version \"9.4.1\" apply false\n kotlin(\"android\") version \"2.3.20\"\n}\n");
        put("app/build.gradle", "kotlin { jvmToolchain(25) }\nandroid { compileOptions { sourceCompatibility JavaVersion.VERSION_25 } }");
        put("gradle/gradle-daemon-jvm.properties", "toolchainVersion=21\n");
        let n = get();
        assert_eq!((n.agp.as_deref(), n.kotlin.as_deref(), n.target, n.daemon), (Some("9.4.1"), Some("2.3.20"), 0, None), "Gradle 8.6 does not know the daemon file");
        put("gradle/wrapper/gradle-wrapper.properties", "distributionUrl=https\\://services.gradle.org/distributions/gradle-9.6.0-all.zip\n");
        assert_eq!((get().gradle.as_deref(), get().daemon), (Some("9.6.0"), Some(21)));
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test] fn java_errors_are_explained() {
        let see = |s: &str| { let mut w = Watch::default(); s.lines().find_map(|l| w.line(l)) };
        assert_eq!(see("Caused by: java.lang.IllegalArgumentException: 25.0.1\n\tat org.jetbrains.kotlin.com.intellij.util.lang.JavaVersion.parse(JavaVersion.java:305)"), Some(Trouble::TooNew(25)));
        assert_eq!(see("java.lang.IllegalArgumentException: 25.0.1\n\tat com.example.Shop.price(Shop.java:3)"), None, "another program's error");
        assert_eq!(see("* What went wrong:\n25.0.1"), Some(Trouble::TooNew(25)));
        assert_eq!(see("* What went wrong:\nExecution failed for task ':app:compileDebugKotlin'.\n> 25.0.1"), Some(Trouble::TooNew(25)));
        assert_eq!(see("* What went wrong:\nExecution failed for task ':app:kaptDebugKotlin'.\n> Error while evaluating property 'javacOptions'.\n   > Failed to calculate the value.\n      > 25.0.1"), Some(Trouble::TooNew(25)));
        assert_eq!(see("* What went wrong:\nSomething else.\n\n25.0.1"), None);
        assert_eq!(see("> Unsupported class file major version 69"), Some(Trouble::TooNew(25)));
        assert_eq!(see("> Android Gradle plugin requires Java 17 to run. You are currently using Java 11."), Some(Trouble::TooOld(17)));
        assert_eq!(see("> Task :app:compileDebugKotlin\n1.0.0"), None);
        let all = ["11.0.2", "17.0.12", "25.0.1"].map(j);
        let n = needs("8.6", "8.3.0", "1.9.21");
        let on = |i: usize| Choice { jdk: Some(all[i].clone()), tell: true, ..Default::default() };
        let c = explain(&Trouble::TooNew(25), &n, &all, &on(2));
        assert_eq!((c.warn.as_deref(), c.better.unwrap().major), (Some("Java 25 is too new for Kotlin 1.9.21."), 17));
        let c = explain(&Trouble::TooOld(17), &n, &all, &on(0));
        assert_eq!((c.warn.as_deref(), c.better.unwrap().major), (Some("This project needs Java 17 or newer, but Java 11 was used."), 17));
        let c = explain(&Trouble::TooNew(25), &n, &all, &on(1));
        assert!(c.warn.unwrap().contains("although Java 17.0.12 was chosen") && c.better.is_none() && c.get.is_none());
        let c = explain(&Trouble::TooNew(25), &n, &all[2..], &on(2));
        assert_eq!((c.better, c.get), (None, Some(17)));
        assert!(explain(&Trouble::TooNew(25), &Needs { daemon: Some(25), ..n }, &all, &on(2)).better.is_none());
    }
}
