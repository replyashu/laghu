#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod apk;
mod app;
mod carets;
mod classfile;
mod complete;
mod debug;
mod deps;
mod design;
mod editor;
mod fold;
mod format;
mod git;
mod inspect;
mod jdk;
mod layout;
mod logcat;
mod lsp;
mod panels;
mod preview;
mod proc;
mod profile;
mod res;
mod vector;
mod project;
mod sdk;
mod sign;
mod syntax;
mod templates;
mod testing;
#[cfg(unix)]
mod term;

use std::path::{Path, PathBuf};

const HELP: &str = "Laghu, a small Android IDE

  laghu [PROJECT]                       open the window
  laghu new DIR NAME PACKAGE [KIND]     create a project (KIND: compose, kotlin, java)
  laghu doctor [PROJECT]                show the SDK and JDKs that were found, and the JDK a project gets";

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--help" | "-h") => { println!("{HELP}"); return Ok(()) }
        Some("--version") => { println!("Laghu {}", env!("CARGO_PKG_VERSION")); return Ok(()) }
        Some("doctor") => {
            let t = sdk::Tools::detect(None, None);
            let s = |p: Option<PathBuf>| p.map_or("not found".to_string(), |p| p.display().to_string());
            println!("SDK       {}\nJDK       {}\nadb       {}\nemulator  {}\nplatform  {}", s(t.sdk.clone()), s(t.jdk.clone()), s(t.adb()), s(t.emulator()), s(t.android_jar()));
            let all = jdk::installed();
            for j in &all { println!("Java      {:<10} {}", j.version, j.home.display()) }
            if let Some(p) = args.get(1).map(PathBuf::from) {
                let n = jdk::Needs::read(&p, &jdk::gradle_home());
                let c = jdk::choose(&n, &all, None, None);
                let o = |v: &Option<String>| v.clone().unwrap_or("unknown".into());
                println!("\nGradle {}, Android Gradle plugin {}, Kotlin {}", o(&n.gradle), o(&n.agp), o(&n.kotlin));
                println!("Uses Java {}, because {}", c.jdk.map_or("none".into(), |j| format!("{} from {}", j.version, j.home.display())), c.why);
                if let Some(w) = c.warn { println!("{w}") }
            }
            return Ok(());
        }
        Some("new") => {
            let [_, dir, name, pkg, rest @ ..] = &args[..] else { eprintln!("{HELP}"); std::process::exit(2) };
            let kind = match rest.first().map(String::as_str) { None | Some("compose") => templates::Template::Compose, Some("kotlin") => templates::Template::KotlinViews, Some("java") => templates::Template::JavaViews, _ => { eprintln!("{HELP}"); std::process::exit(2) } };
            if let Err(e) = templates::create(Path::new(dir), name, pkg, kind, sdk::Tools::detect(None, None).sdk.as_deref()) { eprintln!("{e}"); std::process::exit(1) }
            println!("Created {dir}");
            return Ok(());
        }
        _ => {}
    }
    let open = args.first().map(PathBuf::from).and_then(|p| p.canonicalize().ok()).filter(|p| p.is_dir());
    let opts = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default().with_title("Laghu").with_app_id("laghu").with_inner_size([1360.0, 860.0]).with_min_inner_size([760.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native("Laghu", opts, Box::new(move |cc| Ok(Box::new(app::App::new(&cc.egui_ctx, open)))))
}
