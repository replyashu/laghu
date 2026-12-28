//! APK contents by size, with dex method counts.
use std::io::Read;
use std::path::{Path, PathBuf};

pub struct Report { pub path: PathBuf, pub total: u64, pub groups: Vec<(String, u64)>, pub files: Vec<(String, u64, u64)>, pub methods: u32, pub dex: u32 }

pub fn analyze(path: &Path) -> Result<Report, String> {
    let e = |x: &dyn std::fmt::Display| format!("{}: {x}", path.display());
    let f = std::fs::File::open(path).map_err(|x| e(&x))?;
    let total = f.metadata().map_err(|x| e(&x))?.len();
    let mut z = zip::ZipArchive::new(f).map_err(|x| e(&x))?;
    let mut r = Report { path: path.into(), total, groups: vec![], files: vec![], methods: 0, dex: 0 };
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|x| e(&x))?;
        let (name, packed) = (f.name().to_string(), f.compressed_size());
        let group = if name.ends_with(".dex") { "Code (dex)".to_string() } else { match name.split_once('/') { Some((d, _)) => format!("{d}/"), None => name.clone() } };
        match r.groups.iter_mut().find(|g| g.0 == group) { Some(g) => g.1 += packed, None => r.groups.push((group, packed)) }
        if name.ends_with(".dex") {
            // method_ids_size sits at offset 0x58 of the dex header.
            let mut h = [0u8; 0x5c];
            if f.read_exact(&mut h).is_ok() && &h[..4] == b"dex\n" { r.dex += 1; r.methods += u32::from_le_bytes(h[0x58..0x5c].try_into().unwrap()); }
        }
        r.files.push((name, packed, f.size()));
    }
    r.groups.sort_by_key(|g| std::cmp::Reverse(g.1));
    r.files.sort_by_key(|g| std::cmp::Reverse(g.1));
    Ok(r)
}

pub fn size(n: u64) -> String {
    match n { 0..1024 => format!("{n} B"), 1024..1_048_576 => format!("{:.1} KB", n as f64 / 1024.0), _ => format!("{:.2} MB", n as f64 / 1_048_576.0) }
}
