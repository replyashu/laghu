//! Release signing. Passwords reach the tools through their environment only: never an argument, a log line or a saved file.
use crate::{proc::Cmd, sdk::Tools};
use std::path::{Path, PathBuf};

pub struct Key { pub store: PathBuf, pub pass: String, pub alias: String, pub key_pass: String }

fn tool(t: &Tools, n: &str) -> Result<PathBuf, String> { t.jdk.as_ref().map(|j| j.join("bin").join(if cfg!(windows) { format!("{n}.exe") } else { n.into() })).filter(|p| p.is_file()).ok_or(format!("{n} was not found. Set a JDK in the SDK panel.")) }
/// A tool from the newest installed build-tools.
fn build_tool(t: &Tools, n: &str) -> Result<PathBuf, String> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(t.sdk.clone().unwrap_or_default().join("build-tools")).into_iter().flatten().flatten().map(|e| e.path())
        .filter_map(|d| [n.to_string(), format!("{n}.exe"), format!("{n}.bat")].iter().map(|n| d.join(n)).find(|p| p.is_file())).collect();
    v.sort_by_key(|p| crate::classfile::version_key(&p.parent().unwrap().file_name().unwrap_or_default().to_string_lossy()));
    v.pop().ok_or(format!("{n} was not found. Install build-tools from the SDK panel."))
}
fn s(p: &Path) -> String { p.display().to_string() }
/// keytool explains itself on the last line, after its own exception name.
fn tidy(e: String) -> String {
    let l = e.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("at ") && !l.starts_with("Warning")).find(|l| l.contains("rror") || l.contains("xception")).or(e.lines().next()).unwrap_or("It failed without a message.");
    if l.contains("password was incorrect") || l.contains("password verification failed") { return "That password does not open this keystore.".into() }
    if l.contains("not ASCII") { return "This Java only takes passwords made of plain letters, digits and signs. Use such a password, or install Java 25.".into() }
    l.trim_start_matches("keytool error: ").trim_start_matches("jarsigner error: ").trim_start_matches("java.lang.Exception: ").into()
}
/// Java before 25 or so only takes plain ASCII passwords, so any other password gets the newest JDK.
fn suited(t: &Tools, pass: &str) -> Tools {
    let new = if pass.is_ascii() { None } else { crate::jdk::installed().pop().filter(|j| j.major >= 25) };
    Tools { jdk: new.map(|j| j.home).or(t.jdk.clone()), ..t.clone() }
}
fn escape(v: &str) -> String { v.trim().chars().flat_map(|c| if ",+\"\\<>;=#".contains(c) { vec!['\\', c] } else { vec![c] }).collect() }

pub fn create(t: &Tools, k: &Key, name: &str, org: &str) -> Result<(), String> {
    let t = &suited(t, &k.pass);
    if k.store.exists() { return Err("A file with that name already exists. Pick another name, so no key is lost.".into()) }
    if k.pass.chars().count() < 6 { return Err("Use at least 6 characters in the password.".into()) }
    if k.alias.trim().is_empty() || name.trim().is_empty() { return Err("Enter a key name and your name.".into()) }
    let org = if org.trim().is_empty() { String::new() } else { format!(", O={}", escape(org)) };
    Cmd::new(tool(t, "keytool")?, &["-J-Duser.language=en", "-genkeypair", "-keystore", &s(&k.store), "-storetype", "PKCS12", "-alias", k.alias.trim(), "-keyalg", "RSA", "-keysize", "2048", "-validity", "10000", "-dname", &format!("CN={}{org}", escape(name)), "-storepass:env", "LAGHU_STORE"])
        .env("LAGHU_STORE", &k.pass).output().map(|_| ()).map_err(tidy)
}
/// Names of the private keys in a keystore. Also proves the password is right.
pub fn aliases(t: &Tools, store: &Path, pass: &str) -> Result<Vec<String>, String> {
    let t = &suited(t, pass);
    if !store.is_file() { return Err("Choose a keystore file.".into()) }
    if pass.is_empty() { return Err("Enter the keystore password.".into()) }
    let o = Cmd::new(tool(t, "keytool")?, &["-J-Duser.language=en", "-list", "-keystore", &s(store), "-storepass:env", "LAGHU_STORE"]).env("LAGHU_STORE", pass).output().map_err(tidy)?;
    let v: Vec<String> = o.lines().filter(|l| l.contains("PrivateKeyEntry")).filter_map(|l| l.split(", ").next()).map(String::from).collect();
    if v.is_empty() { Err("This keystore holds no signing key.".into()) } else { Ok(v) }
}
/// Signs `input` into `out`, checks the result, and returns the signer's SHA-256 fingerprint.
pub fn apk(t: &Tools, k: &Key, input: &Path, out: &Path) -> Result<String, String> {
    let t = &suited(t, &format!("{}{}", k.pass, k.key_pass));
    let signer = build_tool(t, "apksigner")?;
    std::fs::create_dir_all(out.parent().unwrap()).map_err(|e| e.to_string())?;
    let mid = out.with_extension("aligned");
    let r = (|| {
        Cmd::new(build_tool(t, "zipalign")?, &["-f", "-P", "16", "4", &s(input), &s(&mid)]).output()?;
        t.env(Cmd::new(&signer, &["sign", "--ks", &s(&k.store), "--ks-key-alias", &k.alias, "--ks-pass", "env:LAGHU_STORE", "--key-pass", "env:LAGHU_KEY", "--v4-signing-enabled", "false", "--out", &s(out), &s(&mid)]))
            .env("LAGHU_STORE", &k.pass).env("LAGHU_KEY", if k.key_pass.is_empty() { &k.pass } else { &k.key_pass }).output().map_err(tidy)?;
        t.env(Cmd::new(&signer, &["verify", "--print-certs", &s(out)])).output()
    })();
    let _ = std::fs::remove_file(mid);
    Ok(r?.lines().find_map(|l| l.split("SHA-256 digest: ").nth(1)).unwrap_or_default().into())
}
pub fn bundle(t: &Tools, k: &Key, input: &Path, out: &Path) -> Result<String, String> {
    let t = &suited(t, &format!("{}{}", k.pass, k.key_pass));
    let z = zip::ZipArchive::new(std::fs::File::open(input).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    if z.file_names().any(|n| n.starts_with("META-INF/") && (n.ends_with(".RSA") || n.ends_with(".EC") || n.ends_with(".DSA"))) { return Err("Gradle already signed this bundle with the key set in the project's build file. Remove signingConfig there to use another key.".into()) }
    std::fs::create_dir_all(out.parent().unwrap()).map_err(|e| e.to_string())?;
    let j = tool(t, "jarsigner")?;
    Cmd::new(&j, &["-J-Duser.language=en", "-keystore", &s(&k.store), "-storepass:env", "LAGHU_STORE", "-keypass:env", "LAGHU_KEY", "-sigalg", "SHA256withRSA", "-digestalg", "SHA-256", "-signedjar", &s(out), &s(input), &k.alias])
        .env("LAGHU_STORE", &k.pass).env("LAGHU_KEY", if k.key_pass.is_empty() { &k.pass } else { &k.key_pass }).output().map_err(tidy)?;
    let o = Cmd::new(&j, &["-J-Duser.language=en", "-verify", &s(out)]).output().map_err(tidy)?;
    if o.contains("jar verified") { Ok(String::new()) } else { let _ = std::fs::remove_file(out); Err("The signed bundle did not pass its check, so it was removed.".into()) }
}
pub fn built_bundle(module: &Path, variant: &str) -> Option<PathBuf> { std::fs::read_dir(module.join("build/outputs/bundle").join(variant)).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "aab")) }

#[cfg(test)]
mod tests {
    use super::*;
    /// Makes a throwaway key and signs a small bundle, and an APK too where LAGHU_APK names one.
    #[test] fn makes_a_key_and_signs() {
        let t = Tools::detect(None, None);
        if t.jdk.is_none() { eprintln!("no JDK, skipped"); return }
        let d = std::env::temp_dir().join(format!("laghu-sign-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let k = Key { store: d.join("my key.jks"), pass: "p ä$s'w\"ord".into(), alias: "upload".into(), key_pass: String::new() };
        create(&t, &k, "Ada, \"L\" + Co", "A=B").unwrap();
        assert!(create(&t, &k, "Ada", "").unwrap_err().contains("already exists"));
        assert_eq!(aliases(&t, &k.store, &k.pass).unwrap(), ["upload"]);
        assert_eq!(aliases(&t, &k.store, "wrong one").unwrap_err(), "That password does not open this keystore.");
        let aab = d.join("a.aab");
        let mut z = zip::ZipWriter::new(std::fs::File::create(&aab).unwrap());
        z.start_file("base/x.txt", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut z, b"hi").unwrap();
        z.finish().unwrap();
        bundle(&t, &k, &aab, &d.join("out/s.aab")).unwrap();
        assert!(bundle(&t, &k, &d.join("out/s.aab"), &d.join("out/t.aab")).unwrap_err().contains("already signed"));
        if let Ok(a) = std::env::var("LAGHU_APK") {
            let sum = apk(&t, &k, Path::new(&a), &d.join("out/s.apk")).unwrap();
            assert_eq!(sum.len(), 64);
            assert!(!d.join("out/s.aligned").exists());
            if let Ok(to) = std::env::var("LAGHU_OUT") { std::fs::copy(d.join("out/s.apk"), to).unwrap(); }
        }
        std::fs::remove_dir_all(d).unwrap();
    }
}
