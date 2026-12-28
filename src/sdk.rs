//! Finds the Android SDK and a JDK, and wraps adb.
use crate::proc::Cmd;
use std::path::{Path, PathBuf};

pub fn home() -> PathBuf { std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_default() }
fn exe(n: &str) -> String { if cfg!(windows) { format!("{n}.exe") } else { n.into() } }

#[derive(Clone, Debug, Default)]
pub struct Tools { pub sdk: Option<PathBuf>, pub jdk: Option<PathBuf> }

#[derive(Clone, Debug, PartialEq)]
pub struct Device { pub serial: String, pub state: String, pub model: String }

pub fn default_sdk() -> PathBuf {
    if cfg!(target_os = "macos") { home().join("Library/Android/sdk") }
    else if cfg!(windows) { home().join("AppData/Local/Android/Sdk") }
    else { home().join("Android/Sdk") }
}

impl Tools {
    pub fn detect(sdk: Option<PathBuf>, jdk: Option<PathBuf>) -> Tools {
        let env = |k| std::env::var_os(k).map(PathBuf::from);
        let is_sdk = |p: &PathBuf| ["platform-tools", "platforms", "cmdline-tools"].iter().any(|d| p.join(d).is_dir());
        let sdk = [sdk, env("ANDROID_HOME"), env("ANDROID_SDK_ROOT"), Some(default_sdk()), Some("/opt/homebrew/share/android-commandlinetools".into())]
            .into_iter().flatten().find(is_sdk);
        let mut jdks: Vec<PathBuf> = [jdk, env("JAVA_HOME")].into_iter().flatten().collect();
        if cfg!(target_os = "macos") {
            if let Ok(o) = Cmd::new("/usr/libexec/java_home", &["-v", "17+"]).output() { jdks.push(o.trim().into()) }
            jdks.push("/Applications/Android Studio.app/Contents/jbr/Contents/Home".into());
            for v in ["openjdk@21", "openjdk@17", "openjdk"] {
                for p in ["/opt/homebrew/opt", "/usr/local/opt"] { jdks.push(Path::new(p).join(v).join("libexec/openjdk.jdk/Contents/Home")) }
            }
        }
        for d in ["/usr/lib/jvm", "C:/Program Files/Java", "C:/Program Files/Eclipse Adoptium"] {
            let mut v: Vec<PathBuf> = std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect();
            v.sort();
            jdks.extend(v.into_iter().rev());
        }
        Tools { sdk, jdk: jdks.into_iter().find(|j| j.join("bin").join(exe("java")).is_file()) }
    }
    fn tool(&self, rel: &str) -> Option<PathBuf> { self.sdk.as_ref().map(|s| s.join(rel)).filter(|p| p.is_file()) }
    pub fn adb(&self) -> Option<PathBuf> { self.tool(&exe("platform-tools/adb")) }
    pub fn emulator(&self) -> Option<PathBuf> { self.tool(&exe("emulator/emulator")) }
    fn cmdline(&self, n: &str) -> Option<PathBuf> {
        let n = if cfg!(windows) { format!("{n}.bat") } else { n.into() };
        self.tool(&format!("cmdline-tools/latest/bin/{n}")).or_else(|| {
            let d = std::fs::read_dir(self.sdk.as_ref()?.join("cmdline-tools")).ok()?;
            d.flatten().map(|e| e.path().join("bin").join(&n)).find(|p| p.is_file())
        })
    }
    pub fn sdkmanager(&self) -> Option<PathBuf> { self.cmdline("sdkmanager") }
    pub fn avdmanager(&self) -> Option<PathBuf> { self.cmdline("avdmanager") }
    /// The newest installed platform's android.jar.
    pub fn android_jar(&self) -> Option<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(self.sdk.as_ref()?.join("platforms")).ok()?.flatten().map(|e| e.path().join("android.jar")).filter(|p| p.is_file()).collect();
        v.sort_by_key(|p| crate::classfile::version_key(&p.parent().unwrap().file_name().unwrap_or_default().to_string_lossy().replace("android-", "")));
        v.pop()
    }
    pub fn env(&self, mut c: Cmd) -> Cmd {
        if let Some(j) = &self.jdk { c = c.env("JAVA_HOME", j.display()) }
        if let Some(s) = &self.sdk { c = c.env("ANDROID_HOME", s.display()).env("ANDROID_SDK_ROOT", s.display()) }
        c
    }
}

/// A long-term JDK that every current Gradle runs on: 21, else 17, else 25.
pub fn gradle_jdk() -> Option<PathBuf> {
    let mut v: Vec<PathBuf> = vec![];
    if let Some(j) = std::env::var_os("JAVA_HOME") { v.push(j.into()) }
    for d in ["/Library/Java/JavaVirtualMachines".into(), home().join("Library/Java/JavaVirtualMachines"), home().join(".sdkman/candidates/java"), home().join(".jdks"), "/usr/lib/jvm".into(), "/opt/homebrew/opt".into(), "C:/Program Files/Java".into(), "C:/Program Files/Eclipse Adoptium".into(), PathBuf::from("/Applications")] {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() { let p = e.path(); v.extend([p.join("Contents/Home"), p.join("Contents/jbr/Contents/Home"), p.join("libexec/openjdk.jdk/Contents/Home"), p]) }
    }
    let major = |p: &PathBuf| std::fs::read_to_string(p.join("release")).ok().and_then(|s| s.lines().find_map(|l| l.strip_prefix("JAVA_VERSION=\"")?.split(['.', '"', '-', '+']).next()?.parse::<u32>().ok()));
    let v: Vec<(u32, PathBuf)> = v.into_iter().filter(|p| p.join("bin").join(exe("javac")).is_file()).filter_map(|p| Some((major(&p)?, p))).collect();
    [21, 17, 25].iter().find_map(|n| v.iter().find(|x| x.0 == *n).map(|x| x.1.clone()))
}
pub fn adb(adb: &Path, serial: &str, args: &[&str]) -> Cmd {
    let mut a = vec!["-s", serial];
    a.extend(args);
    Cmd::new(adb, &a)
}

pub fn parse_devices(s: &str) -> Vec<Device> {
    s.lines().skip_while(|l| !l.starts_with("List of devices")).skip(1).filter_map(|l| {
        let mut w = l.split_whitespace();
        let (serial, state) = (w.next()?.to_string(), w.next()?.to_string());
        let model = w.find_map(|x| x.strip_prefix("model:")).unwrap_or("").replace('_', " ");
        Some(Device { serial, state, model })
    }).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Package { pub path: String, pub version: String, pub desc: String, pub installed: bool }

pub fn parse_packages(s: &str) -> Vec<Package> {
    let (mut out, mut section): (Vec<Package>, u8) = (vec![], 0);
    for l in s.lines() {
        if l.starts_with("Installed packages") { section = 1; continue }
        if l.starts_with("Available Packages") { section = 2; continue }
        if l.starts_with("Available Updates") { section = 3; continue }
        let c: Vec<&str> = l.split('|').map(str::trim).collect();
        if c.len() < 3 || section == 0 || section == 3 || c[0] == "Path" || c[0].starts_with("---") { continue }
        if out.iter().any(|p| p.path == c[0]) { continue }
        out.push(Package { path: c[0].into(), version: c[1].into(), desc: c[2].into(), installed: section == 1 });
    }
    out
}

/// Shell script that fetches Google's command-line tools into `sdk`.
pub fn bootstrap_script(sdk: &Path) -> String {
    let os = if cfg!(target_os = "macos") { "mac" } else { "linux" };
    let q = sdk.display().to_string().replace('\'', "'\\''");
    format!(r#"set -e
base=https://dl.google.com/android/repository
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
echo "Looking up the current command-line tools..."
curl -fsSL $base/repository2-3.xml -o "$tmp/repo.xml"
zip=$(grep -oE 'commandlinetools-{os}-[0-9]+_latest\.zip' "$tmp/repo.xml" | sort -t- -k3 -n | tail -1)
[ -n "$zip" ] || {{ echo "Could not find a download for this system."; exit 1; }}
echo "Downloading $zip..."
curl -fSL $base/$zip -o "$tmp/tools.zip"
unzip -q "$tmp/tools.zip" -d "$tmp"
mkdir -p '{q}/cmdline-tools'
[ ! -e '{q}/cmdline-tools/latest' ] || {{ echo "Command-line tools are already installed."; exit 0; }}
mv "$tmp/cmdline-tools" '{q}/cmdline-tools/latest'
echo "Installed to {q}""#)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn devices() {
        let d = parse_devices("* daemon started\nList of devices attached\nemulator-5554 device product:x model:Pixel_8 device:y\nABC unauthorized usb:1\n\n");
        assert_eq!(d.len(), 2);
        assert_eq!((d[0].model.as_str(), d[1].state.as_str()), ("Pixel 8", "unauthorized"));
    }
    #[test] fn packages() {
        let p = parse_packages("Installed packages:\n  Path | Version | Description | Location\n  ------- | --- | --- | ---\n  emulator | 37 | Android Emulator | emulator\n\nAvailable Packages:\n  Path | Version | Description\n  emulator | 38 | Android Emulator\n  ndk;1 | 1 | NDK\n");
        assert_eq!(p.len(), 2);
        assert!(p[0].installed && !p[1].installed);
    }
}
