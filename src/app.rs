//! Application state, background work and the main window.
use crate::classfile::Library;
use crate::debug::{self, Break, Ev, Frame, Req, Session, Step, Target, Var};
use crate::editor::{Buffer, Marks, NEXT, Theme};
use crate::syntax::Lang;
use crate::proc::{Cmd, Console, Event, Job, JobId};
use crate::project::{self, Hit, Index, Module, Problem, Symbol};
use crate::sdk::{self, Device, Package, Tools};
use crate::templates::Template;
use crate::lsp::{self, Ask, J, Out};
use crate::inspect::{self, At};
use crate::design::{self, Edit};
use crate::git::{self, Commit, Git, Keep};
use crate::{apk, deps, jdk, layout, logcat, preview, profile, res, sign, testing, vector};
use eframe::egui::{self, Color32, Key, KeyboardShortcut as Sc, Modifiers as M, RichText};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub enum Msg {
    Proc(Event), Index(PathBuf, Index), Library(Library), Devices(Vec<Device>), Pids(String, Vec<u32>), Avds(Vec<String>),
    Search(u64, Vec<Hit>), Packages(Result<Vec<Package>, String>), Git(PathBuf, Option<Git>), Diff(String, String), Note(String, bool), Apk(Result<apk::Report, String>), Debug(u64, Ev), Signed(Result<(PathBuf, String), String>), Lsp(&'static str, u64, Option<J>),
    Inspect(u64, Result<Got, String>), Latest(String, Result<String, String>), History(u64, Vec<Commit>), Commit(String, String), Preview(u64, Result<([usize; 2], Vec<u8>), String>),
    Cpu(u64, Result<profile::Cpu, String>), Heap(u64, Result<profile::Heap, String>),
}

/// What a running process is for, and what follows if it succeeds.
pub enum Work {
    Build(After), Install { serial: String, app: String, debug: bool }, Launch,
    Logcat(String), #[cfg_attr(unix, allow(dead_code))] Terminal, Sdk { refresh: bool }, Emulator, Profile,
}
#[derive(Clone)]
pub enum After { Nothing, Tests { run: testing::Run, since: std::time::SystemTime }, Preview { module: Module, variant: String, serial: String, method: String, provider: Option<String> }, Run { module: Module, variant: String, serial: String, debug: bool }, Apk { module: Module, variant: String }, Sign { module: Module, variant: String, bundle: bool, key: Arc<sign::Key> } }

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pane { Build, Problems, Logcat, Terminal, Devices, Sdk, Search, Apk, Diff, History, Tests, Resources, Debug, Profile, Inspect }
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side { Files, Structure, Git }

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Kind { #[default] Strings, Pictures, Colors }
/// The Resources panel. `draft` is a string being typed: key, language, text.
#[derive(Default)]
pub struct Resources {
    pub latest: HashMap<String, Option<Result<String, String>>>,
    pub kind: Kind, pub table: res::Table, pub draft: Option<(String, usize, String)>, pub filter: String, pub missing: bool, pub key: String, pub value: String, pub lang: String,
    pub pictures: HashMap<PathBuf, Option<egui::TextureHandle>>,
}
/// The last test run and what came of it.
#[derive(Default)]
pub struct Tests { pub run: Option<testing::Run>, pub cases: Vec<testing::Case>, pub open: Option<usize>, pub failed: bool }
/// The Git history: whose it is (a file, or the project), the filter, and the commit that is open.
#[derive(Default)]
pub struct History { pub file: Option<PathBuf>, pub commits: Vec<Commit>, pub filter: String, pub open: String, pub detail: String, pub turn: u64 }

pub struct Project { pub root: PathBuf, pub modules: Vec<Module>, pub index: Index, pub indexing: bool, pub git: Option<Git> }

#[derive(Default)]
pub struct Config { pub recents: Vec<PathBuf>, pub sdk: Option<PathBuf>, pub jdk: Option<PathBuf>, pub light: bool, pub size: f32, pub keystore: Option<PathBuf>, pub key_alias: String,
    /// Projects the person turned code analysis on for. It runs the project's Gradle build, so it is never on by itself.
    pub analyze: Vec<PathBuf>,
    /// The JDK picked for single projects.
    pub java_for: HashMap<PathBuf, PathBuf> }

impl Config {
    fn path() -> PathBuf {
        // Tests must not touch the person's own settings.
        if cfg!(test) && let Some(d) = std::env::var_os("LAGHU_HOME") { return PathBuf::from(d).join("settings.conf") }
        if cfg!(test) { return std::env::temp_dir().join(format!("laghu-settings-{}/settings.conf", std::process::id())) }
        let base = if cfg!(target_os = "macos") { sdk::home().join("Library/Application Support") } else { std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or(sdk::home().join(".config")) };
        base.join("laghu/settings.conf")
    }
    /// The settings folder from when this program was called FerroStudio.
    pub fn old_dir() -> PathBuf {
        let d = Self::dir();
        if cfg!(test) { d.join("before") } else { d.with_file_name("ferrostudio") }
    }
    /// Takes over settings and breakpoints from the old folder on the first start, and leaves that folder as it is.
    fn take_over(old: &Path, new: &Path) {
        if new.join("settings.conf").exists() || !old.join("settings.conf").is_file() { return }
        let _ = std::fs::create_dir_all(new.join("breakpoints"));
        for f in std::fs::read_dir(old.join("breakpoints")).into_iter().flatten().flatten() {
            let to = new.join("breakpoints").join(f.file_name());
            if !to.exists() { let _ = std::fs::copy(f.path(), to); }
        }
        // Last, because this file marks the move as done.
        let _ = std::fs::copy(old.join("settings.conf"), new.join("settings.conf"));
    }
    pub fn dir() -> PathBuf { Self::path().parent().unwrap().into() }
    fn load() -> Config {
        Self::take_over(&Self::old_dir(), &Self::dir());
        let mut c = Config { size: 13.0, ..Default::default() };
        for l in std::fs::read_to_string(Self::path()).unwrap_or_default().lines() {
            let Some((k, v)) = l.split_once('=') else { continue };
            match k { "recent" => c.recents.push(v.into()), "sdk" => c.sdk = Some(v.into()), "jdk" => c.jdk = Some(v.into()), "analyze" => c.analyze.push(v.into()), "java_for" => { if let Some((r, j)) = v.split_once('\t') { c.java_for.insert(r.into(), j.into()); } } "keystore" => c.keystore = Some(v.into()), "key_alias" => c.key_alias = v.into(), "light" => c.light = v == "true", "size" => c.size = v.parse::<f32>().unwrap_or(13.0).clamp(9.0, 28.0), _ => {} }
        }
        c
    }
    pub fn save(&self) {
        let mut s = format!("light={}\nsize={}\n", self.light, self.size);
        if let Some(p) = &self.sdk { s += &format!("sdk={}\n", p.display()) }
        if let Some(p) = &self.jdk { s += &format!("jdk={}\n", p.display()) }
        for r in &self.analyze { s += &format!("analyze={}\n", r.display()) }
        for (r, j) in &self.java_for { s += &format!("java_for={}\t{}\n", r.display(), j.display()) }
        // Where the signing key is, but never its password.
        if let Some(p) = &self.keystore { s += &format!("keystore={}\nkey_alias={}\n", p.display(), self.key_alias) }
        for r in self.recents.iter().take(10) { s += &format!("recent={}\n", r.display()) }
        let p = Self::path();
        let _ = std::fs::create_dir_all(p.parent().unwrap()).and_then(|_| std::fs::write(p, s));
    }
}

pub enum Dialog {
    NewProject { name: String, pkg: String, parent: PathBuf, kind: Template, error: String },
    NewFile { dir: PathBuf, name: String, folder: bool, error: String },
    Rename { path: PathBuf, name: String, error: String },
    Delete(PathBuf),
    CloseBuffer(usize),
    Quit,
    OpenProject(PathBuf),
    Replace,
    RenameSymbol { name: String, path: PathBuf, at: usize },
    Fixes(Vec<J>),
    /// A text file of the running app: path, text as edited, text as read.
    AppFile { path: String, text: String, was: String },
    /// One value of a table: its statement up to the value, the rest of it, and the new value.
    Cell { column: String, head: String, tail: String, value: String, null: bool },
    DeleteString(String),
    /// The libraries of a module: its build file, what is being added, and the newest versions that were found.
    Libraries { file: PathBuf, conf: String, add: String, error: String },
    Permissions { file: PathBuf, filter: String, error: String },
    NewActivity { dir: PathBuf, name: String, ui: deps::Ui, java: bool, error: String },
    /// An SVG file on its way into the project: what it holds, what is lost, name, size in dp, and its picture.
    Vector { v: vector::Vector, left: Vec<&'static str>, name: String, size: [f32; 2], picture: egui::TextureHandle, error: String },
    NewBranch { name: String, from: Option<Commit>, error: String },
    /// A Git command that is worth a second look.
    GitAsk { title: String, detail: String, go: String, steps: Vec<Vec<String>>, done: String },
    /// Something that changes the device, shown once more before it happens.
    Confirm { title: String, detail: String, go: String, act: Change },
    /// Edits to look over: file, text before, text after.
    Edits { title: String, files: Vec<(PathBuf, String, String)>, error: String },
    Servers,
    Sign { variant: String, bundle: bool, store: PathBuf, alias: String, pass: String, key_pass: String, error: String },
    NewKey { store: PathBuf, alias: String, name: String, org: String, pass: String, again: String, error: String },
}

#[derive(PartialEq, Clone, Copy)]
pub enum Pal { Files, Symbols, Line }
pub struct Palette { pub mode: Pal, pub query: String, pub sel: usize, pub rows: Vec<(String, String, PathBuf, usize)>, pub fresh: bool }

#[derive(Default)]
pub struct Find { pub open: bool, pub query: String, pub with: String, pub case: bool, pub focus: bool }
#[derive(Default)]
pub struct Search { pub query: String, pub with: String, pub case: bool, pub word: bool, pub regex: bool, pub hits: Vec<Hit>, pub turn: u64, pub busy: bool, pub focus: bool, pub error: String }
pub struct Log { pub all: VecDeque<logcat::Entry>, pub view: Vec<usize>, pub min: usize, pub text: String, pub mine: bool, pub pids: Vec<u32>, pub follow: bool, pub key: String, pub partial: String }

#[derive(Default)]
struct Poll { adb: Option<PathBuf>, serial: String, app: String }

#[derive(Default)]
pub struct Debug {
    pub on: Option<Session>, turn: u64, pub attached: bool, pub status: String, target: Option<(String, String)>,
    pub breaks: HashMap<PathBuf, BTreeSet<usize>>, live: HashSet<(PathBuf, usize)>, pub crashes: bool,
    pub paused: bool, pub threads: Vec<(u64, String)>, pub thread: u64, pub frames: Vec<Frame>, pub frame: usize, exec: Option<(PathBuf, usize)>,
    pub vars: Vec<Var>, pub kids: HashMap<u64, Vec<Var>>, pub open: HashSet<String>, pub watches: Vec<String>, pub seen: Vec<(String, Result<Var, String>)>, pub watch_input: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Prof { #[default] Live, Cpu, Memory }
#[derive(Default)]
pub struct Profiler {
    pub view: Prof, pub live: profile::Live, pub app: String, pub serial: String, out: Console, pub busy: String, turn: u64,
    pub cpu: Option<profile::Cpu>, pub thread: usize, pub zoom: Vec<usize>, pub heap: Option<profile::Heap>, pub dump: Option<PathBuf>, pub filter: String, pub sort: u8,
}
/// A change to the running app's data.
#[derive(Clone)]
pub enum Change { Sql(String), Write(String, Vec<u8>), Delete(String) }
/// What a look into the app brought back.
pub enum Got { Screen(inspect::Shot), Files(String, Vec<inspect::Entry>), Text(String, String), Saved(String), Dbs(Vec<String>), Db(inspect::Db, Option<(String, inspect::Rows)>), Rows(inspect::Db, String, inspect::Rows), Failed(inspect::Db, String), Changed(String) }
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Look { #[default] Layout, Files, Data }
#[derive(Default)]
pub struct Inspector {
    pub look: Look, pub busy: bool, turn: u64, pub at: Option<At>,
    pub shot: Option<egui::TextureHandle>, pub size: [usize; 2], pub root: Option<inspect::View>, pub sel: Vec<usize>, pub show_sel: bool,
    pub dir: String, pub files: Option<Vec<inspect::Entry>>,
    pub dbs: Option<Vec<String>>, pub db: Option<inspect::Db>, pub table: String, pub page: usize, pub rows: inspect::Rows, pub sql: String,
}
pub const PAGE: usize = 200;
/// The visual layout editor: what is being dragged, and an attribute that is being typed.
#[derive(Default)]
pub struct Designer { pub on: bool, grab: Option<layout::Grab>, draft: Option<(PathBuf, usize, String, String)> }
/// The Compose preview beside a Kotlin file.
#[derive(Default)]
pub struct Shown { turn: u64, pub busy: bool, pub method: String, pub picture: Option<egui::TextureHandle>, pub error: String, pub on: String, key: (PathBuf, usize, u64), found: Vec<preview::Preview> }
pub struct App {
    pub res: Resources, pub tests: Tests, pub history: History, pub shown: Shown, pub designer: Designer,
    pub insp: Inspector,
    pub prof: Profiler,
    #[cfg(unix)] pub terms: Vec<crate::term::Term>, #[cfg(unix)] pub term_tab: usize, pub term_focus: bool,
    pub lsp: HashMap<&'static str, lsp::Server>, lsp_turn: u64,
    pub dbg: Debug,
    pub ctx: egui::Context, pub tx: Sender<Msg>, rx: Receiver<Msg>, ptx: Sender<Event>, poll: Arc<Mutex<Poll>>,
    pub cfg: Config, pub tools: Tools, pub lib: Library, pub lib_ready: bool,
    pub project: Option<Project>, pub buffers: Vec<Buffer>, pub active: usize,
    pub side: Side, pub pane: Option<Pane>, pub module: String, pub variant: String, pub serial: String,
    pub devices: Vec<Device>, pub avds: Vec<String>, pub packages: Result<Vec<Package>, String>, pub packages_busy: bool, pub sdk_filter: String,
    pub jobs: HashMap<JobId, (Work, Job)>, next_job: JobId,
    pub build: Console, pub build_label: String, build_start: Instant, pub problems: Vec<Problem>,
    /// The Java for the open project, the installed ones, and what the last build said about it.
    pub java: jdk::Choice, java_args: Vec<String>, pub jdks: Vec<jdk::Jdk>, pub java_trouble: Option<jdk::Choice>, java_watch: jdk::Watch,
    pub term: Console, pub term_input: String, #[cfg_attr(unix, allow(dead_code))] pub term_past: Vec<String>, pub sdk_out: Console, pub sdk_input: String,
    pub log: Log, pub search: Search, pub find: Find, pub palette: Option<Palette>, pub dialog: Option<Dialog>,
    pub open_dirs: HashSet<PathBuf>, pub dirs: HashMap<PathBuf, Vec<(PathBuf, bool)>>,
    pub apk: Option<apk::Report>, pub diff: (String, String), pub commit_msg: String, pub commit_pick: HashSet<String>,
    pub note: Option<(String, bool, Instant)>, last_check: Instant, pub preview: bool, pub preview_size: usize, pub avd_form: (String, String),
    quitting: bool, back: Vec<(PathBuf, usize)>, title: String,
}

pub const ACCENT: Color32 = Color32::from_rgb(0xd0, 0x67, 0x3f);

pub fn cmd(k: Key) -> Sc { Sc::new(M::COMMAND, k) }
pub fn cmd_shift(k: Key) -> Sc { Sc::new(M::COMMAND.plus(M::SHIFT), k) }

impl App {
    pub fn new(ctx: &egui::Context, open: Option<PathBuf>) -> App {
        let (tx, rx) = channel();
        let (ptx, prx) = channel::<Event>();
        let t = tx.clone();
        std::thread::spawn(move || for e in prx { if t.send(Msg::Proc(e)).is_err() { break } });
        let cfg = Config::load();
        let tools = Tools::detect(cfg.sdk.clone(), cfg.jdk.clone());
        let poll = Arc::new(Mutex::new(Poll { adb: tools.adb(), ..Default::default() }));
        let mut a = App { res: Resources::default(), tests: Tests::default(), history: History::default(), shown: Shown::default(), designer: Designer::default(), insp: Inspector::default(), prof: Profiler::default(), #[cfg(unix)] terms: vec![], #[cfg(unix)] term_tab: 0, term_focus: false, dbg: Debug::default(), lsp: HashMap::new(), lsp_turn: 0,
            ctx: ctx.clone(), tx, rx, ptx, poll, cfg, tools, lib: Library::default(), lib_ready: false, project: None, buffers: vec![], active: 0,
            side: Side::Files, pane: Some(Pane::Build), module: String::new(), variant: "debug".into(), serial: String::new(), devices: vec![], avds: vec![], packages: Ok(vec![]), packages_busy: false, sdk_filter: String::new(),
            jobs: HashMap::new(), next_job: 1, build: Console::default(), build_label: String::new(), build_start: Instant::now(), problems: vec![], java: Default::default(), java_args: vec![], jdks: vec![], java_trouble: None, java_watch: Default::default(),
            term: Console::default(), term_input: String::new(), term_past: vec![], sdk_out: Console::default(), sdk_input: String::new(),
            log: Log { all: VecDeque::new(), view: vec![], min: 0, text: String::new(), mine: true, pids: vec![], follow: true, key: String::new(), partial: String::new() },
            search: Search::default(), find: Find::default(), palette: None, dialog: None, open_dirs: HashSet::new(), dirs: HashMap::new(), apk: None, diff: Default::default(), commit_msg: String::new(), commit_pick: HashSet::new(),
            note: None, last_check: Instant::now(), preview: true, preview_size: 0, avd_form: ("Phone".into(), String::new()), quitting: false, back: vec![], title: String::new(),
        };
        a.style();
        a.start_polling();
        a.load_library();
        a.refresh_avds();
        if let Some(p) = open { a.open_project(p) }
        a
    }

    pub fn style(&self) {
        let dark = !self.cfg.light;
        self.ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
        let g = |d: u8, l: u8| Color32::from_rgb(if dark { d } else { l }, if dark { d + 2 } else { l }, if dark { d + 3 } else { l - 2 });
        self.ctx.all_styles_mut(|s| {
            let v = &mut s.visuals;
            v.panel_fill = g(0x24, 0xf3);
            v.window_fill = g(0x2a, 0xfc);
            v.extreme_bg_color = g(0x1b, 0xfd);
            v.faint_bg_color = g(0x29, 0xec);
            v.selection.bg_fill = if dark { Color32::from_rgb(0x5a, 0x37, 0x28) } else { Color32::from_rgb(0xf4, 0xd3, 0xc4) };
            v.selection.stroke.color = if dark { Color32::from_rgb(0xff, 0xe6, 0xda) } else { Color32::from_rgb(0x5c, 0x22, 0x0b) };
            v.hyperlink_color = ACCENT;
            v.widgets.noninteractive.fg_stroke.color = if dark { Color32::from_rgb(0xc9, 0xce, 0xd0) } else { Color32::from_rgb(0x2b, 0x30, 0x33) };
            v.error_fg_color = if dark { Color32::from_rgb(0xf0, 0x6a, 0x6a) } else { Color32::from_rgb(0xb8, 0x23, 0x23) };
            v.warn_fg_color = if dark { Color32::from_rgb(0xe3, 0xb3, 0x41) } else { Color32::from_rgb(0x93, 0x62, 0x00) };
            s.spacing.item_spacing = egui::vec2(6.0, 4.0);
            s.spacing.button_padding = egui::vec2(8.0, 3.0);
            s.interaction.tooltip_delay = 0.4;
        });
    }

    pub fn theme(&self) -> Theme { Theme { dark: self.ctx.global_style().visuals.dark_mode, size: self.cfg.size } }
    pub fn notify(&mut self, s: impl Into<String>, bad: bool) { self.note = Some((s.into(), bad, Instant::now())) }
    /// Runs `f` off the UI thread and posts its message.
    pub fn task(&self, f: impl FnOnce() -> Msg + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || { let _ = tx.send(f()); ctx.request_repaint(); });
    }

    fn start_polling(&self) {
        let (tx, ctx, poll) = (self.tx.clone(), self.ctx.clone(), self.poll.clone());
        std::thread::spawn(move || {
            let mut last = (vec![], vec![]);
            loop {
                let (adb, serial, app) = { let p = poll.lock().unwrap(); (p.adb.clone(), p.serial.clone(), p.app.clone()) };
                if let Some(adb) = adb {
                    let d = Cmd::new(&adb, &["devices", "-l"]).output().map(|o| sdk::parse_devices(&o)).unwrap_or_default();
                    let mut pids: Vec<u32> = vec![];
                    if !serial.is_empty() && !app.is_empty() && d.iter().any(|x| x.serial == serial && x.state == "device") {
                        pids = sdk::adb(&adb, &serial, &["shell", "pidof", &app]).output().unwrap_or_default().split_whitespace().filter_map(|p| p.parse().ok()).collect();
                    }
                    if (&d, &pids) != (&last.0, &last.1) {
                        if tx.send(Msg::Devices(d.clone())).is_err() || tx.send(Msg::Pids(app, pids.clone())).is_err() { return }
                        ctx.request_repaint();
                        last = (d, pids);
                    }
                }
                std::thread::sleep(Duration::from_millis(1500));
            }
        });
    }

    pub fn load_library(&self) {
        let jar = self.tools.android_jar();
        self.task(move || Msg::Library(Library::load(jar, &std::env::var_os("GRADLE_USER_HOME").map(PathBuf::from).unwrap_or(sdk::home().join(".gradle")))));
    }
    pub fn refresh_avds(&self) {
        if let Some(e) = self.tools.emulator() { self.task(move || Msg::Avds(Cmd::new(e, &["-list-avds"]).output().unwrap_or_default().lines().filter(|l| !l.contains(' ') && !l.is_empty()).map(String::from).collect())) }
    }
    pub fn redetect(&mut self) {
        self.tools = Tools::detect(self.cfg.sdk.clone(), self.cfg.jdk.clone());
        self.pick_java();
        self.poll.lock().unwrap().adb = self.tools.adb();
        self.refresh_avds();
        self.load_library();
    }

    /// Chooses the Java for the open project. Every tool that runs for it gets the same one.
    pub fn pick_java(&mut self) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        self.jdks = jdk::installed();
        let needs = jdk::Needs::read(&root, &jdk::gradle_home());
        self.java = jdk::choose(&needs, &self.jdks, self.cfg.java_for.get(&root).map(|p| p.as_path()), self.cfg.jdk.as_deref());
        self.java_args = jdk::args(&self.java, &needs, &self.jdks, &Config::dir().join("kotlin"));
        if let Some(j) = &self.java.jdk { self.tools.jdk = Some(j.home.clone()) }
    }
    /// Uses a JDK for the open project from now on, or goes back to choosing it automatically.
    pub fn use_java(&mut self, home: Option<PathBuf>) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        match home { Some(h) => self.cfg.java_for.insert(root, h), None => self.cfg.java_for.remove(&root) };
        self.cfg.save();
        self.java_trouble = None;
        self.pick_java();
        if let Some(j) = &self.java.jdk { self.notify(format!("This project now uses Java {}.", j.version), false) }
    }
    /// What to tell the person about Java: an error from the last build, or a warning about the next one.
    pub fn java_note(&self) -> Option<&jdk::Choice> { self.java_trouble.as_ref().or(Some(&self.java).filter(|c| c.warn.is_some())) }

    pub fn open_project(&mut self, root: PathBuf) {
        if self.buffers.iter().any(Buffer::dirty) { self.dialog = Some(Dialog::OpenProject(root)); return }
        self.save_breaks();
        self.debug(Req::Detach);
        self.stop_analysis();
        self.stop_profile();
        self.forget_dump();
        self.insp = Inspector { turn: self.insp.turn + 1, ..Default::default() };
        self.prof = Profiler { turn: self.prof.turn + 1, ..Default::default() };
        self.buffers.clear();
        self.active = 0;
        self.problems.clear();
        self.dirs.clear();
        self.open_dirs = [root.clone(), root.join("app"), root.join("app/src"), root.join("app/src/main")].into();
        let modules = project::modules(&root);
        let m = modules.iter().find(|m| m.app).or(modules.first()).cloned();
        self.module = m.as_ref().map(|m| m.name.clone()).unwrap_or_default();
        self.variant = m.and_then(|m| m.variants.first().cloned()).unwrap_or("debug".into());
        self.cfg.recents.retain(|r| r != &root);
        self.cfg.recents.insert(0, root.clone());
        self.cfg.save();
        self.load_breaks(&root);
        self.project = Some(Project { root, modules, index: Index::default(), indexing: false, git: None });
        self.java_trouble = None;
        self.pick_java();
        self.reindex();
        self.refresh_git();
        if self.project.as_ref().is_some_and(|p| self.cfg.analyze.contains(&p.root)) { self.start_analysis() }
    }
    pub fn reindex(&mut self) {
        let Some(p) = &mut self.project else { return };
        p.indexing = true;
        p.modules = project::modules(&p.root);
        self.dirs.clear();
        let root = self.project.as_ref().unwrap().root.clone();
        self.task(move || { let i = project::index(&root); Msg::Index(root, i) });
    }
    pub fn refresh_git(&self) {
        let Some(p) = &self.project else { return };
        let root = p.root.clone();
        self.task(move || {
            let git = git::read(&root);
            Msg::Git(root, git)
        });
    }
    /// Git prints paths from the repository root, which can sit above the project.
    pub fn git_cmd(&self, args: &[&str]) -> Cmd {
        let root = self.project.as_ref().map(|p| p.root.clone()).unwrap_or_default();
        Cmd::new("git", args).cwd(&git::top(&root))
    }

    /// Runs Git commands one after the other and stops at the first that fails.
    pub fn git_do(&mut self, steps: Vec<Vec<String>>, done: String) {
        // Unsaved text would be left out, or be at odds with the files afterwards.
        if !self.save_all() { return }
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        self.task(move || {
            let top = git::top(&root);
            for s in steps {
                if let Err(e) = git::cmd(&top, &s.iter().map(String::as_str).collect::<Vec<_>>()).output() {
                    let left = git::read(&root).is_some_and(|g| g.files.iter().any(|f| git::conflicted(&f.0)));
                    return Msg::Note(if left { "Both sides changed the same lines. Open the files marked as conflict in the Git panel to choose.".into() } else { format!("Git: {}", e.trim()) }, true);
                }
            }
            Msg::Note(done, false)
        });
    }
    /// Shows the history of the project, or of one file.
    pub fn show_history(&mut self, file: Option<PathBuf>) {
        self.pane = Some(Pane::History);
        self.history = History { file: file.clone(), turn: self.history.turn + 1, ..Default::default() };
        let (Some(root), turn) = (self.project.as_ref().map(|p| p.root.clone()), self.history.turn) else { return };
        self.task(move || Msg::History(turn, git::log(&root, file.as_deref())));
    }
    pub fn show_commit(&mut self, c: &Commit) {
        (self.history.open, self.history.detail) = (c.hash.clone(), String::new());
        let (hash, cmd) = (c.hash.clone(), self.git_cmd(&["show", "--stat", "--patch", "--format=commit %H%nAuthor: %an <%ae>%nDate:   %ad%n%n%B", &c.hash]));
        self.task(move || Msg::Commit(hash, cmd.output().unwrap_or_else(|e| e)));
    }

    pub fn open_file(&mut self, p: &Path, at: Option<(usize, usize)>) {
        if let Some(b) = self.buffers.get(self.active) { let here = (b.path.clone(), b.line_col().0); if self.back.last() != Some(&here) { self.back.push(here); if self.back.len() > 100 { self.back.remove(0); } } }
        let i = match self.buffers.iter().position(|b| b.path == p) {
            Some(i) => i,
            None => match Buffer::open(p) {
                Ok(b) => { self.buffers.push(b); self.buffers.len() - 1 }
                Err(e) => { self.notify(format!("{}: {e}", p.file_name().unwrap_or_default().to_string_lossy()), true); return }
            },
        };
        self.active = i;
        self.buffers[i].goto = Some(at.unwrap_or_else(|| self.buffers[i].line_col()));
    }
    fn go_back(&mut self) {
        if let Some((p, l)) = self.back.pop() { self.open_file(&p, Some((l, 1))); self.back.pop(); }
    }
    pub fn save_all(&mut self) -> bool {
        let (mut wrote, mut ok, mut err) = (false, true, None);
        for b in &mut self.buffers {
            let d = b.dirty();
            match b.save(false) { Ok(true) => { wrote |= d; if d && let Some(s) = lang_key(b.lang).and_then(|l| self.lsp.get_mut(l)) { s.sync(&b.path, &b.text, true); s.saved(&b.path) } } Ok(false) => { ok = false; err = Some(format!("{} changed on disk. Choose which version to keep.", b.name())) } Err(e) => { ok = false; err = Some(e) } }
        }
        if let Some(e) = err { self.notify(e, true) }
        if wrote { self.reindex(); self.refresh_git() }
        ok
    }
    pub fn close_buffer(&mut self, i: usize, force: bool) {
        if i >= self.buffers.len() { return }
        if !force && self.buffers[i].dirty() { self.dialog = Some(Dialog::CloseBuffer(i)); return }
        self.buffers.remove(i);
        if self.active > i || self.active >= self.buffers.len() { self.active = self.active.saturating_sub(1) }
    }

    pub fn spawn(&mut self, work: Work, c: Cmd) -> Option<JobId> {
        let id = self.next_job;
        self.next_job += 1;
        let ctx = self.ctx.clone();
        match c.spawn(id, self.ptx.clone(), move || ctx.request_repaint()) {
            Ok(j) => { self.jobs.insert(id, (work, j)); Some(id) }
            Err(e) => { self.notify(e, true); None }
        }
    }
    pub fn building(&self) -> bool { self.jobs.values().any(|(w, _)| matches!(w, Work::Build(_) | Work::Install { .. } | Work::Launch)) }
    pub fn stop_where(&self, f: impl Fn(&Work) -> bool) { for (w, j) in self.jobs.values() { if f(w) { j.stop() } } }

    pub fn gradle(&mut self, args: &[&str], after: After) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        if self.building() { self.notify("A build is already running.", true); return }
        if !self.save_all() { return }
        // Read again, because the versions in the project may have changed.
        (self.java_trouble, self.java_watch) = (None, Default::default());
        self.pick_java();
        if self.java.jdk.is_none() { self.notify(self.java.warn.clone().unwrap_or("No JDK was found.".into()), true); self.pane = Some(Pane::Problems); return }
        self.build.clear();
        self.problems.clear();
        self.pane = Some(Pane::Build);
        let (shown, mut java) = (args, self.java_args.clone());
        // Tests get daemons of their own, so they never share one with the person's builds.
        if cfg!(test) { java.push(format!("-Dorg.gradle.daemon.registry.base={}", std::env::temp_dir().join("laghu-test-daemons").display())) }
        let args: Vec<&str> = java.iter().map(String::as_str).chain(args.iter().copied()).collect();
        let args = &args[..];
        let mut c = self.tools.env(project::gradle(&root, args));
        // Without this Gradle would test on every connected device.
        if let After::Tests { run, .. } = &after && let Some(s) = &run.serial { c = c.env("ANDROID_SERIAL", s) }
        self.build.line(format!("$ gradle {}", shown.join(" ")));
        if let Some(j) = &self.java.jdk { self.build.line(format!("Java {}: {}", j.version, self.java.why)) }
        if let Some(w) = self.java.warn.clone() { self.build.line(format!("Warning: {w}")); self.notify(w, true) }
        self.build_label = format!("Running {}", shown.join(" "));
        self.build_start = Instant::now();
        self.spawn(Work::Build(after), c);
    }
    pub fn current_module(&self) -> Option<Module> { self.project.as_ref()?.modules.iter().find(|m| m.name == self.module).cloned() }
    /// ":app" and "assemble" become ":app:assembleDebug".
    pub fn task_name(&self, verb: &str) -> String { self.task_for(verb, &self.variant) }
    pub fn task_for(&self, verb: &str, variant: &str) -> String {
        let mut v = variant.to_string();
        if let Some(f) = v.get_mut(..1) { f.make_ascii_uppercase() }
        format!("{}:{verb}{v}", if self.module == ":" { "" } else { &self.module })
    }
    pub fn build_variant(&mut self, after: After) { let t = self.task_name("assemble"); self.gradle(&[&t], after) }
    pub fn run_app(&mut self, debug: bool) {
        let Some(module) = self.current_module() else { return };
        if !module.app { self.notify(format!("{} is a library. Pick an app module to run.", module.name), true); return }
        if !self.devices.iter().any(|d| d.serial == self.serial && d.state == "device") {
            self.notify("No device is ready. Connect a phone with USB debugging on, or start an emulator.", true);
            self.pane = Some(Pane::Devices);
            return;
        }
        let (variant, serial) = (self.variant.clone(), self.serial.clone());
        self.build_variant(After::Run { module, variant, serial, debug });
    }
    pub fn sign_dialog(&mut self) {
        let Some(m) = self.current_module().filter(|m| m.app) else { self.notify("Pick an app module to sign.", true); return };
        let variant = m.variants.iter().find(|v| v.to_lowercase().ends_with("release")).or(m.variants.last()).cloned().unwrap_or_default();
        self.dialog = Some(Dialog::Sign { variant, bundle: true, store: self.cfg.keystore.clone().unwrap_or_default(), alias: self.cfg.key_alias.clone(), pass: String::new(), key_pass: String::new(), error: String::new() });
    }
    pub fn sdk_job(&mut self, c: Cmd, refresh: bool) {
        if self.jobs.values().any(|(w, _)| matches!(w, Work::Sdk { .. })) { self.notify("Wait for the current SDK task to finish.", true); return }
        self.pane = Some(Pane::Sdk);
        self.sdk_out.line(format!("$ {}", c.line()));
        let c = self.tools.env(c);
        self.spawn(Work::Sdk { refresh }, c);
    }
    pub fn list_packages(&mut self) {
        let Some(m) = self.tools.sdkmanager() else { return };
        self.packages_busy = true;
        let c = self.tools.env(Cmd::new(m, &["--list"]));
        self.task(move || Msg::Packages(c.output().map(|o| sdk::parse_packages(&o))));
    }
    pub fn analyze(&mut self, p: PathBuf) { self.pane = Some(Pane::Apk); self.task(move || Msg::Apk(apk::analyze(&p))) }

    fn done(&mut self, id: JobId, code: i32) {
        let Some((work, _)) = self.jobs.remove(&id) else { return };
        let secs = self.build_start.elapsed().as_secs_f32();
        match work {
            Work::Build(after) => {
                self.refresh_git();
                if let After::Tests { run, since } = &after && let Some(cases) = run.results(*since, code == 0) {
                    let bad = cases.iter().filter(|c| c.state == testing::State::Failed).count();
                    self.build_label = if bad > 0 { format!("{bad} of {} tests failed", cases.len()) } else { let n = cases.iter().filter(|c| c.state == testing::State::Passed).count(); format!("{n} test{} passed", if n == 1 { "" } else { "s" }) };
                    self.tests.open = cases.iter().position(|c| c.state == testing::State::Failed);
                    self.tests.cases = cases;
                    self.pane = Some(Pane::Tests);
                    return;
                }
                if code != 0 {
                    if matches!(after, After::Preview { .. }) { (self.shown.busy, self.shown.error) = (false, "The build failed, so there is no new picture.".into()) }
                    let n = self.problems.iter().filter(|p| p.error).count();
                    self.build_label = if n > 0 { format!("Build failed with {n} error{} in {secs:.1}s", if n == 1 { "" } else { "s" }) } else { format!("Build failed in {secs:.1}s") };
                    if let Some(m) = self.java_trouble.as_ref().and_then(|c| c.warn.as_ref()) { self.build_label = format!("Build failed: {}", m.trim_end_matches('.')) }
                    if n > 0 || self.java_trouble.is_some() { self.pane = Some(Pane::Problems) }
                    return;
                }
                self.build_label = format!("Build finished in {secs:.1}s");
                match after {
                    After::Nothing => {}
                    After::Tests { .. } => { self.tests.cases.clear(); self.notify("There are no tests to run here.", false) }
                    After::Preview { module, variant, serial, method, provider } => {
                        let (Some((apk, app)), Some(adb)) = (project::built_apk(&module, &variant), self.tools.adb()) else { (self.shown.busy, self.shown.error) = (false, "Gradle finished but no APK was found for this variant.".into()); return };
                        self.build_label = "Showing the preview".into();
                        let t = self.shown.turn;
                        self.task(move || Msg::Preview(t, sdk::adb(&adb, &serial, &["install", "-r", "-t", &apk.display().to_string()]).output().and_then(|_| preview::run(&At { adb, serial, app }, &method, provider.as_deref()))));
                    }
                    After::Apk { module, variant } => match project::built_apk(&module, &variant) { Some((p, _)) => self.analyze(p), None => self.notify("Gradle finished but no APK was found for this variant.", true) },
                    After::Sign { module, variant, bundle, key } => {
                        let input = if bundle { sign::built_bundle(&module.dir, &variant) } else { project::built_apk(&module, &variant).map(|x| x.0) };
                        let Some(input) = input else { self.notify("Gradle finished but nothing was found to sign for this variant.", true); return };
                        let name = module.name.trim_matches(':').replace(':', "-");
                        let out = module.dir.join("release").join(format!("{}-{variant}.{}", if name.is_empty() { "app" } else { &name }, if bundle { "aab" } else { "apk" }));
                        self.build_label = "Signing".into();
                        let t = self.tools.clone();
                        self.task(move || Msg::Signed(if bundle { sign::bundle(&t, &key, &input, &out) } else { sign::apk(&t, &key, &input, &out) }.map(|sum| (out, sum))));
                    }
                    After::Run { module, variant, serial, debug } => {
                        let (Some((apk, app)), Some(adb)) = (project::built_apk(&module, &variant), self.tools.adb()) else { self.notify("Gradle finished but no APK was found for this variant.", true); return };
                        self.build.line(format!("$ adb install {}", apk.display()));
                        self.build_label = format!("Installing on {serial}");
                        let c = sdk::adb(&adb, &serial, &["install", "-r", "-t", &apk.display().to_string()]);
                        self.spawn(Work::Install { serial, app, debug }, c);
                    }
                }
            }
            Work::Install { serial, app, debug } => {
                if code != 0 {
                    self.build_label = "Install failed".into();
                    if self.build.lines.iter().any(|l| l.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE")) { self.build.line("The installed copy was signed with another key. Uninstall it from the device first, which also deletes its data.") }
                    return;
                }
                let Some(adb) = self.tools.adb() else { return };
                { let mut p = self.poll.lock().unwrap(); p.serial = serial.clone(); p.app = app.clone(); }
                self.log.pids.clear();
                self.start_logcat(&serial);
                if debug { self.build_label = format!("Debugging {app}"); self.start_debug(Target::Launch { adb, serial: serial.clone(), app: app.clone() }, serial, app); return }
                self.build.line(format!("$ launching {app}"));
                self.build_label = format!("Launching {app}");
                self.spawn(Work::Launch, sdk::adb(&adb, &serial, &["shell", "monkey", "-p", &app, "-c", "android.intent.category.LAUNCHER", "1"]));
            }
            Work::Launch => {
                let bad = code != 0 || self.build.lines.iter().rev().take(8).any(|l| l.contains("No activities found"));
                self.build_label = if bad { "The app was installed but has no launcher activity to open".into() } else { format!("App running, {secs:.1}s in total") };
                if !bad { self.pane = Some(Pane::Logcat) }
            }
            Work::Terminal => self.term.line(if code == 0 { String::new() } else { format!("[exit {code}]") }),
            Work::Sdk { refresh } => {
                self.sdk_out.line(if code == 0 { "Done.".to_string() } else { format!("Failed with exit code {code}.") });
                self.redetect();
                if refresh { self.list_packages() }
            }
            Work::Profile => if code != 0 { self.notify("The live graphs stopped, because the device went away.", true) },
            Work::Emulator => if code != 0 { self.notify("The emulator stopped with an error. See the Devices panel.", true) },
            Work::Logcat(_) => {}
        }
    }
    pub fn start_logcat(&mut self, serial: &str) {
        if self.jobs.values().any(|(w, _)| matches!(w, Work::Logcat(s) if s == serial)) { return }
        self.stop_where(|w| matches!(w, Work::Logcat(_)));
        self.log.all.clear();
        self.log.key.clear();
        self.log.partial.clear();
        if let Some(adb) = self.tools.adb() { self.spawn(Work::Logcat(serial.into()), sdk::adb(&adb, serial, &["logcat", "-v", "threadtime", "-T", "500"])); }
    }

    fn messages(&mut self) {
        // Bounded, so a noisy device cannot starve the window.
        for _ in 0..500 {
            let Ok(m) = self.rx.try_recv() else { return };
            match m {
                Msg::Proc(Event::Done(id, c)) => self.done(id, c),
                Msg::Proc(Event::Out(id, t)) => match self.jobs.get(&id).map(|j| &j.0) {
                    Some(Work::Build(_) | Work::Install { .. } | Work::Launch) => {
                        let root = self.project.as_ref().map(|p| p.root.clone()).unwrap_or_default();
                        for l in self.build.feed(&t) { if let Some(t) = self.java_watch.line(&l) && self.java_trouble.is_none() { self.java_trouble = Some(jdk::explain(&t, &jdk::Needs::read(&root, &jdk::gradle_home()), &self.jdks, &self.java)) } if let Some(p) = project::problem(&l, &root) && !self.problems.contains(&p) { self.problems.push(p) } }
                    }
                    Some(Work::Profile) => { for l in self.prof.out.feed(&t) { self.prof.live.line(&l); } self.prof.out.clear_done() }
                    Some(Work::Terminal) => { self.term.feed(&t); }
                    Some(Work::Sdk { .. } | Work::Emulator) => { self.sdk_out.feed(&t); }
                    Some(Work::Logcat(s)) if *s == self.serial => {
                        self.log.partial.push_str(&t);
                        let end = self.log.partial.rfind('\n').map_or(0, |i| i + 1);
                        let rest = self.log.partial.split_off(end);
                        let full = std::mem::replace(&mut self.log.partial, rest);
                        for e in full.lines().filter_map(|l| logcat::parse(l.trim_end())) {
                            self.log.all.push_back(e);
                        }
                        if self.log.all.len() > 60_000 { self.log.all.drain(..10_000); self.log.key.clear(); }
                        self.filter_log();
                    }
                    _ => {}
                },
                Msg::Index(r, i) => if let Some(p) = self.project.as_mut().filter(|p| p.root == r) { p.index = i; p.indexing = false; if let Some(pal) = &mut self.palette { pal.fresh = false } },
                Msg::Library(l) => { self.lib = l; self.lib_ready = true }
                Msg::Devices(d) => {
                    self.devices = d;
                    if !self.devices.iter().any(|d| d.serial == self.serial) { self.serial = self.devices.iter().find(|d| d.state == "device").map(|d| d.serial.clone()).unwrap_or_default() }
                    self.poll.lock().unwrap().serial = self.serial.clone();
                }
                Msg::Pids(app, p) => if app == self.poll.lock().unwrap().app { for x in p { if !self.log.pids.contains(&x) { self.log.pids.push(x) } } self.log.key.clear() },
                Msg::Avds(a) => self.avds = a,
                Msg::Search(t, h) => if t == self.search.turn { self.search.hits = h; self.search.busy = false },
                Msg::Packages(p) => { self.packages = p; self.packages_busy = false }
                Msg::Git(r, g) => if let Some(p) = self.project.as_mut().filter(|p| p.root == r) {
                    if let Some(g) = &g { self.commit_pick.retain(|f| g.files.iter().any(|x| &x.1 == f)) }
                    p.git = g;
                    // The history may have grown, so read it again if it is on screen.
                    if self.pane == Some(Pane::History) { let (t, f) = (self.history.turn, self.history.file.clone()); self.task(move || Msg::History(t, git::log(&r, f.as_deref()))) }
                },
                Msg::Latest(id, v) => { self.res.latest.insert(id, Some(v)); }
                Msg::History(t, c) => if t == self.history.turn { self.history.commits = c },
                Msg::Commit(h, d) => if h == self.history.open { self.history.detail = d },
                Msg::Diff(n, d) => { self.diff = (n, d); self.pane = Some(Pane::Diff) }
                Msg::Note(s, bad) => { self.notify(s, bad); self.refresh_git() }
                Msg::Debug(t, e) => if t == self.dbg.turn { self.debug_event(e) },
                Msg::Inspect(t, r) => if t == self.insp.turn { self.insp.busy = false; match r { Ok(g) => self.looked(g), Err(e) => self.notify(e, true) } },
                Msg::Preview(t, r) => if t == self.shown.turn {
                    self.shown.busy = false;
                    self.build_label = if r.is_ok() { "Preview ready" } else { "Preview failed" }.into();
                    match r { Ok((size, b)) => { self.shown.error.clear(); self.shown.picture = Some(self.ctx.load_texture("preview", egui::ColorImage::from_rgba_unmultiplied(size, &b), egui::TextureOptions::LINEAR)) } Err(e) => self.shown.error = e }
                },
                Msg::Cpu(t, r) => if t == self.prof.turn {
                    self.prof.busy.clear();
                    match r { Ok(c) if c.samples == 0 => self.notify("The app did nothing while recording, so there is nothing to show.", true), Ok(c) => { (self.prof.view, self.prof.thread) = (Prof::Cpu, 0); self.prof.zoom.clear(); self.prof.cpu = Some(c) } Err(e) => self.notify(e, true) }
                },
                Msg::Heap(t, r) => if t == self.prof.turn {
                    self.prof.busy.clear();
                    match r { Ok(h) => { self.prof.view = Prof::Memory; self.prof.heap = Some(h) } Err(e) => { self.forget_dump(); self.notify(e, true) } }
                },
                Msg::Lsp(l, t, m) => if t == self.lsp_turn { self.lsp_event(l, m) },
                Msg::Signed(Ok((p, sum))) => {
                    self.build_label = format!("Signed {}", p.file_name().unwrap_or_default().to_string_lossy());
                    self.build.line(format!("Signed: {}", p.display()));
                    if !sum.is_empty() { self.build.line(format!("Certificate SHA-256: {sum}")) }
                    self.pane = Some(Pane::Build);
                    self.dirs.clear();
                }
                Msg::Signed(Err(e)) => { self.build_label = "Signing failed".into(); self.build.line(format!("error: {e}")); self.pane = Some(Pane::Build); self.notify(e, true) }
                Msg::Apk(Ok(r)) => self.apk = Some(r),
                Msg::Apk(Err(e)) => self.notify(e, true),
            }
        }
        self.ctx.request_repaint();
    }
    /// Keeps the list of visible rows up to date, adding only new entries when the filter is unchanged.
    pub fn filter_log(&mut self) {
        let l = &mut self.log;
        let key = format!("{}|{}|{}|{:?}", l.min, l.text, l.mine, l.pids);
        let from = if key == l.key { l.view.last().map_or(0, |i| i + 1) } else { l.view.clear(); 0 };
        l.key = key;
        let q = l.text.to_lowercase();
        for i in from..l.all.len() {
            let e = &l.all[i];
            if logcat::rank(e.level) >= l.min && (!l.mine || l.pids.is_empty() || l.pids.contains(&e.pid)) && (q.is_empty() || e.msg.to_lowercase().contains(&q) || e.tag.to_lowercase().contains(&q)) { l.view.push(i) }
        }
    }

    pub fn run_search(&mut self) {
        let s = &mut self.search;
        s.turn += 1;
        s.hits.clear();
        s.error.clear();
        if s.query.is_empty() { return }
        let re = match project::search_regex(&s.query, s.case, s.word, s.regex) { Ok(r) => r, Err(e) => { s.error = e; return } };
        s.busy = true;
        let (turn, Some(p)) = (s.turn, &self.project) else { return };
        let files = p.index.files.clone();
        self.task(move || Msg::Search(turn, project::search(&files, &re, 5000)));
    }
    pub fn find_in_files(&mut self, q: Option<String>, word: bool) {
        self.pane = Some(Pane::Search);
        self.search.focus = true;
        if let Some(q) = q.filter(|q| !q.is_empty() && !q.contains('\n')) { self.search.query = q; self.search.word = word; self.search.regex = false; self.search.case = word; self.save_all(); self.run_search() }
    }
    fn goto_definition(&mut self) {
        if self.ask_server(Ask::Definition, "definitionProvider") { return }
        self.goto_by_name()
    }
    fn goto_by_name(&mut self) {
        let (Some(b), Some(p)) = (self.buffers.get(self.active), &self.project) else { return };
        let w = b.word().to_string();
        if w.is_empty() { return }
        let mut hits: Vec<&Symbol> = p.index.symbols.iter().filter(|s| s.name == w).collect();
        // Overloads and qualified resources: prefer the folder the reference names.
        if hits.len() > 1 { let k: Vec<&Symbol> = hits.iter().copied().filter(|s| s.container.starts_with("R.") && b.text.contains(&format!("{}.{w}", s.container))).collect(); if !k.is_empty() { hits = k } }
        match hits.len() {
            0 => self.notify(format!("No declaration of {w} in this project."), true),
            1 => { let (f, l) = (hits[0].file.clone(), hits[0].line); self.open_file(&f, Some((l, 1))) }
            _ => { let mut pal = Palette { mode: Pal::Symbols, query: w, sel: 0, rows: vec![], fresh: false }; pal.sel = 0; self.palette = Some(pal) }
        }
    }
    pub fn palette(&mut self, mode: Pal) { self.palette = Some(Palette { mode, query: String::new(), sel: 0, rows: vec![], fresh: false }) }
    pub fn pick_folder(&mut self) { if let Some(d) = rfd::FileDialog::new().set_title("Open an Android project").pick_folder() { self.open_project(d) } }
    pub fn new_project(&mut self) { self.dialog = Some(Dialog::NewProject { name: "My App".into(), pkg: "com.example.myapp".into(), parent: sdk::home().join("AndroidStudioProjects"), kind: Template::Compose, error: String::new() }) }

    fn shortcuts(&mut self) {
        let ctx = self.ctx.clone();
        let hit = |s: Sc| ctx.input_mut(|i| i.consume_shortcut(&s));
        if self.project.is_none() { if hit(cmd(Key::O)) { self.pick_folder() } return }
        // Longer chords go first: a plain Cmd+O check also accepts Cmd+Shift+O.
        if hit(cmd_shift(Key::T)) { self.run_test_here(false) }
        if hit(cmd_shift(Key::F)) { let s = self.buffers.get(self.active).map(|b| b.selection().to_string()); self.find_in_files(s, false) }
        if hit(cmd_shift(Key::O)) || hit(cmd(Key::P)) { self.palette(Pal::Files) }
        if hit(cmd_shift(Key::D)) { self.run_app(true) }
        if hit(cmd(Key::F8)) { self.toggle_break() }
        // Keys without Cmd go to the program in a focused terminal.
        let free = !self.term_focus;
        if self.dbg.paused && free {
            if hit(Sc::new(M::SHIFT, Key::F8)) { self.debug(Req::Step(Step::Out)) }
            if hit(Sc::new(M::NONE, Key::F8)) { self.debug(Req::Step(Step::Over)) }
            if hit(Sc::new(M::NONE, Key::F7)) { self.debug(Req::Step(Step::Into)) }
            if hit(Sc::new(M::NONE, Key::F9)) { self.debug(Req::Resume) }
        }
        let c = ctx.clone();
        for (k, shut) in [(Key::OpenBracket, true), (Key::CloseBracket, false)] { if free && hit(Sc::new(M::COMMAND | M::ALT, k)) && let Some(b) = self.buffers.get_mut(self.active) { b.fold_at_cursor(&c, shut, false) } }
        if hit(cmd(Key::O)) { self.pick_folder() }
        if hit(cmd(Key::T)) { self.palette(Pal::Symbols) }
        if hit(cmd(Key::L)) { self.palette(Pal::Line) }
        if hit(cmd(Key::S)) { self.save_all(); }
        if free && hit(cmd(Key::W)) { self.close_buffer(self.active, false) }
        if hit(cmd(Key::F)) { let s = self.buffers.get(self.active).map(|b| b.selection().to_string()).filter(|s| !s.is_empty() && !s.contains('\n')); if let Some(s) = s { self.find.query = s } self.find.open = true; self.find.focus = true }
        if hit(cmd(Key::B)) { self.goto_definition() }
        if hit(cmd(Key::R)) { self.run_app(false) }
        if hit(cmd(Key::F9)) { self.build_variant(After::Nothing) }
        if hit(cmd(Key::OpenBracket)) { self.go_back() }
        if free && hit(Sc::new(M::ALT, Key::F7)) { self.usages() }
        if free && hit(Sc::new(M::SHIFT, Key::F6)) { self.rename_symbol() }
        if free && hit(Sc::new(M::ALT, Key::Enter)) { self.fixes() }
    }
    fn import_word(&mut self) {
        if let Some(b) = self.buffers.get_mut(self.active) { let w = b.word().to_string(); if !b.offer_imports(&self.lib) { self.notify(if self.lib_ready { format!("Nothing to import for {w}.") } else { "Still reading the SDK. Try again in a moment.".into() }, true) } }
    }

    fn menu(&mut self, ui: &mut egui::Ui) {
        let sc = |s: Sc| self.ctx.format_shortcut(&s).replace("OpenBracket", "[").replace("CloseBracket", "]");
        let item = |ui: &mut egui::Ui, t: &str, s: Option<Sc>| { let mut b = egui::Button::new(t); if let Some(s) = s { b = b.shortcut_text(sc(s)) } ui.add(b).clicked() };
        let has = self.project.is_some();
        let mut act: Option<Box<dyn FnOnce(&mut App)>> = None;
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                ui.set_min_width(220.0);
                if item(ui, "New project…", None) { act = Some(Box::new(App::new_project)) }
                if item(ui, "Open…", Some(cmd(Key::O))) { act = Some(Box::new(App::pick_folder)) }
                ui.menu_button("Recent", |ui| for r in &self.cfg.recents { let r = r.clone(); if ui.button(r.display().to_string()).clicked() { act = Some(Box::new(move |a| a.open_project(r))) } });
                ui.separator();
                if item(ui, "Save all", Some(cmd(Key::S))) { act = Some(Box::new(|a| { a.save_all(); })) }
                if item(ui, "Close file", Some(cmd(Key::W))) { act = Some(Box::new(|a| a.close_buffer(a.active, false))) }
            });
            ui.add_enabled_ui(has, |ui| ui.menu_button("Edit", |ui| {
                ui.set_min_width(240.0);
                if item(ui, "Find", Some(cmd(Key::F))) { act = Some(Box::new(|a| { a.find.open = true; a.find.focus = true })) }
                if item(ui, "Find in files", Some(cmd_shift(Key::F))) { act = Some(Box::new(|a| a.find_in_files(None, false))) }
                if item(ui, "Toggle comment", Some(cmd(Key::Slash))) { act = Some(Box::new(|a| { let c = a.ctx.clone(); if let Some(b) = a.buffers.get_mut(a.active) { b.toggle_comment(&c) } })) }
                if item(ui, "Duplicate line", Some(cmd(Key::D))) { act = Some(Box::new(|a| { let c = a.ctx.clone(); if let Some(b) = a.buffers.get_mut(a.active) { b.duplicate_line(&c) } })) }
                ui.separator();
                let on = |f: fn(&mut Buffer, &egui::Context)| -> Option<Box<dyn FnOnce(&mut App)>> { Some(Box::new(move |a: &mut App| { let c = a.ctx.clone(); if let Some(b) = a.buffers.get_mut(a.active) { f(b, &c) } })) };
                if item(ui, "Select next occurrence", Some(Sc::new(NEXT.0, NEXT.1))) { act = on(|b, c| b.occurrence(c, false)) }
                if item(ui, "Select all occurrences", Some(Sc::new(NEXT.0 | M::SHIFT, NEXT.1))) { act = on(|b, c| b.occurrence(c, true)) }
                if item(ui, "Add cursor above", Some(Sc::new(M::COMMAND | M::ALT, Key::ArrowUp))) { act = on(|b, c| b.add_caret(c, false)) }
                if item(ui, "Add cursor below", Some(Sc::new(M::COMMAND | M::ALT, Key::ArrowDown))) { act = on(|b, c| b.add_caret(c, true)) }
                ui.separator();
                if item(ui, "Fold block", Some(Sc::new(M::COMMAND | M::ALT, Key::OpenBracket))) { act = on(|b, c| b.fold_at_cursor(c, true, false)) }
                if item(ui, "Unfold block", Some(Sc::new(M::COMMAND | M::ALT, Key::CloseBracket))) { act = on(|b, c| b.fold_at_cursor(c, false, false)) }
                if item(ui, "Fold all", None) { act = on(|b, c| b.fold_at_cursor(c, true, true)) }
                if item(ui, "Unfold all", None) { act = on(|b, c| b.fold_at_cursor(c, false, true)) }
                ui.separator();
                if item(ui, "Import or fix at cursor", Some(Sc::new(M::ALT, Key::Enter))) { act = Some(Box::new(App::fixes)) }
                if item(ui, "Rename symbol…", Some(Sc::new(M::SHIFT, Key::F6))) { act = Some(Box::new(App::rename_symbol)) }
                if item(ui, "Format file", None) { act = Some(Box::new(App::format_file)) }
            }));
            ui.add_enabled_ui(has, |ui| ui.menu_button("Go", |ui| {
                ui.set_min_width(220.0);
                if item(ui, "File", Some(cmd_shift(Key::O))) { act = Some(Box::new(|a| a.palette(Pal::Files))) }
                if item(ui, "Symbol", Some(cmd(Key::T))) { act = Some(Box::new(|a| a.palette(Pal::Symbols))) }
                if item(ui, "Line", Some(cmd(Key::L))) { act = Some(Box::new(|a| a.palette(Pal::Line))) }
                ui.separator();
                if item(ui, "Declaration", Some(cmd(Key::B))) { act = Some(Box::new(App::goto_definition)) }
                if item(ui, "Usages", Some(Sc::new(M::ALT, Key::F7))) { act = Some(Box::new(App::usages)) }
                if item(ui, "Back", Some(cmd(Key::OpenBracket))) { act = Some(Box::new(App::go_back)) }
            }));
            ui.add_enabled_ui(has, |ui| ui.menu_button("Build", |ui| {
                ui.set_min_width(240.0);
                if item(ui, "Build APK", Some(cmd(Key::F9))) { act = Some(Box::new(|a| a.build_variant(After::Nothing))) }
                if item(ui, "Build app bundle", None) { act = Some(Box::new(|a| { let t = a.task_name("bundle"); a.gradle(&[&t], After::Nothing) })) }
                if item(ui, "Build signed release…", None) { act = Some(Box::new(App::sign_dialog)) }
                if item(ui, "Build and analyze APK", None) { act = Some(Box::new(|a| if let Some(module) = a.current_module() { let variant = a.variant.clone(); a.build_variant(After::Apk { module, variant }) })) }
                ui.separator();
                if item(ui, "Run unit tests", None) { act = Some(Box::new(App::module_tests)) }
                if item(ui, "Run test at cursor", Some(cmd_shift(Key::T))) { act = Some(Box::new(|a| a.run_test_here(false))) }
                if item(ui, "Run tests in this file", None) { act = Some(Box::new(|a| a.run_test_here(true))) }
                if item(ui, "Run lint", None) { act = Some(Box::new(|a| { let t = a.task_name("lint"); a.gradle(&[&t], After::Nothing) })) }
                if item(ui, "Show dependencies", None) { act = Some(Box::new(|a| { let (t, c) = (format!("{}:dependencies", a.module.trim_end_matches(':')), format!("{}CompileClasspath", a.variant)); a.gradle(&[&t, "--configuration", &c], After::Nothing) })) }
                if item(ui, "Clean", None) { act = Some(Box::new(|a| a.gradle(&["clean"], After::Nothing))) }
            }));
            ui.add_enabled_ui(has, |ui| ui.menu_button("Debug", |ui| {
                ui.set_min_width(240.0);
                let (p, on) = (self.dbg.paused, self.dbg.on.is_some());
                let mut step = |ui: &mut egui::Ui, ok: bool, t: &str, s: Sc, r: Req| if ui.add_enabled_ui(ok, |ui| item(ui, t, Some(s))).inner { act = Some(Box::new(move |a| a.debug(r))) };
                step(ui, p, "Resume", Sc::new(M::NONE, Key::F9), Req::Resume);
                step(ui, p, "Step over", Sc::new(M::NONE, Key::F8), Req::Step(Step::Over));
                step(ui, p, "Step into", Sc::new(M::NONE, Key::F7), Req::Step(Step::Into));
                step(ui, p, "Step out", Sc::new(M::SHIFT, Key::F8), Req::Step(Step::Out));
                ui.separator();
                if item(ui, "Debug app", Some(cmd_shift(Key::D))) { act = Some(Box::new(|a| a.run_app(true))) }
                if ui.add_enabled_ui(!on, |ui| item(ui, "Attach to running app", None)).inner { act = Some(Box::new(App::attach_debug)) }
                if item(ui, "Toggle breakpoint", Some(cmd(Key::F8))) { act = Some(Box::new(App::toggle_break)) }
            }));
            ui.menu_button("Tools", |ui| {
                if item(ui, "Devices", None) { act = Some(Box::new(|a| a.pane = Some(Pane::Devices))) }
                let has = self.project.is_some();
                if ui.add_enabled_ui(has, |ui| item(ui, "Libraries of this module…", None)).inner { act = Some(Box::new(App::libraries_dialog)) }
                if ui.add_enabled_ui(has, |ui| item(ui, "Permissions of the app…", None)).inner { act = Some(Box::new(App::permissions_dialog)) }
                if ui.add_enabled_ui(has, |ui| item(ui, "New activity…", None)).inner { act = Some(Box::new(|a| a.activity_dialog(None))) }
                if ui.add_enabled_ui(has, |ui| item(ui, "Import SVG as a drawable…", None)).inner { act = Some(Box::new(|a| if let Some(f) = rfd::FileDialog::new().add_filter("SVG", &["svg"]).pick_file() { a.import_vector(&f) })) }
                if item(ui, "SDK packages", None) { act = Some(Box::new(|a| a.pane = Some(Pane::Sdk))) }
                if item(ui, "Code analysis…", None) { act = Some(Box::new(|a| a.dialog = Some(Dialog::Servers))) }
                if item(ui, "Analyze an APK…", None) { act = Some(Box::new(|a| if let Some(f) = rfd::FileDialog::new().add_filter("APK", &["apk"]).pick_file() { a.analyze(f) })) }
            });
            ui.menu_button("View", |ui| {
                if ui.checkbox(&mut self.preview, "Layout and Compose previews").clicked() { ui.close() }
                if ui.checkbox(&mut self.cfg.light, "Light theme").changed() { act = Some(Box::new(|a| { a.style(); a.cfg.save() })) }
                ui.horizontal(|ui| { ui.label("Text size"); if ui.add(egui::DragValue::new(&mut self.cfg.size).range(9.0..=28.0).speed(0.1)).changed() { act = Some(Box::new(|a| a.cfg.save())) } });
            });
        });
        if let Some(f) = act { f(self) }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let Some(p) = &self.project else { return };
        let (mods, name, branch) = (p.modules.clone(), p.root.file_name().unwrap_or_default().to_string_lossy().to_string(), p.git.as_ref().map(|g| g.branch.clone()).filter(|b| !b.is_empty()));
        let busy = self.building();
        ui.horizontal(|ui| {
            ui.label(RichText::new(name).strong());
            if let Some(b) = branch { ui.weak(b); }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let stop = ui.add_enabled(busy, egui::Button::new("Stop"));
                if stop.clicked() { self.stop_where(|w| matches!(w, Work::Build(_) | Work::Install { .. } | Work::Launch)) }
                if ui.add_enabled(!busy, egui::Button::new("Build")).on_hover_text(self.ctx.format_shortcut(&cmd(Key::F9))).clicked() { self.build_variant(After::Nothing) }
                let run = egui::Button::new(RichText::new("Run").color(Color32::WHITE).strong()).fill(Color32::from_rgb(0xa8, 0x4a, 0x26));
                if ui.add_enabled(!busy, run).on_hover_text(self.ctx.format_shortcut(&cmd(Key::R))).clicked() { self.run_app(false) }
                if ui.add_enabled(!busy, egui::Button::new("Debug")).on_hover_text(self.ctx.format_shortcut(&cmd_shift(Key::D))).clicked() { self.run_app(true) }
                ui.add_space(8.0);
                let label = |d: &Device| if d.model.is_empty() { d.serial.clone() } else { d.model.clone() };
                let cur = self.devices.iter().find(|d| d.serial == self.serial).map_or("No device".into(), label);
                egui::ComboBox::from_id_salt("device").selected_text(cur).width(150.0).show_ui(ui, |ui| {
                    for d in &self.devices { let t = if d.state == "device" { label(d) } else { format!("{} ({})", label(d), d.state) }; if ui.selectable_label(d.serial == self.serial, t).clicked() { self.serial = d.serial.clone(); self.poll.lock().unwrap().serial = d.serial.clone(); } }
                    if ui.selectable_label(false, "Manage devices").clicked() { self.pane = Some(Pane::Devices) }
                });
                let vs = mods.iter().find(|m| m.name == self.module).map(|m| m.variants.clone()).unwrap_or_default();
                egui::ComboBox::from_id_salt("variant").selected_text(&self.variant).show_ui(ui, |ui| for v in vs { ui.selectable_value(&mut self.variant, v.clone(), v); });
                egui::ComboBox::from_id_salt("module").selected_text(&self.module).show_ui(ui, |ui| for m in &mods { if ui.selectable_label(m.name == self.module, &m.name).clicked() { self.module = m.name.clone(); if !m.variants.contains(&self.variant) { self.variant = m.variants[0].clone() } } });
            });
        });
    }

    fn status(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let panes = [(Pane::Build, "Build"), (Pane::Problems, "Problems"), (Pane::Tests, "Tests"), (Pane::Resources, "Resources"), (Pane::Debug, "Debug"), (Pane::Profile, "Profiler"), (Pane::Inspect, "Inspector"), (Pane::Logcat, "Logcat"), (Pane::Terminal, "Terminal"), (Pane::Search, "Search"), (Pane::History, "History"), (Pane::Devices, "Devices"), (Pane::Sdk, "SDK")];
            for (p, n) in panes {
                let on = self.pane == Some(p);
                let count = if p == Pane::Problems { self.all_problems().len() + self.java_note().is_some() as usize } else { 0 };
                let n = if count > 0 { format!("{n} {count}") } else { n.to_string() };
                if ui.selectable_label(on, n).clicked() { self.pane = if on { None } else { Some(p) }; if p == Pane::History && !on { self.show_history(None) } if p == Pane::Resources && !on { self.load_strings() } }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(b) = self.buffers.get(self.active) { let (l, c) = b.line_col(); ui.weak(format!("{l}:{c}")); }
                if self.project.as_ref().is_some_and(|p| p.indexing) { ui.weak("Indexing"); }
                if let Some(s) = self.lsp.values().map(|s| s.status()).find(|s| !s.is_empty()) { ui.weak(s); ui.spinner(); }
                if self.building() { ui.spinner(); }
                let bad = self.build_label.contains("failed");
                let mut t = RichText::new(&self.build_label);
                if bad { t = t.color(ui.visuals().error_fg_color) }
                ui.label(t);
            });
        });
    }

    fn welcome(&mut self, ui: &mut egui::Ui) {
        ui.add_space(ui.available_height() * 0.16);
        ui.vertical_centered(|ui| {
            ui.set_max_width(460.0);
            ui.label(RichText::new("Laghu").size(30.0).strong());
            ui.weak("Open an Android project, or start a new one.");
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.add_space(130.0);
                if ui.add(egui::Button::new(RichText::new("New project").color(Color32::WHITE)).fill(Color32::from_rgb(0xa8, 0x4a, 0x26))).clicked() { self.new_project() }
                if ui.button("Open…").clicked() { self.pick_folder() }
                if ui.button("SDK setup").clicked() { self.pane = Some(Pane::Sdk) }
            });
            ui.add_space(20.0);
            for r in self.cfg.recents.clone() {
                if ui.add(egui::Button::new((RichText::new(r.file_name().unwrap_or_default().to_string_lossy()).strong(), RichText::new(r.display().to_string()).weak())).frame(false)).clicked() {
                    if r.is_dir() { self.open_project(r) } else { self.notify("That folder no longer exists.", true); self.cfg.recents.retain(|x| x != &r); self.cfg.save() }
                }
            }
            if self.tools.sdk.is_none() { ui.add_space(12.0); ui.colored_label(ui.visuals().warn_fg_color, "No Android SDK found. Choose SDK setup to install one or set its folder."); }
        });
    }

    fn center(&mut self, ui: &mut egui::Ui) {
        if self.project.is_none() { self.welcome(ui); return }
        if self.buffers.is_empty() {
            ui.add_space(ui.available_height() * 0.3);
            ui.vertical_centered(|ui| { ui.weak(format!("Open a file from the tree, or press {} to find one.", self.ctx.format_shortcut(&cmd_shift(Key::O)))); });
            return;
        }
        self.active = self.active.min(self.buffers.len() - 1);
        let mut close = None;
        egui::ScrollArea::horizontal().id_salt("tabs").auto_shrink([false, true]).show(ui, |ui| ui.horizontal(|ui| {
            for (i, b) in self.buffers.iter().enumerate() {
                let t = if b.dirty() { format!("{} •", b.name()) } else { b.name() };
                let r = ui.selectable_label(i == self.active, t).on_hover_text(b.path.display().to_string());
                if r.clicked() { self.active = i }
                if r.middle_clicked() || ui.add(egui::Button::new(RichText::new("×").weak()).frame(false)).clicked() { close = Some(i) }
                ui.add_space(4.0);
            }
        }));
        if let Some(i) = close { self.close_buffer(i, false); if self.buffers.is_empty() { return } }
        if self.find.open { self.find_bar(ui) }
        let th = self.theme();
        let b = &self.buffers[self.active];
        if self.preview && b.lang == crate::syntax::Lang::Kotlin {
            use std::hash::{Hash, Hasher};
            let mut h = std::hash::DefaultHasher::new();
            b.text.hash(&mut h);
            let key = (b.path.clone(), b.text.len(), h.finish());
            if self.shown.key != key {
                if self.shown.key.0 != key.0 { (self.shown.picture, self.shown.error) = (None, String::new()) }
                self.shown.found = preview::find(&b.text);
                self.shown.key = key;
            }
            if !self.shown.found.is_empty() { egui::Panel::right("compose").resizable(true).default_size(300.0).show(ui, |ui| self.preview_panel(ui)); }
        }
        let b = &mut self.buffers[self.active];
        if b.conflict {
            ui.horizontal(|ui| {
                ui.colored_label(ui.visuals().warn_fg_color, "This file changed on disk.");
                if ui.button("Load the disk version").clicked() { b.reload() }
                if ui.button("Keep mine and overwrite").clicked() { if let Err(e) = b.save(true) { self.note = Some((e, true, Instant::now())) } }
            });
        }
        let left = git::conflicts(&b.text);
        if !left.is_empty() {
            ui.horizontal_wrapped(|ui| {
                let at = b.cursor_byte();
                // The conflict at the cursor, or the next one.
                let i = left.iter().position(|c| at < c.all.end).unwrap_or(0);
                let c = &left[i];
                ui.colored_label(ui.visuals().warn_fg_color, format!("Conflict {} of {} with {}", i + 1, left.len(), c.name));
                let ctx = ui.ctx().clone();
                if ui.button("Show").clicked() { b.show_at(&ctx, c.all.start) }
                if left.len() > 1 && ui.button("Next").clicked() { b.show_at(&ctx, left[(i + 1) % left.len()].all.start) }
                ui.separator();
                for (k, t) in [(Keep::Mine, "Keep current"), (Keep::Theirs, "Keep incoming"), (Keep::Both, "Keep both")] { if ui.button(t).clicked() { let t = git::resolve(&b.text, c, k); b.rewrite(&ctx, t, c.all.start) } }
            });
        }
        let is_layout = self.preview && b.path.parent().and_then(|p| p.file_name()).is_some_and(|d| d.to_string_lossy().starts_with("layout")) && b.path.extension().is_some_and(|e| e == "xml");
        let empty = Index::default();
        let ix = self.project.as_ref().map_or(&empty, |p| &p.index);
        if is_layout {
            let wide = if self.designer.on { 690.0 } else { 320.0 };
            let id = if self.designer.on { "design" } else { "preview" };
            if let Some(e) = egui::Panel::right(id).resizable(true).default_size(wide).show(ui, |ui| layout_panel(ui, &mut self.designer, b, &ix.resources, &mut self.preview_size)).inner { self.note = Some((e, true, Instant::now())) }
        }
        let server = lang_key(b.lang).and_then(|l| self.lsp.get_mut(l));
        // While a server is reading the file, its errors replace those of the last build.
        let live = server.as_ref().is_some_and(|s| s.ready);
        let probs: Vec<Problem> = if live { server.as_ref().unwrap().problems(&b.path) } else { self.problems.iter().filter(|p| p.file == b.path).cloned().collect() };
        let path = b.path.clone();
        let mut marks = Marks {
            breaks: self.dbg.breaks.get(&path).cloned().unwrap_or_default(), toggled: false,
            live: self.dbg.attached.then(|| self.dbg.live.iter().filter(|l| l.0 == path).map(|l| l.1).collect()),
            exec: self.dbg.exec.as_ref().filter(|e| e.0 == path).map(|e| e.1),
        };
        egui::CentralPanel::no_frame().show(ui, |ui| b.show(ui, &th, ix, &self.lib, &probs, &mut marks));
        if let Some(s) = server {
            if s.sync(&b.path, &b.text, false) { self.ctx.request_repaint_after(Duration::from_millis(120)) }
            if std::mem::take(&mut b.ask) && s.can("completionProvider") { let at = b.cursor_byte(); s.query(Ask::Complete { path: b.path.clone(), at }, &b.path, &b.text, at) }
            if let Some(at) = b.hover.take() && s.can("hoverProvider") { s.query(Ask::Hover(b.path.clone(), at), &b.path, &b.text, at) }
            if let Some((line, raw)) = b.picked.take() { s.resolve(&b.path, line, raw) }
        }
        let open: Vec<PathBuf> = self.buffers.iter().map(|b| b.path.clone()).collect();
        for s in self.lsp.values_mut() { s.keep(|p| open.iter().any(|o| o == p)) }
        let (toggled, now) = (marks.toggled, marks.breaks);
        if now.is_empty() { self.dbg.breaks.remove(&path); } else if self.dbg.breaks.get(&path) != Some(&now) { self.dbg.breaks.insert(path, now); }
        if toggled { self.breaks_changed() }
    }

    fn find_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = self.ctx.clone();
        let Some(b) = self.buffers.get_mut(self.active) else { return };
        let f = &mut self.find;
        let (mut step, mut one, mut all) = (0i32, false, false);
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut f.query).hint_text("Find").desired_width(220.0));
            if f.focus { r.request_focus(); f.focus = false }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) { step = if ui.input(|i| i.modifiers.shift) { -1 } else { 1 }; f.focus = true }
            if ui.input(|i| i.key_pressed(Key::Escape)) { f.open = false }
            ui.checkbox(&mut f.case, "Match case");
            if ui.button("Previous").clicked() { step = -1 }
            if ui.button("Next").clicked() { step = 1 }
            ui.add(egui::TextEdit::singleline(&mut f.with).hint_text("Replace with").desired_width(160.0));
            one = ui.button("Replace").clicked();
            all = ui.button("Replace all").clicked();
            if ui.button("×").clicked() { f.open = false }
            if !f.query.is_empty() { let n = project::search_regex(&f.query, f.case, false, false).map_or(0, |r| r.find_iter(&b.text).count()); ui.weak(match n { 0 => "No matches".into(), 1 => "1 match".into(), n => format!("{n} matches") }); }
        });
        if f.query.is_empty() { return }
        let Ok(re) = project::search_regex(&f.query, f.case, false, false) else { return };
        if all { b.text = re.replace_all(&b.text, regex::NoExpand(&f.with)).to_string() }
        if one {
            if re.find(b.selection()).is_some_and(|m| m.range() == (0..b.selection().len())) {
                let end = b.text.char_indices().nth(b.cursor).map_or(b.text.len(), |x| x.0);
                let start = end - b.selection().len();
                let (a, z) = (b.text[..start].chars().count(), b.text[..end].chars().count());
                let with = f.with.clone();
                b.replace(&ctx, a, z, &with);
            }
            step = 1;
        }
        if step != 0 {
            let at = b.text.char_indices().nth(b.cursor).map_or(b.text.len(), |x| x.0);
            let m: Vec<_> = re.find_iter(&b.text).map(|m| m.range()).collect();
            let next = if step > 0 { m.iter().find(|r| r.start >= at).or(m.first()) } else { m.iter().rev().find(|r| r.end < at).or(m.last()) };
            if let Some(r) = next.cloned() { b.select(&ctx, r); f.focus = false }
        }
    }
}

fn lang_key(l: crate::syntax::Lang) -> Option<&'static str> { match l { crate::syntax::Lang::Kotlin => Some("kotlin"), crate::syntax::Lang::Java => Some("java"), _ => None } }

// ---- Profiler ----
impl App {
    pub fn profiling(&self) -> bool { self.jobs.values().any(|(w, _)| matches!(w, Work::Profile)) }
    pub fn start_profile(&mut self) {
        let Some((adb, serial, app)) = self.app_on_device() else { return };
        self.stop_profile();
        (self.prof.live, self.prof.out) = (profile::Live::default(), Console::default());
        (self.prof.serial, self.prof.app) = (serial.clone(), app.clone());
        self.spawn(Work::Profile, sdk::adb(&adb, &serial, &["shell", &profile::script(&app)]));
    }
    pub fn stop_profile(&mut self) {
        let ids: Vec<JobId> = self.jobs.iter().filter(|(_, (w, _))| matches!(w, Work::Profile)).map(|(i, _)| *i).collect();
        for i in ids { if let Some((_, j)) = self.jobs.remove(&i) { j.stop() } }
    }
    pub fn record_cpu(&mut self, secs: u32) {
        let Some((adb, serial, app)) = self.app_on_device() else { return };
        self.prof.turn += 1;
        let t = self.prof.turn;
        self.prof.busy = format!("Recording {secs} seconds. Use the app now.");
        self.task(move || Msg::Cpu(t, profile::record(&adb, &serial, &app, secs)));
    }
    pub fn dump_heap(&mut self) {
        let Some((adb, serial, app)) = self.app_on_device() else { return };
        self.prof.turn += 1;
        let t = self.prof.turn;
        self.prof.busy = "Reading the app's memory".into();
        self.forget_dump();
        let f = std::env::temp_dir().join(format!("laghu-{}-{t}.hprof", std::process::id()));
        self.prof.dump = Some(f.clone());
        self.task(move || Msg::Heap(t, profile::dump(&adb, &serial, &app, &f)));
    }
    /// A dump holds whatever the app had in memory, so it is not left lying around.
    fn forget_dump(&mut self) { self.prof.heap = None; if let Some(f) = self.prof.dump.take() { let _ = std::fs::remove_file(f); } }
    /// Opens the source of a name such as `com.example.Foo.bar`, if it is in this project.
    pub fn open_method(&mut self, name: &str) {
        let mut parts = name.rsplit('.');
        let (m, c) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let c = c.split('$').next().unwrap_or(c);
        let Some(p) = &self.project else { return };
        let s = p.index.symbols.iter().find(|s| s.name == m && (s.container.ends_with(c) || s.file.file_stem().is_some_and(|f| f == c || c.strip_suffix("Kt").is_some_and(|c| f == c))));
        match s.map(|s| (s.file.clone(), s.line)) { Some((f, l)) => self.open_file(&f, Some((l, 1))), None => self.notify(format!("{name} is not in this project's source."), false) }
    }
}

// ---- Resources ----
impl App {
    pub fn res_dir(&self) -> Option<PathBuf> { Some(self.current_module()?.dir.join("src/main/res")) }
    /// Changes a file. An open one changes in the editor, so that it can be undone there, and other unsaved edits in it stay unsaved.
    pub fn put_text(&mut self, f: &Path, new: String) -> Result<(), String> {
        let Some(b) = self.buffers.iter_mut().find(|b| b.path == f) else { return std::fs::create_dir_all(f.parent().unwrap()).and_then(|_| std::fs::write(f, new)).map_err(|e| format!("Could not save {}: {e}", f.display())) };
        let clean = !b.dirty();
        let at = b.cursor_byte().min(new.len());
        let at = (0..=at).rev().find(|i| new.is_char_boundary(*i)).unwrap_or(0);
        b.rewrite(&self.ctx, new, at);
        if clean { b.save(false).map(|_| ()) } else { Ok(()) }
    }
    pub fn load_strings(&mut self) {
        if let Some(d) = self.res_dir() { self.res.table = res::table(&d) }
        self.res.pictures.clear();
    }
    /// Sets or removes a string in one language, in the file that has it already or in `strings.xml`.
    pub fn set_string(&mut self, key: &str, lang: usize, value: Option<&str>) -> bool {
        let t = &self.res.table;
        let Some(l) = t.langs.get(lang) else { return false };
        let had = t.rows.iter().find(|r| r.key == key).and_then(|r| r.cells.get(lang)?.as_ref()).map(|c| c.1.clone());
        let file = had.unwrap_or_else(|| t.dir.join(if l.is_empty() { "values".into() } else { format!("values-{l}") }).join("strings.xml"));
        let old = if file.exists() { match self.text_of(&file) { Ok(t) => t, Err(e) => { self.notify(e, true); return false } } } else { String::new() };
        let done = res::set(&old, key, value).and_then(|new| self.put_text(&file, new));
        match done { Ok(()) => { self.load_strings(); self.reindex(); self.refresh_git(); true } Err(e) => { self.notify(e, true); false } }
    }
    pub fn import_vector(&mut self, from: &Path) {
        let v = std::fs::read_to_string(from).map_err(|e| e.to_string()).and_then(|t| vector::svg(&t));
        match v {
            Ok((v, left)) => {
                let mut name: String = from.file_stem().unwrap_or_default().to_string_lossy().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
                if res::name_error(&name, true).is_some() { name.insert_str(0, "ic_") }
                let (size, rgba) = vector::draw(&v, 192);
                let picture = self.ctx.load_texture("vector", egui::ColorImage::from_rgba_unmultiplied(size, &rgba), egui::TextureOptions::LINEAR);
                // Icons are 24 dp, and other sizes are kept if they are sensible.
                let big = v.size[0].max(v.size[1]);
                let size = if (8.0..=400.0).contains(&big) { v.size } else { v.size.map(|s| (s / big * 24.0).max(1.0)) };
                self.dialog = Some(Dialog::Vector { v, left, name, size, picture, error: String::new() });
            }
            Err(e) => self.notify(e, true),
        }
    }
    /// The picture of a drawable. None if it is of a kind that is not drawn here.
    pub fn picture(&mut self, f: &Path) -> Option<egui::TextureHandle> {
        if let Some(p) = self.res.pictures.get(f) { return p.clone() }
        let img = match f.extension().and_then(|e| e.to_str()) {
            Some("png") => png_image(f),
            Some("xml") => std::fs::read_to_string(f).ok().and_then(|t| vector::read(&t, &self.project.as_ref()?.index.resources)).map(|v| { let (s, b) = vector::draw(&v, 96); egui::ColorImage::from_rgba_unmultiplied(s, &b) }),
            _ => None,
        };
        let t = img.map(|i| self.ctx.load_texture(f.display().to_string(), i, egui::TextureOptions::LINEAR));
        self.res.pictures.insert(f.into(), t.clone());
        t
    }
}
/// Reads a PNG file and makes it small enough for a list.
fn png_image(f: &Path) -> Option<egui::ColorImage> {
    let mut d = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(f).ok()?));
    d.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut r = d.read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size().filter(|n| *n < 100_000_000)?];
    let i = r.next_frame(&mut buf).ok()?;
    let n = i.color_type.samples();
    let (w, h) = (i.width as usize, i.height as usize);
    let step = w.max(h).div_ceil(192).max(1);
    let px = (0..h).step_by(step).flat_map(|y| (0..w).step_by(step).map(move |x| (x, y))).map(|(x, y)| { let p = &buf[y * i.line_size + x * n..][..n]; if n == 2 { egui::Color32::from_rgba_unmultiplied(p[0], p[0], p[0], p[1]) } else { egui::Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3]) } }).collect();
    Some(egui::ColorImage::new([w.div_ceil(step), h.div_ceil(step)], px))
}

// ---- Project helpers ----
impl App {
    fn build_file(m: &Module) -> Option<PathBuf> { ["build.gradle.kts", "build.gradle"].iter().map(|f| m.dir.join(f)).find(|f| f.is_file()) }
    pub fn libraries_dialog(&mut self) {
        let Some(file) = self.current_module().and_then(|m| Self::build_file(&m)) else { self.notify("This module has no build file.", true); return };
        self.res.latest.clear();
        self.dialog = Some(Dialog::Libraries { file, conf: "implementation".into(), add: String::new(), error: String::new() });
    }
    pub fn permissions_dialog(&mut self) {
        let Some(file) = self.current_module().map(|m| m.dir.join("src/main/AndroidManifest.xml")).filter(|f| f.is_file()) else { self.notify("This module has no manifest.", true); return };
        self.dialog = Some(Dialog::Permissions { file, filter: String::new(), error: String::new() });
    }
    /// Looks up the newest version of each library, a few at a time.
    pub fn look_up(&mut self, ids: Vec<(String, Option<String>)>) {
        for (id, _) in &ids { self.res.latest.insert(id.clone(), None); }
        let ids = Arc::new(Mutex::new(ids));
        for _ in 0..4 {
            let (ids, tx, ctx) = (ids.clone(), self.tx.clone(), self.ctx.clone());
            std::thread::spawn(move || loop {
                let Some((id, now)) = ids.lock().unwrap().pop() else { break };
                let v = deps::latest(&id, now.as_deref());
                let _ = tx.send(Msg::Latest(id, v));
                ctx.request_repaint();
            });
        }
    }
    /// The package of the app's own classes, and where its sources are.
    fn sources(&self) -> Option<(String, PathBuf)> {
        let m = self.current_module()?;
        let t = std::fs::read_to_string(Self::build_file(&m)?).ok()?;
        let ns = regex::Regex::new(r#"\bnamespace\s*=?\s*["']([\w.]+)"#).unwrap().captures(&t)?[1].to_string();
        let main = m.dir.join("src/main");
        let root = ["kotlin", "java"].iter().map(|d| main.join(d)).find(|d| d.join(ns.replace('.', "/")).is_dir()).unwrap_or(main.join("java"));
        Some((ns, root))
    }
    pub fn activity_dialog(&mut self, dir: Option<PathBuf>) {
        let (Some((ns, root)), Some(m)) = (self.sources(), self.current_module()) else { self.notify("The build file of this module has no namespace.", true); return };
        let t = Self::build_file(&m).and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
        let ui = if t.contains("compose") { deps::Ui::Compose } else if t.contains("appcompat") || t.contains("material") { deps::Ui::Xml } else { deps::Ui::Plain };
        let java = ui != deps::Ui::Compose && !self.project.as_ref().unwrap().index.files.iter().any(|f| f.starts_with(&m.dir) && f.extension().is_some_and(|e| e == "kt"));
        self.dialog = Some(Dialog::NewActivity { dir: dir.filter(|d| d.starts_with(&root)).unwrap_or(root.join(ns.replace('.', "/"))), name: String::new(), ui, java, error: String::new() });
    }
    /// Writes the class, its layout and the entry in the manifest. Checks everything before it changes anything.
    pub fn new_activity(&mut self, dir: &Path, name: &str, ui: deps::Ui, java: bool) -> Result<(), String> {
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) || !name.chars().all(|c| c.is_ascii_alphanumeric()) { return Err("The name starts with a capital letter and has only letters and digits, such as DetailActivity.".into()) }
        let (Some((ns, root)), Some(m)) = (self.sources(), self.current_module()) else { return Err("The build file has no namespace.".into()) };
        let pkg = dir.strip_prefix(&root).map(|p| p.to_string_lossy().replace(['/', '\\'], ".")).unwrap_or(ns.clone());
        let s = deps::screen(name, &pkg, &ns, ui, java);
        let code = dir.join(format!("{name}.{}", if java { "java" } else { "kt" }));
        let layout = s.layout.map(|(f, t)| (m.dir.join("src/main/res/layout").join(f), t));
        if ["kt", "java"].iter().any(|e| dir.join(format!("{name}.{e}")).exists()) || layout.as_ref().is_some_and(|l| l.0.exists()) { return Err("A class or layout with this name exists already.".into()) }
        let manifest = m.dir.join("src/main/AndroidManifest.xml");
        let full = match pkg.strip_prefix(&ns) { Some(p) if p.is_empty() || p.starts_with('.') => format!("{p}.{name}"), _ => format!("{pkg}.{name}") };
        let entry = deps::add_activity(&self.text_of(&manifest)?, &full)?;
        self.put_text(&code, s.code)?;
        if let Some((f, t)) = layout { self.put_text(&f, t)? }
        self.put_text(&manifest, entry)?;
        self.reindex();
        self.refresh_git();
        self.open_file(&code, None);
        Ok(())
    }
}

// ---- Tests ----
impl App {
    pub fn run_tests(&mut self, run: testing::Run) {
        if self.building() { self.notify("A build is already running.", true); return }
        let args = run.args();
        self.tests.run = Some(run.clone());
        // Files carry whole seconds on some disks.
        let since = std::time::SystemTime::now() - Duration::from_secs(1);
        self.gradle(&args.iter().map(String::as_str).collect::<Vec<_>>(), After::Tests { run, since });
    }
    /// Runs the test at the cursor, or all tests of the open file.
    pub fn run_test_here(&mut self, whole: bool) {
        let Some(b) = self.buffers.get(self.active) else { return };
        let Some((class, method)) = testing::at(&b.text, b.lang, if whole { 0 } else { b.cursor_byte() }) else { self.notify("There are no tests in this file.", true); return };
        let path = b.path.clone();
        let Some(m) = self.project.as_ref().and_then(|p| p.modules.iter().filter(|m| path.starts_with(&m.dir)).max_by_key(|m| m.dir.components().count())).cloned() else { return };
        let device = path.strip_prefix(&m.dir).is_ok_and(|p| p.starts_with("src/androidTest") || p.components().nth(1).is_some_and(|c| c.as_os_str().to_string_lossy().starts_with("androidTest")));
        if device && !self.devices.iter().any(|d| d.serial == self.serial && d.state == "device") { self.notify("This test runs on a device. Connect a phone or start an emulator.", true); self.pane = Some(Pane::Devices); return }
        let variant = if m.variants.contains(&self.variant) { self.variant.clone() } else { m.variants.iter().find(|v| v.to_lowercase().ends_with("debug")).or(m.variants.first()).cloned().unwrap_or_default() };
        let only = match method.filter(|_| !whole) { Some(t) => format!("{class}#{t}"), None => class };
        self.run_tests(testing::Run { module: m.name, dir: m.dir, variant, serial: device.then(|| self.serial.clone()), only: vec![only] });
    }
    fn module_tests(&mut self) {
        let Some(m) = self.current_module() else { return };
        self.run_tests(testing::Run { module: m.name, dir: m.dir, variant: self.variant.clone(), serial: None, only: vec![] });
    }
    /// Opens the source of a test, at the line that failed if there is one.
    pub fn open_test(&mut self, c: &testing::Case) {
        let outer = c.class.split('$').next().unwrap_or("");
        let (pkg, name) = outer.rsplit_once('.').unwrap_or(("", outer));
        let Some(p) = &self.project else { return };
        let folder = pkg.replace('.', "/");
        let mut files: Vec<&PathBuf> = p.index.symbols.iter().filter(|s| s.name == name).map(|s| &s.file).collect();
        files.sort_by_key(|f| !f.parent().is_some_and(|d| d.ends_with(&folder)));
        let Some(f) = files.first().map(|f| f.to_path_buf()) else { self.notify(format!("The source of {name} was not found."), true); return };
        let line = testing::line(&c.detail, &f.file_name().unwrap_or_default().to_string_lossy())
            .or_else(|| std::fs::read_to_string(&f).ok()?.lines().position(|l| l.contains(&format!("fun {}(", c.name)) || l.contains(&format!("fun `{}`", c.name)) || l.contains(&format!("void {}(", c.name))).map(|i| i + 1));
        self.open_file(&f, line.map(|l| (l, 1)));
    }
}

// ---- Layout editor ----
/// The layout beside its XML, with a palette and the attributes of the selected view when editing is on. Returns an error to show.
fn layout_panel(ui: &mut egui::Ui, d: &mut Designer, b: &mut Buffer, res: &std::collections::HashMap<String, String>, size: &mut usize) -> Option<String> {
    const SIZES: [(&str, f32, f32); 4] = [("Phone", 411.0, 891.0), ("Small phone", 360.0, 640.0), ("Phone, landscape", 891.0, 411.0), ("Tablet", 1280.0, 800.0)];
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("screen").selected_text(SIZES[*size].0).show_ui(ui, |ui| for (i, s) in SIZES.iter().enumerate() { ui.selectable_value(size, i, s.0); });
        ui.toggle_value(&mut d.on, "Edit layout").on_hover_text("Drag views in, move and resize them, and change their attributes");
        ui.weak("Approximate");
    });
    let v = match layout::parse(&b.text) {
        Ok(v) => v,
        Err(e) => { (d.grab, d.draft) = (None, None); ui.colored_label(ui.visuals().warn_fg_color, format!("Preview is waiting for valid XML: {e}")); return None }
    };
    let sel = layout::around(&v, b.cursor_byte());
    let mut edits: Vec<Edit> = vec![];
    let mut pick = None;
    if d.on {
        egui::Panel::left("palette").resizable(false).exact_size(112.0).show(ui, |ui| egui::ScrollArea::vertical().show(ui, |ui| {
            let mut group = "";
            for (i, n) in design::PALETTE.iter().enumerate() {
                if n.group != group { group = n.group; ui.add_space(4.0); ui.weak(group); }
                let r = ui.add(egui::Button::new(n.label).sense(egui::Sense::click_and_drag()).min_size(egui::vec2(96.0, 0.0)));
                r.dnd_set_drag_payload(i);
                // A click puts the view at the end of the selected container.
                if r.clicked() {
                    let mut at = sel.unwrap_or(&v);
                    while !design::place(&at.tag).is_some_and(|p| p != design::Place::One || at.kids.is_empty()) { match layout::parent(&v, at.at) { Some(p) => at = p, None => break } }
                    edits.push(Edit::Drop { what: design::What::New(i), parent: at.at, before: None, spot: Default::default() });
                }
                r.on_hover_text(if n.needs.is_empty() { format!("{}. Drag it onto the layout.", n.tag) } else { format!("{}. Your app needs the {} library.", n.tag, n.needs) });
            }
        }));
        if let Some(sel) = sel { egui::Panel::right("attributes").resizable(true).default_size(276.0).min_size(180.0).show(ui, |ui| egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| attributes(ui, d, b, &v, sel, res, &mut edits, &mut pick))); }
    }
    let s = SIZES[*size];
    match layout::show(ui, &v, res, egui::vec2(s.1, s.2), sel.map(|s| s.at), d.on.then_some(&mut d.grab)) { Some(layout::Act::Pick(at)) => pick = Some(at), Some(layout::Act::Edit(e)) => edits.push(e), None => {} }
    // An attribute that was still being typed when something else was clicked counts too, and comes first.
    if (!edits.is_empty() || pick.is_some()) && let Some((path, at, name, value)) = d.draft.take() && path == b.path && !edits.iter().any(|e| matches!(e, Edit::Set { name: n, .. } if *n == name)) {
        if design::attrs(&b.text, at).iter().find(|a| a.name == name).map_or("", |a| &a.value) != value { edits.insert(0, Edit::Set { at, name, value }) }
    }
    let mut error = None;
    while !edits.is_empty() {
        let e = edits.remove(0);
        match design::apply(&b.text, &e) {
            Ok((t, at)) => {
                let (old, new) = (design::starts(&b.text), design::starts(&t));
                let f = |a: usize| old.iter().position(|o| *o == a).and_then(|i| new.get(i)).copied().unwrap_or(a);
                for e in &mut edits { e.follow(f) }
                pick = pick.map(f);
                if t != b.text { b.rewrite(ui.ctx(), t, at) }
            }
            Err(e) => error = Some(e),
        }
    }
    if let Some(p) = pick { b.show_at(ui.ctx(), p) }
    error
}
#[allow(clippy::too_many_arguments)]
fn attributes(ui: &mut egui::Ui, d: &mut Designer, b: &Buffer, root: &layout::View, v: &layout::View, res: &std::collections::HashMap<String, String>, edits: &mut Vec<Edit>, pick: &mut Option<usize>) {
    use design::Place;
    let n = design::names(&b.text);
    let have = design::attrs(&b.text, v.at);
    let up = layout::parent(root, v.at);
    let how = up.and_then(|p| design::place(&p.tag));
    ui.horizontal(|ui| {
        ui.strong(&v.tag);
        if let Some(p) = up {
            if ui.small_button("Select parent").clicked() { *pick = Some(p.at) }
            if ui.small_button("Delete view").clicked() { edits.push(Edit::Delete { at: v.at }) }
        }
    });
    let t = v.tag.as_str();
    let image = t.contains("Image") || t == "FloatingActionButton";
    let texts = !image && design::place(t).is_none() && ["Text", "Button", "Check", "Switch", "Chip"].iter().any(|x| t.contains(x));
    let mut rows = vec!["id", "layout_width", "layout_height"];
    if texts { rows.extend(["text"]); if t.contains("Edit") { rows.extend(["hint", "inputType"]) } rows.extend(["textSize", "textColor", "textStyle"]) }
    if image { rows.extend(["src", "contentDescription", "scaleType"]) }
    if design::place(t) == Some(Place::Line) { rows.push("orientation") }
    if texts || design::place(t) == Some(Place::Line) { rows.push("gravity") }
    if how == Some(Place::Line) { rows.push("layout_weight") }
    if matches!(how, Some(Place::Line | Place::Stack)) { rows.push("layout_gravity") }
    rows.extend(["layout_margin", "padding", "background", "visibility"]);
    let mut rows: Vec<String> = rows.into_iter().map(|r| n.of(r)).collect();
    // Everything else that is set, apart from the ties shown below.
    let ties = if how == Some(Place::Constraint) { layout::EDGES.as_slice() } else { &[] };
    let tie = |name: &str| ties.iter().any(|e| e.iter().any(|(k, _)| name.rsplit(':').next() == Some(k)));
    rows.extend(have.iter().filter(|a| !rows.contains(&a.name) && !tie(&a.name)).map(|a| a.name.clone()).collect::<Vec<_>>());
    egui::Grid::new(("attributes", v.at)).num_columns(3).show(ui, |ui| {
        for name in rows {
            let old = have.iter().find(|a| a.name == name).map_or(String::new(), |a| a.value.clone());
            let short = name.rsplit(':').next().unwrap_or(&name).to_string();
            ui.label(if name.starts_with(&format!("{}:", n.android)) { short.trim_start_matches("layout_") } else { &name }).on_hover_text(&name);
            let mine = |d: &Designer| d.draft.as_ref().is_some_and(|x| x.1 == v.at && x.2 == name && x.0 == b.path);
            let mut now = if mine(d) { d.draft.as_ref().unwrap().3.clone() } else { old.clone() };
            let r = ui.add_sized([150.0, 20.0], egui::TextEdit::singleline(&mut now).id_salt((&name, v.at)));
            if r.changed() { d.draft = Some((b.path.clone(), v.at, name.clone(), now.clone())) }
            if r.lost_focus() && mine(d) {
                d.draft = None;
                if now != old && !ui.input(|i| i.key_pressed(Key::Escape)) { edits.push(Edit::Set { at: v.at, name: name.clone(), value: now }) }
            }
            let c = choices(&short, how, res);
            if !c.is_empty() { ui.menu_button("▾", |ui| egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| for x in c { if ui.button(&x).clicked() { d.draft = None; edits.push(Edit::Set { at: v.at, name: name.clone(), value: x }); ui.close() } })); }
            ui.end_row();
        }
        let ids: Vec<&str> = up.map_or(vec![], |p| p.kids.iter().filter(|k| k.at != v.at).filter_map(|k| k.attrs.get("id")?.rsplit('/').next()).collect());
        for (side, edge) in ties.iter().enumerate() {
            const SIDES: [&str; 4] = ["Start", "Top", "End", "Bottom"];
            let say = |k: &str, to: &str| format!("{} of {}", if k.contains("Baseline") { "Baseline" } else { SIDES.iter().find(|s| k.ends_with(&format!("_to{s}Of"))).copied().unwrap_or(if k.ends_with("LeftOf") { "Left" } else { "Right" }) }, to.rsplit('/').next().unwrap_or(to));
            let cur = have.iter().find_map(|a| { let k = a.name.rsplit(':').next()?; edge.iter().find(|e| e.0 == k).map(|e| say(e.0, &a.value)) });
            ui.label(format!("{} tied to", SIDES[side]));
            ui.menu_button(cur.as_deref().unwrap_or("nothing"), |ui| {
                if ui.button("nothing").clicked() { edits.push(Edit::Tie { at: v.at, side, to: None }); ui.close() }
                // The first two entries are the start and end, or top and bottom, of the target.
                for (i, to) in std::iter::once("parent".to_string()).chain(ids.iter().map(|i| format!("@id/{i}"))).enumerate() { for (k, _) in &edge[..2] {
                    // Inside its parent a view can only lean on the same side.
                    if i == 0 && k.trim_start_matches("layout_constraint") != format!("{0}_to{0}Of", SIDES[side]) { continue }
                    if ui.button(say(k, &to)).clicked() { edits.push(Edit::Tie { at: v.at, side, to: Some((k, to.clone())) }); ui.close() }
                } }
            });
            ui.end_row();
        }
    });
}
/// Values worth offering for an attribute.
fn choices(name: &str, how: Option<design::Place>, res: &std::collections::HashMap<String, String>) -> Vec<String> {
    let fixed: &[&str] = match name {
        "layout_width" | "layout_height" => if matches!(how, Some(design::Place::Line | design::Place::Constraint)) { &["match_parent", "wrap_content", "0dp"] } else { &["match_parent", "wrap_content"] },
        "orientation" => &["vertical", "horizontal"],
        "visibility" => &["visible", "invisible", "gone"],
        "gravity" | "layout_gravity" => &["start", "end", "top", "bottom", "center", "center_horizontal", "center_vertical"],
        "textStyle" => &["normal", "bold", "italic"],
        "inputType" => &["text", "textMultiLine", "textEmailAddress", "textPassword", "number", "phone"],
        "scaleType" => &["fitCenter", "centerCrop", "centerInside", "fitXY", "center"],
        _ => &[],
    };
    let kind = match name { "text" | "hint" | "contentDescription" | "title" => "@string/", "textColor" | "background" => "@color/", "textSize" | "layout_margin" | "padding" => "@dimen/", _ => return fixed.iter().map(|s| s.to_string()).collect() };
    let mut v: Vec<String> = res.keys().filter(|k| k.starts_with(kind)).take(500).cloned().collect();
    v.sort();
    v
}

// ---- Compose preview ----
impl App {
    /// Builds and installs the app, runs one preview on the chosen device and brings back the picture.
    pub fn render_preview(&mut self, p: preview::Preview) {
        let Some(b) = self.buffers.get(self.active) else { return };
        let method = format!("{}.{}", preview::class(&b.text, &b.path.file_stem().unwrap_or_default().to_string_lossy()), p.method);
        // The previews of a library run inside an app that uses it.
        let Some(module) = self.current_module().filter(|m| m.app).or_else(|| self.project.as_ref()?.modules.iter().find(|m| m.app).cloned()) else { self.notify("Previews need an app module.", true); return };
        if !self.devices.iter().any(|d| d.serial == self.serial && d.state == "device") { self.notify("Previews are drawn by a device. Connect a phone or start an emulator.", true); self.pane = Some(Pane::Devices); return }
        if self.building() { self.notify("A build is already running.", true); return }
        let (variant, serial) = (self.variant.clone(), self.serial.clone());
        self.shown.turn += 1;
        self.shown.method = method.clone();
        self.shown.on = self.devices.iter().find(|d| d.serial == serial).map_or(serial.clone(), |d| if d.model.is_empty() { d.serial.clone() } else { d.model.clone() });
        let was = self.module.clone();
        self.module = module.name.clone();
        self.build_variant(After::Preview { module, variant, serial, method, provider: p.provider });
        self.module = was;
        // Saving can fail, and then no build starts.
        self.shown.busy = self.building();
    }
    fn preview_panel(&mut self, ui: &mut egui::Ui) {
        let mut run = None;
        let line = self.buffers[self.active].line_col().0;
        // The preview at the cursor, or the last one above it.
        let at = self.shown.found.iter().rposition(|p| p.from <= line).unwrap_or(0);
        ui.horizontal(|ui| {
            let cur = &self.shown.found[at];
            let mut go = None;
            egui::ComboBox::from_id_salt("previews").selected_text(&cur.label).show_ui(ui, |ui| for (i, p) in self.shown.found.iter().enumerate() { if ui.selectable_label(i == at, &p.label).clicked() { go = Some(p.line) } });
            if let Some(l) = go { self.buffers[self.active].goto = Some((l, 1)) }
            if ui.add_enabled(!self.shown.busy, egui::Button::new("Show")).on_hover_text("Builds the app, installs it on the chosen device and runs this preview there").clicked() { run = Some(cur.clone()) }
            if self.shown.busy { ui.spinner(); }
        });
        if !self.shown.error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, &self.shown.error); }
        if let Some(t) = &self.shown.picture {
            ui.weak(format!("{} on {}", self.shown.method.rsplit('.').next().unwrap_or(""), self.shown.on));
            ui.add(egui::Image::new(t).shrink_to_fit());
        } else if self.shown.error.is_empty() { ui.weak("Press Show to draw this preview on the chosen device."); }
        if let Some(p) = run { self.render_preview(p) }
    }
}

// ---- Inspector ----
impl App {
    fn look(&mut self, f: impl FnOnce(At, Tools) -> Result<Got, String> + Send + 'static) {
        if self.insp.busy { return }
        let Some((adb, serial, app)) = self.app_on_device() else { return };
        let at = At { adb, serial, app };
        // Another device or app starts afresh.
        if self.insp.at.as_ref().is_some_and(|o| o.serial != at.serial || o.app != at.app) { self.insp = Inspector { look: self.insp.look, turn: self.insp.turn, ..Default::default() } }
        self.insp.at = Some(at.clone());
        self.insp.turn += 1;
        self.insp.busy = true;
        let (t, tools) = (self.insp.turn, self.tools.clone());
        self.task(move || Msg::Inspect(t, f(at, tools)));
    }
    pub fn look_at_screen(&mut self) { self.look(|at, _| Ok(Got::Screen(inspect::screen(&at)?))) }
    pub fn look_at_files(&mut self, dir: String) { self.look(move |at, _| Ok(Got::Files(dir.clone(), inspect::list(&at, &dir)?))) }
    pub fn look_at_dbs(&mut self) { self.look(|at, _| Ok(Got::Dbs(inspect::databases(&at)?))) }
    pub fn view_app_file(&mut self, path: String, size: u64) {
        if size > 1 << 20 { self.notify("This file is too large to show. Save it to this computer instead.", true); return }
        self.look(move |at, _| { let b = inspect::read(&at, &path)?; match String::from_utf8(b) { Ok(t) if !t.contains('\0') => Ok(Got::Text(path, t)), _ => Err("This file is not text. Save it to this computer instead.".into()) } })
    }
    pub fn save_app_file(&mut self, path: String, to: PathBuf) { self.look(move |at, _| { std::fs::write(&to, inspect::read(&at, &path)?).map_err(|e| e.to_string())?; Ok(Got::Saved(format!("Saved {}", to.display()))) }) }
    pub fn open_db(&mut self, path: String) {
        self.insp.look = Look::Data;
        self.look(move |at, t| {
            let s = inspect::sqlite(&t).ok_or("Reading databases needs sqlite3, which comes with the SDK's platform-tools.")?;
            let d = inspect::Db::open(&at, &path, s)?;
            let first = d.tables.first().cloned().map(|t| d.page(&t, 0, PAGE).map(|r| (t, r))).transpose()?;
            Ok(Got::Db(d, first))
        })
    }
    /// Shows a page of a table, or the result of a statement that only reads. `fresh` copies the database again first.
    pub fn read_db(&mut self, what: String, page: Option<usize>, fresh: bool) {
        if self.insp.busy { return }
        let Some(mut d) = self.insp.db.take() else { return };
        self.insp.page = page.unwrap_or(0);
        self.look(move |_, _| {
            let r = if fresh { d.refresh() } else { Ok(()) }.and_then(|_| match page { Some(p) => d.page(&what, p * PAGE, PAGE), None => d.query(&what) });
            Ok(match r { Ok(r) => Got::Rows(d, if page.is_some() { what } else { String::new() }, r), Err(e) => Got::Failed(d, e) })
        })
    }
    /// Carries out a change the person has confirmed.
    pub fn change_app(&mut self, c: Change) {
        if self.insp.busy { self.notify("Wait for the current step to finish, then try again.", true); return }
        // The chosen device can change by itself, such as when a phone is unplugged. A change only goes where it was shown.
        let shown = match &c { Change::Sql(_) => self.insp.db.as_ref().map(|d| &d.at), _ => self.insp.at.as_ref() }.cloned();
        let Some((_, serial, app)) = self.app_on_device() else { return };
        if shown.is_none_or(|a| a.serial != serial || a.app != app) { self.notify("The chosen device or app is no longer the one you were looking at, so nothing was changed.", true); return }
        match c {
            Change::Sql(sql) => {
                let Some(mut d) = self.insp.db.take() else { return };
                let (table, page) = (self.insp.table.clone(), self.insp.page);
                self.look(move |_, _| {
                    if let Err(e) = d.change(&sql) { return Ok(Got::Failed(d, e)) }
                    let t = if d.tables.contains(&table) { Some(table) } else { d.tables.first().cloned() };
                    let r = match &t { Some(t) => d.page(t, page * PAGE, PAGE), None => Ok(Default::default()) };
                    Ok(match r { Ok(r) => Got::Rows(d, t.unwrap_or_default(), r), Err(e) => Got::Failed(d, e) })
                })
            }
            Change::Write(p, b) => self.look(move |at, _| { inspect::write(&at, &p, &b)?; Ok(Got::Changed(format!("Wrote {p}"))) }),
            Change::Delete(p) => self.look(move |at, _| { inspect::delete(&at, &p)?; Ok(Got::Changed(format!("Deleted {p}"))) }),
        }
    }
    fn looked(&mut self, g: Got) {
        let i = &mut self.insp;
        match g {
            Got::Screen(s) => { i.shot = Some(self.ctx.load_texture("screen", egui::ColorImage::from_rgba_unmultiplied(s.size, &s.rgba), egui::TextureOptions::LINEAR)); (i.size, i.root) = (s.size, Some(s.root)); i.sel.clear() }
            Got::Files(d, v) => (i.dir, i.files) = (d, Some(v)),
            Got::Text(path, text) => self.dialog = Some(Dialog::AppFile { path, was: text.clone(), text }),
            Got::Saved(s) => self.notify(s, false),
            Got::Dbs(v) => { if i.db.is_none() && v.len() == 1 { let p = v[0].clone(); i.dbs = Some(v); self.open_db(p) } else { i.dbs = Some(v) } }
            Got::Db(d, first) => { i.db = Some(d); i.page = 0; (i.table, i.rows) = first.unwrap_or_default() }
            Got::Rows(d, t, r) => { i.db = Some(d); if !t.is_empty() { i.table = t } else { i.table.clear() } i.rows = r }
            Got::Failed(d, e) => { i.db = Some(d); self.notify(e, true) }
            Got::Changed(s) => { let d = i.dir.clone(); self.notify(s, false); self.look_at_files(d) }
        }
    }
    /// Opens the layout file that gives a view its id.
    pub fn open_view_source(&mut self, id: &str) {
        let Some(n) = id.split_once(":id/").map(|x| x.1.to_string()) else { return };
        let Some(p) = &self.project else { return };
        let re = regex::Regex::new(&format!(r#""@\+id/{}""#, regex::escape(&n))).unwrap();
        let hit = p.index.files.iter().filter(|f| f.extension().is_some_and(|e| e == "xml") && f.parent().and_then(|d| d.file_name()).is_some_and(|d| d.to_string_lossy().starts_with("layout"))).find_map(|f| { let t = std::fs::read_to_string(f).ok()?; let l = t.lines().position(|l| re.is_match(l))?; Some((f.clone(), l + 1)) });
        match hit { Some((f, l)) => self.open_file(&f, Some((l, 1))), None => self.notify(format!("No layout in this project defines {n}."), false) }
    }
}

// ---- Code analysis through language servers ----
impl App {
    pub fn start_analysis(&mut self) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        self.stop_analysis();
        for k in &lsp::KINDS {
            let Some(c) = lsp::command(k.lang, &self.tools, &root) else { continue };
            let (tx, ctx, turn, lang) = (self.tx.clone(), self.ctx.clone(), self.lsp_turn, k.lang);
            match lsp::Server::start(&c, &root, lang, move |m| { let _ = tx.send(Msg::Lsp(lang, turn, m)); ctx.request_repaint(); }) { Ok(s) => { self.lsp.insert(lang, s); } Err(e) => self.notify(e, true) }
        }
    }
    pub fn stop_analysis(&mut self) { self.lsp_turn += 1; for (_, mut s) in self.lsp.drain() { s.stop() } }
    /// The last build's problems, or a server's for the files it has read.
    pub fn all_problems(&self) -> Vec<Problem> {
        let live: Vec<Problem> = self.lsp.values().flat_map(|s| s.all_problems()).collect();
        self.problems.iter().filter(|p| !live.iter().any(|l| l.file == p.file && l.line == p.line)).cloned().chain(live.iter().cloned()).collect()
    }
    /// Asks the server of the open file. False means there is none that can answer.
    fn ask_server(&mut self, a: Ask, cap: &str) -> bool {
        let Some(b) = self.buffers.get(self.active) else { return false };
        let Some(s) = lang_key(b.lang).and_then(|l| self.lsp.get_mut(l)).filter(|s| s.can(cap)) else { return false };
        s.query(a, &b.path, &b.text, b.cursor_byte());
        true
    }
    fn usages(&mut self) { if !self.ask_server(Ask::References, "referencesProvider") { let w = self.buffers.get(self.active).map(|b| b.word().to_string()); self.find_in_files(w, true) } }
    fn fixes(&mut self) { if !self.ask_server(Ask::Actions, "codeActionProvider") { self.import_word() } }
    fn format_file(&mut self) {
        let ctx = self.ctx.clone();
        if let Some(b) = self.buffers.get_mut(self.active).filter(|b| matches!(b.lang, Lang::Xml | Lang::Json)) { match b.format(&ctx) { Ok(true) => {} Ok(false) => self.notify("Nothing to change.", false), Err(e) => self.notify(e, true) } return }
        let Some(p) = self.buffers.get(self.active).map(|b| b.path.clone()) else { return }; if !self.ask_server(Ask::Format(p), "documentFormattingProvider") { self.notify("Formatting needs code analysis. Turn it on under Tools, Code analysis.", true) }
    }
    fn rename_symbol(&mut self) {
        let Some(b) = self.buffers.get(self.active) else { return };
        let can = lang_key(b.lang).and_then(|l| self.lsp.get(l)).is_some_and(|s| s.can("renameProvider"));
        if !can { self.notify("Renaming everywhere needs code analysis. Turn it on under Tools, Code analysis.", true); return }
        let w = b.word().to_string();
        if !w.is_empty() { self.dialog = Some(Dialog::RenameSymbol { name: w, path: b.path.clone(), at: b.cursor_byte() }) }
    }
    pub fn send_rename(&mut self, name: String, path: &Path, at: usize) {
        if let Some(b) = self.buffers.iter().find(|b| b.path == path) && let Some(s) = lang_key(b.lang).and_then(|l| self.lsp.get_mut(l)) { s.query(Ask::Rename(name), path, &b.text, at) }
    }
    pub fn run_fix(&mut self, a: J) {
        let Some(l) = self.buffers.get(self.active).and_then(|b| lang_key(b.lang)) else { return };
        if let Some(e) = self.lsp.get_mut(l).and_then(|s| s.run_action(a)) { self.apply_now(&e) }
    }
    /// Works out what an edit does, without doing it. Only files of this project may change.
    fn plan(&self, e: &J) -> Result<Vec<(PathBuf, String, String)>, String> {
        let root = &self.project.as_ref().ok_or("No project is open.")?.root;
        lsp::files(e).into_iter().map(|(p, edits)| {
            if !p.starts_with(root) || p.components().any(|c| c.as_os_str() == "..") { return Err(format!("This change reaches outside the project: {}", p.display())) }
            let old = self.text_of(&p)?;
            let new = lsp::apply(&old, &edits);
            Ok((p, old, new))
        }).filter(|r| r.as_ref().map_or(true, |f| f.1 != f.2)).collect()
    }
    pub fn text_of(&self, p: &Path) -> Result<String, String> { match self.buffers.iter().find(|b| b.path == p) { Some(b) => Ok(b.text.clone()), None => std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display())) } }
    /// Carries out a plan if nothing changed since. Open files are edited in the editor, others on disk.
    pub fn carry_out(&mut self, files: &[(PathBuf, String, String)]) -> Result<(), String> {
        for (p, old, _) in files { if self.text_of(p)? != *old { return Err(format!("{} changed in the meantime. Nothing was edited.", p.file_name().unwrap_or_default().to_string_lossy())) } }
        for (p, _, new) in files { match self.buffers.iter_mut().find(|b| &b.path == p) { Some(b) => b.text.clone_from(new), None => std::fs::write(p, new).map_err(|e| format!("{}: {e}", p.display()))? } }
        self.reindex();
        self.refresh_git();
        Ok(())
    }
    fn apply_now(&mut self, e: &J) {
        match self.plan(e) {
            // One file is a normal edit. More than one is worth a look first.
            Ok(f) if f.len() > 1 => self.dialog = Some(Dialog::Edits { title: "Apply this change?".into(), files: f, error: String::new() }),
            Ok(f) => if let Err(e) = self.carry_out(&f) { self.notify(e, true) },
            Err(e) => self.notify(e, true),
        }
    }
    fn lsp_event(&mut self, lang: &'static str, m: Option<J>) {
        let Some(m) = m else { self.lsp.remove(lang); self.notify("Code analysis stopped. The built-in completion still works.", true); return };
        let Some(s) = self.lsp.get_mut(lang) else { return };
        for o in s.handle(m) {
            match o {
                Out::Ready => {}
                Out::Items(p, at, v) => {
                    let empty = Index::default();
                    let ix = self.project.as_ref().map_or(&empty, |p| &p.index);
                    if let Some(b) = self.buffers.iter_mut().find(|b| b.path == p) { b.offer(at, v, ix, &self.lib) }
                }
                Out::Extra(p, line, e) => { let c = self.ctx.clone(); if let Some(b) = self.buffers.iter_mut().find(|b| b.path == p) { b.extra(&c, line, &e) } }
                Out::Again(p, line, raw) => if let Some(b) = self.buffers.iter().find(|b| b.path == p) && let Some(s) = self.lsp.get_mut(lang) {
                    let name = [raw.at("textEdit.newText"), raw.at("insertText"), raw.at("label")].into_iter().map(|n| n.str()).find(|n| !n.is_empty()).unwrap_or("").to_string();
                    let from: usize = b.text.split_inclusive('\n').take(line).map(str::len).sum();
                    if let Some(i) = b.text[from..].lines().next().and_then(|l| l.find(&name)) { s.query(Ask::Again(p, line, raw), &b.path, &b.text, from + i + name.len()) }
                },
                Out::Hover(p, at, t) => if let Some(b) = self.buffers.iter_mut().find(|b| b.path == p) { b.tell(at, t) },
                Out::Goto(v) => match v.into_iter().next() { Some((p, l, c)) => self.open_file(&p, Some((l, c))), None => self.goto_by_name() },
                Out::Refs(v) => {
                    let mut cache: HashMap<PathBuf, Vec<String>> = HashMap::new();
                    let hits: Vec<Hit> = v.into_iter().map(|(p, l, _)| { let t = cache.entry(p.clone()).or_insert_with(|| self.text_of(&p).unwrap_or_default().lines().map(String::from).collect()); let text = t.get(l - 1).map_or(String::new(), |s| s.trim().into()); Hit { file: p, line: l, text } }).collect();
                    if hits.is_empty() { self.notify("No usages found.", false) } else { self.search.query.clear(); self.search.turn += 1; self.search.busy = false; self.search.hits = hits; self.pane = Some(Pane::Search) }
                }
                Out::Preview(title, e) => match self.plan(&e) { Ok(f) if f.is_empty() => self.notify("Nothing to rename there.", true), Ok(files) => self.dialog = Some(Dialog::Edits { title, files, error: String::new() }), Err(e) => self.notify(e, true) },
                Out::Edit(e) => self.apply_now(&e),
                Out::Actions(v) => if v.is_empty() { self.import_word() } else { self.dialog = Some(Dialog::Fixes(v)) },
                Out::Failed(e) => self.notify(e, true),
            }
        }
    }
}

// ---- Debugger ----
impl App {
    fn breaks_file(root: &Path) -> PathBuf {
        // FNV-1a, so the name stays the same between runs and Rust versions.
        let h = root.to_string_lossy().bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
        Config::path().with_file_name("breakpoints").join(format!("{h:016x}.txt"))
    }
    pub fn save_breaks(&self) {
        let Some(p) = &self.project else { return };
        let f = Self::breaks_file(&p.root);
        let mut s: Vec<String> = self.dbg.breaks.iter().flat_map(|(p, l)| l.iter().map(move |l| format!("{l} {}\n", p.display()))).collect();
        s.sort();
        if s.is_empty() { let _ = std::fs::remove_file(f); } else { let _ = std::fs::create_dir_all(f.parent().unwrap()).and_then(|_| std::fs::write(f, s.concat())); }
    }
    fn load_breaks(&mut self, root: &Path) {
        self.dbg.breaks.clear();
        for l in std::fs::read_to_string(Self::breaks_file(root)).unwrap_or_default().lines() {
            if let Some((n, p)) = l.split_once(' ') && let Ok(n) = n.parse::<usize>() && n > 0 && Path::new(p).is_file() { self.dbg.breaks.entry(p.into()).or_default().insert(n); }
        }
    }
    pub fn break_list(&self) -> Vec<Break> {
        let mut v = vec![];
        for (p, lines) in &self.dbg.breaks {
            let pkg = match self.buffers.iter().find(|b| &b.path == p) { Some(b) => debug::package_of(&b.text), None => debug::package_of(&std::fs::read_to_string(p).unwrap_or_default()) };
            for l in lines { v.push(Break { path: p.clone(), line: *l, pkg: pkg.clone(), file: p.file_name().unwrap_or_default().to_string_lossy().into() }) }
        }
        v.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
        v
    }
    pub fn breaks_changed(&mut self) { self.save_breaks(); let b = self.break_list(); self.debug(Req::Breaks(b)) }
    fn toggle_break(&mut self) {
        let Some(b) = self.buffers.get(self.active).filter(|b| matches!(b.lang, crate::syntax::Lang::Kotlin | crate::syntax::Lang::Java)) else { return };
        let (p, l) = (b.path.clone(), b.line_col().0);
        let s = self.dbg.breaks.entry(p).or_default();
        if !s.remove(&l) { s.insert(l); }
        self.breaks_changed();
    }
    pub fn debug(&mut self, r: Req) { if let Some(s) = &self.dbg.on { s.send(r) } }
    pub fn start_debug(&mut self, t: Target, serial: String, app: String) {
        self.debug(Req::Detach);
        let d = &mut self.dbg;
        d.turn += 1;
        (d.attached, d.paused, d.exec, d.target) = (false, false, None, Some((serial, app)));
        d.live.clear();
        d.status = "Starting".into();
        let (turn, tx, ctx) = (d.turn, self.tx.clone(), self.ctx.clone());
        let first = vec![Req::Watches(d.watches.clone()), Req::Crashes(d.crashes), Req::Breaks(self.break_list())];
        self.dbg.on = Some(Session::start(t, first, move |e| { let _ = tx.send(Msg::Debug(turn, e)); ctx.request_repaint(); }));
        self.pane = Some(Pane::Debug);
    }
    /// adb, the chosen device and the id of the chosen module's app.
    pub fn app_on_device(&mut self) -> Option<(PathBuf, String, String)> {
        let m = self.current_module()?;
        let Some((_, app)) = project::built_apk(&m, &self.variant) else { self.notify("Build the app once first, so its application id is known.", true); return None };
        let Some(adb) = self.tools.adb().filter(|_| !self.serial.is_empty()) else { self.notify("No device is ready.", true); self.pane = Some(Pane::Devices); return None };
        Some((adb, self.serial.clone(), app))
    }
    pub fn attach_debug(&mut self) {
        let Some((adb, serial, app)) = self.app_on_device() else { return };
        self.start_debug(Target::Attach { adb, serial: serial.clone(), app: app.clone() }, serial, app);
    }
    pub fn stop_debugged_app(&mut self) {
        let (Some((serial, app)), Some(adb)) = (self.dbg.target.clone(), self.tools.adb()) else { return };
        self.debug(Req::Detach);
        self.task(move || match sdk::adb(&adb, &serial, &["shell", "am", "force-stop", &app]).output() { Ok(_) => Msg::Note(format!("Stopped {app}."), false), Err(e) => Msg::Note(e, true) });
    }
    /// Finds the project file a stack frame came from.
    fn frame_file(&self, f: &Frame) -> Option<PathBuf> {
        let same: Vec<&PathBuf> = self.project.as_ref()?.index.files.iter().filter(|p| p.file_name().is_some_and(|n| *n == *f.file)).collect();
        same.iter().find(|p| p.parent().is_some_and(|d| d.ends_with(f.pkg.replace('.', "/")))).or_else(|| same.iter().find(|p| debug::package_of(&std::fs::read_to_string(p).unwrap_or_default()) == f.pkg)).map(|p| p.to_path_buf())
    }
    /// Marks the selected frame's line and shows it in the editor.
    pub fn show_frame(&mut self, i: usize) {
        self.dbg.frame = i;
        self.dbg.exec = self.dbg.frames.get(i).filter(|f| f.line > 0).and_then(|f| Some((self.frame_file(f)?, f.line)));
        if let Some((p, l)) = self.dbg.exec.clone() { self.open_file(&p, Some((l, 1))) }
    }
    fn debug_event(&mut self, e: Ev) {
        match e {
            Ev::Status(s) => self.dbg.status = s,
            Ev::Attached => { self.dbg.attached = true; self.dbg.status = "Running".into() }
            Ev::Running => { let d = &mut self.dbg; d.paused = false; d.exec = None; d.status = "Running".into(); }
            Ev::Paused { reason, thread, threads } => {
                let d = &mut self.dbg;
                (d.paused, d.status, d.thread, d.threads) = (true, reason, thread, threads);
                d.kids.clear();
                self.pane = Some(Pane::Debug);
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            Ev::Frames(t, f) => {
                self.dbg.thread = t;
                self.dbg.frames = f;
                self.show_frame(0);
            }
            Ev::Vars { frame, vars, watches } => if frame == self.dbg.frame { self.dbg.vars = vars; self.dbg.seen = watches },
            Ev::Children(o, v) => { self.dbg.kids.insert(o, v); }
            Ev::Bound(b) => self.dbg.live = b,
            Ev::Gone { why, bad } => {
                let d = &mut self.dbg;
                (d.on, d.attached, d.paused, d.exec) = (None, false, false, None);
                d.live.clear();
                d.status = why.clone();
                if bad { self.notify(why, true) }
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _f: &mut eframe::Frame) {
        self.messages();
        #[cfg(unix)]
        {
            let mut done = false;
            for t in &mut self.terms { let was = t.ended; t.pump(); done |= was != t.ended }
            // It may have been a pull or a commit.
            if done { self.refresh_git() }
        }
        if self.last_check.elapsed() > Duration::from_secs(2) {
            self.last_check = Instant::now();
            for b in &mut self.buffers { b.check_disk() }
        }
        // A slow heartbeat, so outside edits show up while the window is idle.
        self.ctx.request_repaint_after(Duration::from_millis(2100));
        if ui.input(|i| i.viewport().close_requested()) && !self.quitting && self.buffers.iter().any(Buffer::dirty) {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.dialog = Some(Dialog::Quit);
        }
        let title = self.project.as_ref().map_or("Laghu".into(), |p| format!("{} - Laghu", p.root.file_name().unwrap_or_default().to_string_lossy()));
        if title != self.title { self.ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone())); self.title = title }
        // Where Ctrl is the shortcut key, a focused terminal needs it for itself.
        if self.dialog.is_none() && self.palette.is_none() && (cfg!(target_os = "macos") || !self.term_focus) { self.shortcuts() }
        self.term_focus = false;
        egui::Panel::top("top").show(ui, |ui| { self.menu(ui); self.toolbar(ui); ui.add_space(2.0); });
        egui::Panel::bottom("status").show(ui, |ui| self.status(ui));
        if let Some(p) = self.pane { egui::Panel::bottom("pane").resizable(true).default_size(230.0).min_size(90.0).show(ui, |ui| self.pane(ui, p)); }
        if self.project.is_some() { egui::Panel::left("side").resizable(true).default_size(260.0).show(ui, |ui| self.sidebar(ui)); }
        egui::CentralPanel::default().show(ui, |ui| self.center(ui));
        self.show_palette();
        self.show_dialog();
        if let Some((t, bad, at)) = &self.note {
            let left = Duration::from_secs(if *bad { 8 } else { 4 }).saturating_sub(at.elapsed());
            if left.is_zero() { self.note = None } else {
                self.ctx.request_repaint_after(left);
                egui::Area::new(egui::Id::unique("note")).anchor(egui::Align2::RIGHT_BOTTOM, [-14.0, -38.0]).order(egui::Order::Foreground).show(&self.ctx, |ui| egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(420.0);
                    if *bad { ui.colored_label(ui.visuals().error_fg_color, t) } else { ui.label(t) }
                }));
            }
        }
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        for (_, j) in self.jobs.values() { j.stop() }
        self.lsp.clear();
        self.insp.db = None;
        self.forget_dump();
        #[cfg(unix)]
        self.terms.clear();
        self.save_breaks();
        // Let go of the app before leaving, so it is not left frozen at a breakpoint.
        if let Some(s) = self.dbg.on.take() {
            s.send(Req::Detach);
            let end = Instant::now() + Duration::from_secs(2);
            while let Ok(m) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) { if matches!(m, Msg::Debug(t, Ev::Gone { .. }) if t == self.dbg.turn) { break } }
        }
    }
}

impl App {
    pub fn quit(&mut self) { self.quitting = true; self.ctx.send_viewport_cmd(egui::ViewportCommand::Close) }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Win { grips: Vec<egui::Pos2>, app: App, ctx: egui::Context, t: f64, text: String, spots: Vec<(String, egui::Pos2)> }
    impl Win {
        fn frame(&mut self, events: Vec<egui::Event>) {
            self.t += 0.05;
            let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1360.0, 860.0))), time: Some(self.t), events, focused: true, ..Default::default() };
            let (app, mut f) = (&mut self.app, eframe::Frame::_new_kittest());
            let mut out = self.ctx.run_ui(raw, |ui| eframe::App::ui(app, ui, &mut f));
            fn walk(s: &egui::Shape, t: &mut Vec<(String, egui::Pos2)>) { match s { egui::Shape::Text(x) => t.push((x.galley.text().into(), x.visual_bounding_rect().center())), egui::Shape::Vec(v) => for s in v { walk(s, t) }, _ => {} } }
            self.spots.clear();
            for s in &out.shapes { walk(&s.shape, &mut self.spots) }
            self.grips = out.shapes.iter().filter_map(|s| if let egui::Shape::Rect(r) = &s.shape && r.rect.size() == egui::vec2(7.0, 7.0) { Some(r.rect.center()) } else { None }).collect();
            self.text = self.spots.iter().map(|s| s.0.as_str()).collect::<Vec<_>>().join("\n");
            out.textures_delta.clear();
        }
        fn find(&self, t: &str) -> (f32, f32) { let p = self.spots.iter().rfind(|s| s.0 == t).unwrap_or_else(|| panic!("no {t} in\n{}", self.text)).1; (p.x, p.y) }
        /// The corner handle of the selected view in the layout editor.
        fn grip(&self) -> egui::Pos2 { *self.grips.last().unwrap() }
        fn click(&mut self, x: f32, y: f32) {
            let pos = egui::pos2(x, y);
            let b = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: M::NONE };
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            self.frame(vec![b(true)]);
            self.frame(vec![b(false)]);
        }
        fn key(&mut self, key: Key, modifiers: M) { for pressed in [true, false] { self.frame(vec![egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }]) } }
        fn until(&mut self, what: &str, f: impl Fn(&Win) -> bool) {
            let end = Instant::now() + Duration::from_secs(50);
            while !f(self) { assert!(Instant::now() < end, "timed out: {what}\nstatus {} {}\n{}", self.app.dbg.status, self.app.build_label, self.text); std::thread::sleep(Duration::from_millis(30)); self.frame(vec![]) }
        }
    }
    fn open(root: &Path) -> Win {
        let ctx = egui::Context::default();
        let app = App::new(&ctx, Some(root.into()));
        Win { grips: vec![], app, ctx, t: 0.0, text: String::new(), spots: vec![] }
    }
    /// Signs through the dialogs. Run with LAGHU_SRC set.
    #[test] #[ignore] fn signing_through_the_window() {
        let src = PathBuf::from(std::env::var("LAGHU_SRC").unwrap());
        let root = src.ancestors().find(|p| p.join("settings.gradle.kts").is_file()).unwrap().to_path_buf();
        let mut w = open(&root);
        let store = std::env::temp_dir().join(format!("laghu-win-{}.jks", std::process::id()));
        w.app.dialog = Some(Dialog::NewKey { store: store.clone(), alias: "upload".into(), name: "Ada".into(), org: String::new(), pass: "secret-pw-1".into(), again: "secret-pw-1".into(), error: String::new() });
        for _ in 0..3 { w.frame(vec![]) }
        let (x, y) = w.find("Create key"); w.click(x, y);
        assert!(matches!(&w.app.dialog, Some(Dialog::Sign { store: s, .. }) if *s == store), "{}", w.text);
        for bundle in [false, true] {
            if bundle { w.app.sign_dialog(); }
            if let Some(Dialog::Sign { bundle: b, pass, variant, .. }) = &mut w.app.dialog { *b = bundle; *pass = "wrong".into(); assert_eq!(variant, "release") }
            for _ in 0..3 { w.frame(vec![]) }
            let (x, y) = w.find("Build and sign"); w.click(x, y); w.frame(vec![]);
            assert!(w.text.contains("does not open this keystore"), "{}", w.text);
            if let Some(Dialog::Sign { pass, .. }) = &mut w.app.dialog { *pass = "secret-pw-1".into() }
            w.frame(vec![]);
            let (x, y) = w.find("Build and sign"); w.click(x, y);
            assert!(w.app.building(), "{}", w.text);
            w.until("signed", |w| w.app.build_label.starts_with("Sign") && w.app.build_label.contains(if bundle { "aab" } else { "apk" }) || w.app.build_label.contains("ailed"));
            assert!(w.app.build_label.starts_with("Signed app-release"), "{}\n{}", w.app.build_label, w.app.build.lines.join("\n"));
        }
        assert!(!w.app.build.lines.join("\n").contains("secret-pw") && !std::fs::read_to_string(Config::path()).unwrap().contains("secret-pw"));
        std::fs::remove_file(store).unwrap();
    }
    /// The whole window against the scratch app. Run with LAGHU_SERIAL, LAGHU_APP and LAGHU_SRC set and HOME pointing at an empty folder.
    #[test] #[ignore] fn debugging_through_the_window() {
        let env = |k: &str| std::env::var(k).unwrap();
        let src = PathBuf::from(env("LAGHU_SRC"));
        let root = src.ancestors().find(|p| p.join("settings.gradle.kts").is_file()).unwrap().to_path_buf();
        let mut w = open(&root);
        let serial = env("LAGHU_SERIAL");
        w.until("index", |w| w.app.project.as_ref().is_some_and(|p| !p.index.files.is_empty()));
        w.until("device", |w| w.app.devices.iter().any(|d| d.serial == serial));
        w.app.serial = serial.clone();
        w.app.pane = None;
        w.app.open_file(&src, Some((19, 1)));
        for _ in 0..3 { w.frame(vec![]) }
        // Click down the gutter until line 19 is marked, clearing the others on the way.
        let hit = |w: &Win| w.app.dbg.breaks.get(&src).cloned().unwrap_or_default();
        let mut x = 0.0;
        for try_x in [266.0, 270.0, 276.0, 282.0] { w.click(try_x, 300.0); if !hit(&w).is_empty() { x = try_x; w.click(x, 300.0); break } }
        assert!(x > 0.0 && hit(&w).is_empty(), "gutter clicks toggle: {:?}", hit(&w));
        let mut y = 90.0;
        while !hit(&w).contains(&19) { w.click(x, y); if !hit(&w).contains(&19) { w.click(x, y) } y += 8.0; assert!(y < 800.0, "line 19 not reached"); }
        assert_eq!(hit(&w).len(), 1);
        // Marks follow edits, then come back.
        let was = w.app.buffers[0].text.clone();
        w.app.buffers[0].text = format!("// one\n// two\n{was}"); w.frame(vec![]); assert!(hit(&w).contains(&21));
        w.app.buffers[0].text = was; w.frame(vec![]); assert!(hit(&w).contains(&19));
        // Saved for the next start, outside the project.
        w.app.breaks_changed();
        let saved = std::fs::read_to_string(App::breaks_file(&root)).unwrap(); assert!(saved.starts_with("19 "), "{saved}"); assert!(!App::breaks_file(&root).starts_with(&root));

        w.app.dbg.watches = vec!["user.tags[0]".into()];
        // The Debug shortcut: a real Gradle build, install, launch and stop.
        w.key(Key::D, M::COMMAND.plus(M::SHIFT));
        assert!(w.app.building(), "{:?}", w.app.note.as_ref().map(|n| &n.0));
        w.until("pause", |w| w.app.dbg.paused && !w.app.dbg.vars.is_empty());
        w.frame(vec![]);
        for t in ["Stopped at a breakpoint", "MainActivity.onCreate  MainActivity.kt:19", "savedInstanceState", "\"red\"", "Step over"] { assert!(w.text.contains(t), "missing {t}\n{}", w.text) }
        assert_eq!(w.app.dbg.exec, Some((src.clone(), 19)));
        // Open `this`, and find the fields under it.
        w.app.dbg.open.insert("this".into());
        w.until("children", |w| w.text.contains("clicks"));
        w.app.dbg.open.insert("this/user".into());
        w.until("grandchildren", |w| w.text.contains("\"Ada\""));
        w.key(Key::F7, M::NONE);
        w.until("step into", |w| w.app.dbg.paused && w.app.dbg.frames.first().is_some_and(|f| f.method == "greet"));
        w.key(Key::F8, M::NONE);
        w.until("step over", |w| w.app.dbg.exec.as_ref().is_some_and(|e| e.1 == 37));
        w.key(Key::F8, M::SHIFT);
        w.until("step out", |w| w.app.dbg.exec.as_ref().is_some_and(|e| e.1 == 19));
        w.key(Key::F9, M::NONE);
        w.until("resume", |w| w.app.dbg.on.is_some() && !w.app.dbg.paused);
        assert_eq!(w.app.dbg.exec, None);
        w.app.debug(Req::Pause);
        w.until("pause button", |w| w.app.dbg.paused && !w.app.dbg.frames.is_empty());
        // Quitting while paused must leave the app running, not frozen.
        eframe::App::on_exit(&mut w.app, None);
        println!("window test done");
    }

    /// A stand-in language server that answers over a socket pair, so the client is tested without a download.
    #[cfg(unix)]
    fn stand_in(s: std::os::unix::net::UnixStream) {
        use crate::lsp::{J, obj};
        use std::io::{BufRead, BufReader, Read, Write};
        let (mut r, mut w) = (BufReader::new(s.try_clone().unwrap()), s);
        let (mut text, mut refused) = (String::new(), false);
        let at = |t: &str, what: &str| { let i = t.find(what).unwrap_or(0); obj([("start", lsp::pos(t, i)), ("end", lsp::pos(t, i + what.len()))]) };
        let mut send = move |j: J| { let mut o = String::new(); j.write(&mut o); write!(w, "Content-Length: {}\r\n\r\n{o}", o.len()).unwrap() };
        loop {
            let mut n = 0;
            loop { let mut l = String::new(); if r.read_line(&mut l).unwrap_or(0) == 0 { return } if l == "\r\n" { break } if let Some(v) = l.strip_prefix("Content-Length: ") { n = v.trim().parse().unwrap() } }
            let mut b = vec![0; n];
            r.read_exact(&mut b).unwrap();
            let m = J::parse(std::str::from_utf8(&b).unwrap()).unwrap();
            let p = m.at("params");
            let u = p.at("textDocument.uri").clone();
            let edit = |a: J, new: &str| obj([("range", a), ("newText", new.into())]);
            let whole = |u: &J, e: Vec<J>| obj([("changes", J::Obj(vec![(u.str().into(), J::Arr(e))]))]);
            let reply = match m.at("method").str() {
                "initialize" => obj([("capabilities", ["completionProvider.", "hoverProvider", "definitionProvider", "referencesProvider", "renameProvider", "codeActionProvider"].iter().fold(J::Obj(vec![]), |j, k| { let J::Obj(mut v) = j else { unreachable!() }; v.push(if let Some(k) = k.strip_suffix('.') { (k.into(), obj([("resolveProvider", true.into())])) } else { (k.to_string(), true.into()) }); J::Obj(v) }))]),
                "initialized" => { send(obj([("jsonrpc", "2.0".into()), ("id", 900.into()), ("method", "workspace/configuration".into()), ("params", obj([("items", J::Arr(vec![J::Null]))]))])); continue }
                "textDocument/didOpen" | "textDocument/didChange" => {
                    let t = p.at("textDocument.text").str();
                    text = if t.is_empty() { p.at("contentChanges").arr()[0].at("text").str().into() } else { t.into() };
                    let d = if text.contains("oops") { vec![obj([("range", at(&text, "oops")), ("severity", 1.into()), ("message", "Unresolved reference: oops".into())])] } else { vec![] };
                    send(obj([("jsonrpc", "2.0".into()), ("method", "textDocument/publishDiagnostics".into()), ("params", obj([("uri", u), ("diagnostics", J::Arr(d))]))]));
                    continue
                }
                "textDocument/completion" => obj([("isIncomplete", false.into()), ("items", J::Arr(vec![obj([("label", "remoteThing".into()), ("detail", "from the server".into())]), obj([("label", "zebra".into())])]))]),
                "completionItem/resolve" if !refused => { refused = true; send(obj([("jsonrpc", "2.0".into()), ("id", m.at("id").clone()), ("error", obj([("code", 1.into()), ("message", "stale".into())]))])); continue }
                "completionItem/resolve" => obj([("label", "remoteThing".into()), ("additionalTextEdits", J::Arr(vec![edit(obj([("start", obj([("line", 1.into()), ("character", 0.into())])), ("end", obj([("line", 1.into()), ("character", 0.into())]))]), "import far.remoteThing\n")]))]),
                "textDocument/hover" => obj([("contents", obj([("kind", "markdown".into()), ("value", "```kotlin\nval greeting: String\n```".into())]))]),
                "textDocument/references" => J::Arr(vec![obj([("uri", u), ("range", at(&text, "done"))])]),
                "textDocument/rename" => whole(&u, vec![edit(at(&text, "val done"), "val finished"), edit(at(&text, "= done"), "= finished")]),
                "textDocument/codeAction" => { assert_eq!(p.at("context.diagnostics").arr().len(), 1); J::Arr(vec![obj([("title", "Remove oops".into()), ("edit", whole(&u, vec![edit(at(&text, "oops"), "")]))]), obj([("title", "Reach out".into()), ("edit", whole(&"file:///etc/hosts".into(), vec![edit(at(&text, "p"), "x")]))])]) }
                _ => continue,
            };
            send(obj([("jsonrpc", "2.0".into()), ("id", m.at("id").clone()), ("result", reply)]));
        }
    }
    #[cfg(unix)]
    #[test] fn code_analysis_through_the_window() {
        let root = std::env::temp_dir().join(format!("laghu-lsp-{}", std::process::id())).canonicalize().unwrap_or_else(|_| { let d = std::env::temp_dir().join(format!("laghu-lsp-{}", std::process::id())); std::fs::create_dir_all(&d).unwrap(); d.canonicalize().unwrap() });
        let f = root.join("A.kt");
        std::fs::write(&f, "package a\n\nfun main() {\n    val done = 1\n    val x = done\n    \n}\n").unwrap();
        let mut w = open(&root);
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        std::thread::spawn(move || stand_in(b));
        let (tx, turn) = (w.app.tx.clone(), w.app.lsp_turn);
        w.app.lsp.insert("kotlin", lsp::Server::over(a.try_clone().unwrap(), a, &root, "kotlin", J::Null, move |m| { let _ = tx.send(Msg::Lsp("kotlin", turn, m)); }));
        w.app.open_file(&f, Some((6, 5)));
        w.until("ready", |w| w.app.lsp["kotlin"].ready);
        // Typing: an error appears, with completions from the server.
        for c in "oops".chars() { w.frame(vec![egui::Event::Text(c.into())]) }
        w.until("live error", |w| w.app.all_problems().iter().any(|p| p.line == 6 && p.msg.contains("oops")));
        w.app.fixes();
        w.until("fixes", |w| matches!(w.app.dialog, Some(Dialog::Fixes(_))));
        w.frame(vec![]);
        let Some(Dialog::Fixes(v)) = w.app.dialog.take() else { unreachable!() };
        w.app.run_fix(v[1].clone());
        assert!(w.app.note.as_ref().unwrap().0.contains("outside the project"));
        w.app.run_fix(v[0].clone());
        assert!(!w.app.buffers[0].text.contains("oops"));
        w.until("error gone", |w| w.app.all_problems().is_empty());
        w.app.open_file(&f, Some((6, 5)));
        w.frame(vec![]);
        for c in "remo".chars() { w.frame(vec![egui::Event::Text(c.into())]) }
        w.until("completion", |w| w.text.contains("from the server"));
        w.key(Key::Enter, M::NONE);
        w.until("import", |w| w.app.buffers[0].text.contains("import far.remoteThing"));
        assert_eq!(w.app.buffers[0].text, "package a\nimport far.remoteThing\n\nfun main() {\n    val done = 1\n    val x = done\n    remoteThing\n}\n");
        assert_eq!(w.app.buffers[0].line_col(), (7, 16));
        // Hover.
        let (x, y) = w.spots.iter().find(|s| s.0.contains("fun main")).map(|s| (s.1.x, s.1.y)).unwrap();
        let mut seen = false;
        'o: for dy in [-40.0, -20.0, 0.0, 10.0] { for dx in [-40.0, -20.0] { w.frame(vec![egui::Event::PointerMoved(egui::pos2(x + dx, y + dy))]); for _ in 0..25 { std::thread::sleep(Duration::from_millis(5)); w.frame(vec![]) } if w.text.contains("val greeting: String") { seen = true; break 'o } } }
        assert!(seen, "{}", w.text);
        w.app.usages();
        w.until("usages", |w| w.app.search.hits.len() == 1);
        assert_eq!((w.app.search.hits[0].line, w.app.search.hits[0].text.as_str()), (5, "val done = 1"));
        // Rename: nothing changes before Apply, and a later edit blocks it.
        w.app.open_file(&f, Some((5, 10)));
        w.frame(vec![]);
        w.app.rename_symbol();
        for _ in 0..3 { w.frame(vec![]) }
        let (x, y) = w.find("Preview"); w.click(x, y);
        w.until("preview", |w| matches!(w.app.dialog, Some(Dialog::Edits { .. })));
        for _ in 0..3 { w.frame(vec![]) }
        assert!(w.text.contains("+ val finished = 1") && w.app.buffers[0].text.contains("val done"), "{}", w.text);
        let was = w.app.buffers[0].text.clone();
        w.app.buffers[0].text.push(' ');
        let (x, y) = w.find("Apply"); w.click(x, y); w.frame(vec![]);
        assert!(w.text.contains("changed in the meantime") && !w.app.buffers[0].text.contains("finished"));
        w.app.buffers[0].text = was;
        for _ in 0..3 { w.frame(vec![]) }
        let (x, y) = w.find("Apply"); w.click(x, y);
        assert!(w.app.buffers[0].text.contains("val finished = 1\n    val x = finished"));
        assert!(std::fs::read_to_string(&f).unwrap().contains("val done"), "only the editor changes until it is saved");
        w.app.dialog = Some(Dialog::Servers);
        for _ in 0..3 { w.frame(vec![]) }
        assert!(w.text.contains("Download (51 MB)") && w.text.contains("Running") && w.text.contains("Analyze this project"), "{}", w.text);
        w.app.stop_analysis();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test] fn terminal_through_the_window() {
        let root = std::env::temp_dir().join(format!("laghu-term-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut w = open(&root);
        w.app.pane = Some(Pane::Terminal);
        let c = crate::proc::Cmd::new("/bin/sh", &[]).cwd(&root).env("PS1", "> ").env("ENV", "");
        w.app.terms.push(crate::term::Term::start(&c, "first", || {}).unwrap());
        w.app.term_input = "focus".into();
        for _ in 0..3 { w.frame(vec![]) }
        assert!(w.app.term_focus);
        let typed = |w: &mut Win, t: &str| { for c in t.chars() { w.frame(vec![egui::Event::Text(c.into())]) } w.key(Key::Enter, M::NONE) };
        typed(&mut w, "echo \"in-$((6*7)) $(basename \"$PWD\")\"");
        let name = root.file_name().unwrap().to_string_lossy().to_string();
        w.until("output", |w| w.app.terms[0].text().contains(&format!("in-42 {name}")));
        w.until("drawn", |w| w.text.contains("in-42"));
        // Tab and the arrows reach the shell instead of moving the focus.
        w.key(Key::Tab, M::NONE); w.key(Key::ArrowDown, M::NONE); w.key(Key::Escape, M::NONE);
        w.frame(vec![]);
        assert!(w.app.term_focus);
        w.key(Key::U, M::CTRL);
        w.frame(vec![egui::Event::Paste("echo pasted-$((1+1))".into())]);
        w.key(Key::Enter, M::NONE);
        w.until("paste", |w| w.app.terms[0].text().contains("pasted-2"));
        w.app.terms.push(crate::term::Term::start(&c, "second", || {}).unwrap());
        (w.app.term_tab, w.app.term_input) = (1, "focus".into());
        for _ in 0..3 { w.frame(vec![]) }
        typed(&mut w, "exit 4");
        w.until("exit shown", |w| w.text.contains("second (exit 4)"));
        assert!(w.app.terms[0].ended.is_none());
        w.app.terms.clear();
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Profiles a running app that is busy, uses the network and leaks an activity. Run with LAGHU_SERIAL and LAGHU_SRC set.
    #[test] #[ignore] fn profiling_through_the_window() {
        let src = PathBuf::from(std::env::var("LAGHU_SRC").unwrap());
        let root = src.ancestors().find(|d| d.join("settings.gradle.kts").exists() || d.join("settings.gradle").exists()).unwrap().to_path_buf();
        let serial = std::env::var("LAGHU_SERIAL").unwrap();
        let mut w = open(&root);
        w.until("device", |w| w.app.devices.iter().any(|d| d.serial == serial));
        w.app.serial = serial.clone();
        let adb = w.app.tools.adb().unwrap();
        let sh = |c: &str| sdk::adb(&adb, &serial, &["shell", c]).output().unwrap_or_default();
        w.app.pane = Some(Pane::Profile);
        for _ in 0..3 { w.frame(vec![]) }
        let (x, y) = w.find("Start graphs"); w.click(x, y);
        w.until("graphs", |w| w.app.prof.live.points.back().is_some_and(|p| p.cpu > 1.0 && p.total > 10_000 && p.java > 0 && p.rx > 1000.0));
        w.until("drawn", |w| w.text.contains("last five minutes") && w.text.contains("Network  in"));
        println!("{:?}", w.app.prof.live.points.back());
        w.app.record_cpu(5);
        w.until("recording", |w| w.app.prof.busy.is_empty());
        assert!(w.app.prof.cpu.is_some(), "{:?}", w.app.note.as_ref().map(|n| &n.0));
        for _ in 0..3 { w.frame(vec![]) }
        let c = w.app.prof.cpu.as_ref().unwrap();
        println!("{} samples, {:?}", c.samples, &c.hot[..4]);
        assert!(c.hot[0].0.ends_with("Worker.spin") && c.threads[0].name.starts_with("busy") && w.text.contains("Busiest code"));
        // Zooming in on a call and back out.
        let bar = w.spots.iter().find(|s| s.0.ends_with("Worker.outer")).map(|s| s.1).unwrap();
        w.click(bar.x, bar.y); w.frame(vec![]);
        assert!(!w.app.prof.zoom.is_empty());
        let (x, y) = w.find("Show all"); w.click(x, y);
        assert!(w.app.prof.zoom.is_empty());
        w.app.open_method("dev.laghu.scratch.Worker.spin");
        w.frame(vec![]);
        let b = &w.app.buffers[w.app.active];
        assert!(b.path.ends_with("LeakActivity.kt") && b.line_col().0 > 5, "{} {:?} {:?}", b.path.display(), b.line_col(), w.app.note.as_ref().map(|n| &n.0));
        w.app.dump_heap();
        w.until("heap", |w| w.app.prof.busy.is_empty());
        for _ in 0..3 { w.frame(vec![]) }
        assert!(w.text.contains("LeakActivity was closed but still holds") && w.text.contains("Keeper.kept (static)"), "{}", w.text);
        let dump = w.app.prof.dump.clone().unwrap();
        assert!(dump.exists());
        eframe::App::on_exit(&mut w.app, None);
        assert!(!dump.exists());
        // Nothing stays behind on the device: no files, and the reading loop ends.
        assert_eq!(sh("ls /data/local/tmp | grep laghu"), "");
        // It notices at the end of a reading, which can take a few seconds on a busy device.
        let end = Instant::now() + Duration::from_secs(15);
        loop {
            let left = sh("ps -A -o ARGS | grep '[p]idof dev.laghu'; echo asked");
            if left.trim() == "asked" { break }
            assert!(Instant::now() < end, "{left}");
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Presses both Download buttons. Run with LAGHU_HOME set to an empty folder.
    #[test] #[ignore] fn downloading_the_servers() {
        let home = PathBuf::from(std::env::var("LAGHU_HOME").unwrap());
        let mut w = open(Path::new(&std::env::var("LAGHU_ROOT").unwrap()));
        for (lang, mb) in [("java", 51), ("kotlin", 371)] {
            w.app.dialog = Some(Dialog::Servers);
            for _ in 0..3 { w.frame(vec![]) }
            let (x, y) = w.find(&format!("Download ({mb} MB)")); w.click(x, y);
            let t = Instant::now();
            assert!(w.app.jobs.values().any(|(j, _)| matches!(j, Work::Sdk { .. })));
            while w.app.jobs.values().any(|(j, _)| matches!(j, Work::Sdk { .. })) { assert!(t.elapsed() < Duration::from_secs(540)); std::thread::sleep(Duration::from_millis(100)); w.frame(vec![]) }
            println!("{lang}: {:?}\n{}", t.elapsed(), w.app.sdk_out.lines.iter().filter(|l| !l.contains('%')).cloned().collect::<Vec<_>>().join("\n"));
            assert!(home.join("servers").join(lang).is_dir());
            assert!(lsp::command(lang, &w.app.tools, Path::new("/x")).is_some(), "{lang} has no way to start");
        }
    }

    /// Uses every feature with the real servers on a scratch Android project. Run with LAGHU_HOME, LAGHU_ROOT and LAGHU_LANG set.
    #[test] #[ignore] fn real_servers_through_the_window() {
        let root = PathBuf::from(std::env::var("LAGHU_ROOT").unwrap()).canonicalize().unwrap();
        let lang: &'static str = if std::env::var("LAGHU_LANG").unwrap() == "java" { "java" } else { "kotlin" };
        let dir = root.join("app/src/main/java/dev/laghu/scratch");
        let (file, other, sym, new, doc) = if lang == "java" { ("Store.java", "Basket.java", "itemCount", "amountHeld", "Counts what") } else { ("Checkout.kt", "Cart.kt", "totalPrice", "sumPrice", "Adds up") };
        let mut w = open(&root);
        let start = Instant::now();
        let mut bad = vec![];
        w.app.start_analysis();
        w.app.lsp.retain(|l, _| *l == lang);
        assert!(w.app.lsp.contains_key(lang), "{:?}", w.app.note.as_ref().map(|n| &n.0));
        // Without the built-in index, only the server can answer.
        let blind = |w: &mut Win| if let Some(p) = &mut w.app.project { p.index.symbols.clear() };
        let reach = |w: &mut Win, secs: u64, f: &mut dyn FnMut(&mut Win) -> bool| { let t = Instant::now(); loop { w.frame(vec![]); if f(w) { return Some(t.elapsed()) } if t.elapsed() > Duration::from_secs(secs) { return None } std::thread::sleep(Duration::from_millis(30)) } };
        let mut say = |name: &str, r: Option<Duration>, more: String| { println!("{} {name} {:?} {more}", if r.is_some() { "PASS" } else { "FAIL" }, r.unwrap_or_default()); if r.is_none() { bad.push(name.to_string()) } };
        let put = |w: &mut Win, f: &Path, line: usize, col: usize| { w.app.open_file(f, Some((line, col))); w.frame(vec![]); w.frame(vec![]) };
        put(&mut w, &dir.join(file), 7, 1);
        let r = reach(&mut w, 60, &mut |w| w.app.lsp.get(lang).is_none_or(|s| s.ready));
        say("start", r.filter(|_| w.app.lsp.contains_key(lang)), String::new());
        let clean = w.app.buffers[w.app.active].text.clone();
        let col = clean.lines().nth(6).unwrap().find(sym).unwrap() + 3;
        let mut asked = Instant::now() - Duration::from_secs(9);
        let r = reach(&mut w, 90, &mut |w| {
            blind(w);
            if w.app.buffers[w.app.active].path.ends_with(other) { return true }
            if asked.elapsed() > Duration::from_secs(2) { asked = Instant::now(); put(w, &dir.join(file), 7, col); w.app.goto_definition() }
            false
        });
        say("definition", r, format!("{:?} after {:?} in all, note {:?}", w.app.buffers[w.app.active].line_col(), start.elapsed(), w.app.note.as_ref().map(|n| &n.0)));
        assert!(w.app.buffers[w.app.active].path.ends_with(other), "the server does not understand the project");
        put(&mut w, &dir.join(file), 7, col);
        let r = reach(&mut w, 60, &mut |w| w.app.lsp[lang].problems(&dir.join(file)).is_empty());
        say("no false errors", r, format!("{:?}", w.app.all_problems()));
        // A screen that uses AndroidX, generated resources, a library module and, from Java, a Kotlin class.
        if lang == "java" {
            let f = dir.join("Screen.java");
            put(&mut w, &f, 12, 1);
            reach(&mut w, 6, &mut |_| false);
            let r = reach(&mut w, 20, &mut |w| w.app.lsp[lang].problems(&f).iter().all(|p| !p.error));
            say("Android screen has no false errors", r, format!("{:?}", w.app.lsp[lang].problems(&f).iter().map(|p| (&p.msg, p.line)).collect::<Vec<_>>()));
        }
        // Hover, read straight from the server's answer.
        let (f, t) = (dir.join(file), clean.clone());
        let at = t.find(if lang == "java" { "Basket();" } else { "Cart()" }).unwrap() + 1;
        w.app.lsp.get_mut(lang).unwrap().query(Ask::Hover(f.clone(), at), &f, &t, at);
        let (mut hover, end) = (String::new(), Instant::now() + Duration::from_secs(20));
        while hover.is_empty() && Instant::now() < end { if let Ok(Msg::Lsp(_, _, Some(m))) = w.app.rx.recv_timeout(Duration::from_millis(100)) { for o in w.app.lsp.get_mut(lang).unwrap().handle(m) { if let Out::Hover(_, _, t) = o { hover = t } } } }
        say("hover", hover.contains(doc).then_some(Duration::ZERO), format!("{hover:?}"));
        // Typing.
        let typed = |w: &mut Win, t: &str| for c in t.chars() { w.frame(vec![egui::Event::Text(c.into())]) };
        put(&mut w, &f, 12, 9);
        typed(&mut w, "undefinedThing()");
        let r = reach(&mut w, 40, &mut |w| w.app.all_problems().iter().any(|p| p.line == 12 && p.file == f));
        say("error while typing", r, format!("{:?}", w.app.all_problems().iter().map(|p| (&p.msg, p.line)).collect::<Vec<_>>()));
        w.app.buffers[w.app.active].text = clean.clone();
        let r = reach(&mut w, 40, &mut |w| w.app.all_problems().iter().all(|p| p.line != 12 || p.file != f));
        say("error clears", r, String::new());
        put(&mut w, &f, 12, 9);
        typed(&mut w, "AtomicInteg");
        let r = reach(&mut w, 40, &mut |w| w.text.contains("AtomicInteger"));
        println!("popup {:?}", w.app.buffers[w.app.active].choices());
        w.key(Key::Enter, M::NONE);
        let r = r.and_then(|_| reach(&mut w, 20, &mut |w| w.app.buffers[w.app.active].text.contains("import java.util.concurrent.atomic.AtomicInteger")));
        say("completion with import", r, w.app.buffers[w.app.active].text.lines().filter(|l| l.contains("Atomic")).collect::<Vec<_>>().join(" | "));
        // A quick fix.
        w.app.buffers[w.app.active].text = clean.clone();
        put(&mut w, &f, 12, 9);
        typed(&mut w, if lang == "java" { "AtomicInteger q = null;" } else { "val q = AtomicInteger(1)" });
        w.key(Key::Escape, M::NONE);
        reach(&mut w, 40, &mut |w| w.app.all_problems().iter().any(|p| p.line == 12 && p.msg.contains("AtomicInteger")));
        put(&mut w, &f, 12, if lang == "java" { 12 } else { 20 });
        w.app.fixes();
        let r = reach(&mut w, 20, &mut |w| matches!(&w.app.dialog, Some(Dialog::Fixes(_))));
        let mut titles = vec![];
        let r = r.and_then(|_| { let Some(Dialog::Fixes(v)) = w.app.dialog.take() else { return None }; titles = v.iter().map(|a| a.at("title").str().to_string()).collect(); let a = v.iter().find(|a| a.at("title").str().to_lowercase().contains("import"))?.clone(); w.app.run_fix(a); reach(&mut w, 20, &mut |w| w.app.buffers[w.app.active].text.contains("import java.util.concurrent.atomic.AtomicInteger")) });
        say("quick fix", r, format!("{titles:?}"));
        w.app.dialog = None;
        // Formatting.
        let ugly = if lang == "java" { clean.replace("int n = basket", "int   n=basket") } else { clean.replace("val sum = cart", "val   sum=cart") };
        w.app.buffers[w.app.active].text = ugly.clone();
        put(&mut w, &f, 7, col);
        w.app.format_file();
        let good = if lang == "java" { "int n = basket" } else { "val sum = cart" };
        let r = reach(&mut w, 30, &mut |w| w.app.buffers[w.app.active].text.contains(good));
        say("format", r, String::new());
        w.app.buffers[w.app.active].text = clean.clone();
        put(&mut w, &f, 7, col);
        w.app.search.hits.clear();
        w.app.usages();
        let r = reach(&mut w, 40, &mut |w| w.app.search.hits.len() >= 2);
        say("usages", r, format!("{:?}", w.app.search.hits.iter().map(|h| (h.file.file_name().unwrap(), h.line)).collect::<Vec<_>>()));
        put(&mut w, &f, 7, col);
        w.app.send_rename(new.into(), &f, w.app.buffers[w.app.active].cursor_byte());
        let r = reach(&mut w, 40, &mut |w| matches!(&w.app.dialog, Some(Dialog::Edits { .. })));
        let mut names = vec![];
        let r = r.filter(|_| { let Some(Dialog::Edits { files, .. }) = w.app.dialog.take() else { return false }; names = files.iter().map(|f| f.0.file_name().unwrap().to_owned()).collect(); names.len() == 2 && files.iter().all(|f| f.2.contains(new) && !f.2.contains(sym)) });
        say("rename preview", r, format!("{names:?} {:?}", w.app.note.as_ref().map(|n| &n.0)));
        let pid = w.app.lsp[lang].child.as_ref().unwrap().id();
        let ps = crate::proc::Cmd::new("/bin/ps", &["-axo", "pgid=,pid=,rss=,comm="]).output().unwrap();
        println!("memory: {:?}", ps.lines().filter(|l| l.split_whitespace().next() == Some(&pid.to_string())).collect::<Vec<_>>());
        w.app.stop_analysis();
        std::thread::sleep(Duration::from_secs(3));
        let ps = crate::proc::Cmd::new("/bin/ps", &["-axo", "pgid=,pid=,rss=,comm="]).output().unwrap();
        say("stops", (!ps.lines().any(|l| l.split_whitespace().next() == Some(&pid.to_string()))).then_some(Duration::ZERO), String::new());
        assert!(bad.is_empty(), "failed: {bad:?}");
    }

    /// Looks into a running app and changes its data. Run with LAGHU_SERIAL and LAGHU_SRC set.
    #[test] #[ignore] fn inspecting_through_the_window() {
        let src = PathBuf::from(std::env::var("LAGHU_SRC").unwrap());
        let root = src.ancestors().find(|d| d.join("settings.gradle.kts").exists()).unwrap().to_path_buf();
        let serial = std::env::var("LAGHU_SERIAL").unwrap();
        let mut w = open(&root);
        w.until("device", |w| w.app.devices.iter().any(|d| d.serial == serial));
        w.app.serial = serial.clone();
        let (adb, _, app) = w.app.app_on_device().unwrap();
        let sh = |c: &str| sdk::adb(&adb, &serial, &["shell", c]).output().unwrap_or_default();
        sh(&format!("run-as {app} sh -c 'mkdir -p files databases; echo one > files/note.txt; rm -f databases/*; sqlite3 databases/app.db \"create table notes(id integer primary key, body text); insert into notes(body) values(1),(2)\"'"));
        let press = |w: &mut Win, t: &str| { w.frame(vec![]); w.frame(vec![]); let (x, y) = w.find(t); w.click(x, y); w.frame(vec![]) };
        sh(&format!("am start -W -n {app}/.MainActivity"));
        std::thread::sleep(Duration::from_millis(800));
        w.app.pane = Some(Pane::Inspect);
        press(&mut w, "Capture screen");
        w.until("screen", |w| w.app.insp.root.is_some());
        for _ in 0..3 { w.frame(vec![]) }
        assert!(w.text.contains("TextView  #greeting"), "{}", w.text);
        press(&mut w, "TextView  #greeting  \"Hello Ada 24\"");
        assert!(w.text.contains("android.widget.TextView") && w.text.contains(" px"), "{}", w.text);
        press(&mut w, "Open in layout file");
        let b = &w.app.buffers[w.app.active];
        assert!(b.path.ends_with("res/layout/activity_main.xml"));
        // Files.
        press(&mut w, "App files");
        w.until("files", |w| w.app.insp.files.is_some());
        press(&mut w, "files/");
        w.until("folder", |w| w.app.insp.dir == "files" && !w.app.insp.busy);
        press(&mut w, "note.txt");
        w.until("text", |w| matches!(&w.app.dialog, Some(Dialog::AppFile { was, .. }) if was == "one\n"));
        if let Some(Dialog::AppFile { text, .. }) = &mut w.app.dialog { *text = "two\n".into() }
        press(&mut w, "Write to device…");
        assert!(w.text.contains("Replace this file on the device?"));
        assert_eq!(sh(&format!("run-as {app} cat files/note.txt")), "one\n", "nothing is written before it is confirmed");
        w.key(Key::Enter, M::NONE);
        assert!(matches!(w.app.dialog, Some(Dialog::Confirm { .. })));
        press(&mut w, "Replace");
        w.until("written", |w| !w.app.insp.busy);
        assert_eq!(sh(&format!("run-as {app} cat files/note.txt")), "two\n");
        // Databases. The only one opens by itself.
        press(&mut w, "Databases");
        w.until("rows", |w| w.app.insp.rows.rows.len() == 2);
        assert_eq!(w.app.insp.rows.cols, ["id", "body"]);
        w.app.dialog = Some(Dialog::Cell { column: "body".into(), head: "UPDATE \"notes\" SET \"body\" = ".into(), tail: " WHERE rowid = 2".into(), value: "it's".into(), null: false });
        press(&mut w, "Review change");
        assert!(w.text.contains("SET \"body\" = 'it''s' WHERE rowid = 2"));
        press(&mut w, "Change");
        w.until("changed", |w| w.app.insp.rows.rows.get(1).is_some_and(|r| r[1].as_deref() == Some("it's")));
        assert_eq!(sh(&format!("run-as {app} sqlite3 databases/app.db 'select body from notes'")), "1\nit's\n");
        w.app.read_db("select count(*) as many from notes".into(), None, false);
        w.until("query", |w| w.app.insp.rows.cols == ["many"]);
        // Another device in the meantime stops a change.
        w.app.serial = "emulator-1".into();
        w.app.change_app(Change::Sql("delete from notes".into()));
        w.app.change_app(Change::Delete("files".into()));
        assert!(w.app.note.as_ref().unwrap().0.contains("nothing was changed"));
        assert_eq!(sh(&format!("run-as {app} sqlite3 databases/app.db 'select count(*) from notes'")), "2\n");
        w.app.serial = serial.clone();
        press(&mut w, "App files");
        w.app.change_app(Change::Delete("files/note.txt".into()));
        w.until("deleted", |w| !w.app.insp.busy && w.app.insp.files.as_ref().is_some_and(|f| f.is_empty()));
        eframe::App::on_exit(&mut w.app, None);
        assert_eq!(sh("ls /data/local/tmp | grep laghu"), "");
        sh(&format!("run-as {app} rm -r files databases"));
    }

    /// Draws Compose previews on a device. Run with LAGHU_SERIAL and LAGHU_SRC set to a Compose project.
    #[test] #[ignore] fn compose_previews_through_the_window() {
        let src = PathBuf::from(std::env::var("LAGHU_SRC").unwrap());
        let root = src.ancestors().find(|d| d.join("settings.gradle.kts").exists()).unwrap().to_path_buf();
        let before = crate::proc::Cmd::new("/usr/bin/find", &[&root.display().to_string(), "-name", "*.kt*"]).output().unwrap();
        let serial = std::env::var("LAGHU_SERIAL").unwrap();
        let mut w = open(&root);
        w.until("device", |w| w.app.devices.iter().any(|d| d.serial == serial));
        w.app.serial = serial;
        for (line, name, provider, fails) in [(17, "CardPreview: Red card", None, false), (23, "NamedPreview", Some("dev.laghu.compose.Names"), false), (25, "BrokenPreview", None, true)] {
            w.app.open_file(&src, Some((line, 1)));
            for _ in 0..3 { w.frame(vec![]) }
            assert!(w.text.contains(name), "{}", w.text);
            let p = w.app.shown.found.iter().find(|p| p.label == name).unwrap();
            assert_eq!((p.line, p.provider.as_deref()), (line, provider));
            let t = Instant::now();
            let (x, y) = w.find("Show"); w.click(x, y);
            assert!(w.app.shown.busy, "{:?}", w.app.note.as_ref().map(|n| &n.0));
            w.until("picture", |w| !w.app.shown.busy);
            println!("{name}: {:?} {:?}", t.elapsed(), w.app.shown.error);
            if fails { assert!(w.app.shown.error.contains("no data (Cards.kt:25)")) } else { assert_eq!(w.app.shown.error, ""); assert!(w.app.shown.picture.is_some()) }
        }
        assert_eq!(before, crate::proc::Cmd::new("/usr/bin/find", &[&root.display().to_string(), "-name", "*.kt*"]).output().unwrap());
    }

    /// Edits a layout with the mouse, in a project of its own.
    #[test] fn editing_a_layout_through_the_window() {
        let root = std::env::temp_dir().join(format!("laghu-design-{}", std::process::id()));
        let dir = root.join("app/src/main/res/layout");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(root.join("settings.gradle.kts"), "include(\":app\")").unwrap();
        std::fs::write(root.join("app/build.gradle.kts"), "plugins { id(\"com.android.application\") }").unwrap();
        let file = dir.join("a.xml");
        let first = "<LinearLayout xmlns:android=\"http://schemas.android.com/apk/res/android\"\n    android:layout_width=\"match_parent\"\n    android:layout_height=\"match_parent\"\n    android:orientation=\"vertical\">\n\n    <TextView\n        android:id=\"@+id/one\"\n        android:layout_width=\"wrap_content\"\n        android:layout_height=\"wrap_content\"\n        android:text=\"Hello there\" />\n\n    <TextView\n        android:layout_width=\"wrap_content\"\n        android:layout_height=\"wrap_content\"\n        android:text=\"Second one\" />\n</LinearLayout>\n";
        std::fs::write(&file, first).unwrap();
        let mut w = open(&root);
        w.app.open_file(&file, Some((1, 1)));
        for _ in 0..4 { w.frame(vec![]) }
        let at = |w: &Win, t: &str| w.spots.iter().find(|s| s.0 == t).unwrap_or_else(|| panic!("no {t} in\n{}", w.text)).1;
        let drag = |w: &mut Win, from: egui::Pos2, to: egui::Pos2| {
            let b = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: M::NONE };
            w.frame(vec![egui::Event::PointerMoved(from)]);
            w.frame(vec![b(from, true)]);
            for i in 1..=6 { w.frame(vec![egui::Event::PointerMoved(from + (to - from) * (i as f32 / 6.0))]) }
            w.frame(vec![b(to, false)]);
            for _ in 0..3 { w.frame(vec![]) }
        };
        let text = |w: &Win| w.app.buffers[w.app.active].text.clone();
        // Without editing switched on a drag changes nothing.
        let (a, b) = (at(&w, "Hello there"), at(&w, "Second one"));
        drag(&mut w, a, b + egui::vec2(0.0, 60.0));
        assert_eq!(text(&w), first);
        let (x, y) = w.find("Edit layout"); w.click(x, y);
        for _ in 0..3 { w.frame(vec![]) }
        // Move the first view below the second.
        let (a, b) = (at(&w, "Hello there"), at(&w, "Second one"));
        drag(&mut w, a, b + egui::vec2(0.0, 60.0));
        let moved = text(&w);
        assert!(moved.find("Second one") < moved.find("Hello there"), "{moved}");
        // One undo brings it back.
        let undo = |w: &mut Win| { w.key(Key::Z, M { command: true, mac_cmd: true, ..M::NONE }); for _ in 0..3 { w.frame(vec![]) } };
        undo(&mut w);
        assert_eq!(text(&w), first);
        // Out of the palette, between the two.
        let (a, b) = (at(&w, "Button"), at(&w, "Second one"));
        drag(&mut w, a, b - egui::vec2(0.0, 3.0));
        let t = text(&w);
        assert!(t.find("Hello there") < t.find("<Button") && t.find("<Button") < t.find("Second one"), "{t}");
        // The new view is selected, so its attributes are shown, and typing one changes it.
        assert!(w.text.contains("Select parent") && w.text.contains("@+id/button"), "{}", w.text);
        let p = w.spots.iter().rfind(|s| s.0 == "@+id/button").unwrap().1;
        w.click(p.x, p.y);
        w.key(Key::A, M { command: true, mac_cmd: true, ..M::NONE });
        w.frame(vec![egui::Event::Text("save".into())]);
        w.key(Key::Enter, M::NONE);
        for _ in 0..3 { w.frame(vec![]) }
        assert!(text(&w).contains("android:id=\"@+id/save\""), "{}", text(&w));
        assert!(text(&w).contains("Hello there\" />\n\n    <Button\n"), "Enter stays out of the code: {}", text(&w));
        // Tab goes on to the next field.
        let p = w.spots.iter().rfind(|s| s.0 == "@+id/save").unwrap().1;
        w.click(p.x, p.y);
        w.key(Key::Tab, M::NONE);
        for _ in 0..3 { w.frame(vec![]) }
        let id = w.app.buffers[w.app.active].id();
        assert!(w.ctx.memory(|m| m.focused()).is_some_and(|f| f != id));
        // Typed, and then another view is clicked: the value is kept and the click still counts.
        let p = w.spots.iter().rfind(|s| s.0 == "@+id/save").unwrap().1;
        w.click(p.x, p.y);
        w.key(Key::A, M { command: true, mac_cmd: true, ..M::NONE });
        w.frame(vec![egui::Event::Text("send_now".into())]);
        let p = at(&w, "Second one"); w.click(p.x, p.y);
        for _ in 0..3 { w.frame(vec![]) }
        let t = text(&w);
        assert!(t.contains("android:id=\"@+id/send_now\""), "{t}");
        assert_eq!(layout::around(&layout::parse(&t).unwrap(), w.app.buffers[w.app.active].cursor_byte()).unwrap().attrs["text"], "Second one");
        let (x, y) = w.find("Delete view"); w.click(x, y);
        for _ in 0..3 { w.frame(vec![]) }
        assert!(!text(&w).contains("Second one"));
        undo(&mut w);
        assert_eq!(text(&w), t);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), first, "nothing is saved by itself");
        // Inside a constraint layout a view stays where it is put, and the handles size it.
        let c = "<androidx.constraintlayout.widget.ConstraintLayout xmlns:android=\"http://schemas.android.com/apk/res/android\" android:layout_width=\"match_parent\" android:layout_height=\"match_parent\">\n    <TextView android:layout_width=\"100dp\" android:layout_height=\"40dp\" android:text=\"Here\" />\n</androidx.constraintlayout.widget.ConstraintLayout>\n";
        let ctx = w.ctx.clone();
        let i = w.app.active;
        w.app.buffers[i].rewrite(&ctx, c.into(), c.find("<TextView").unwrap());
        for _ in 0..3 { w.frame(vec![]) }
        // The view is drawn after its attributes.
        let corner = |w: &Win| w.spots.iter().rfind(|s| s.0 == "Here").unwrap().1;
        let a = corner(&w);
        drag(&mut w, a, a + egui::vec2(50.0, 80.0));
        let t = text(&w);
        let v = layout::parse(&t).unwrap();
        let dp = |v: &layout::View, k: &str| layout::dimen(v.attrs.get(k).unwrap_or_else(|| panic!("{k} in {t}"))).unwrap();
        let (x, y) = (dp(&v.kids[0], "layout_marginStart"), dp(&v.kids[0], "layout_marginTop"));
        assert!((y / x - 1.6).abs() < 0.15, "{t}");
        assert_eq!(v.kids[0].attrs["layout_constraintTop_toTopOf"], "parent");
        let scale = 50.0 / x;
        assert!(((corner(&w) - a) - egui::vec2(50.0, 80.0)).length() < 4.0, "the picture follows");
        // Again, by its margins this time.
        let b = corner(&w);
        drag(&mut w, b, b - egui::vec2(20.0, 0.0));
        assert!((dp(&layout::parse(&text(&w)).unwrap().kids[0], "layout_marginStart") * scale - 30.0).abs() < 3.0, "{}", text(&w));
        assert_eq!(dp(&layout::parse(&text(&w)).unwrap().kids[0], "layout_marginTop"), y);
        let grip = w.grip();
        drag(&mut w, grip, grip + egui::vec2(100.0 * scale, 20.0 * scale));
        let v = layout::parse(&text(&w)).unwrap();
        assert!((dp(&v.kids[0], "layout_width") - 200.0).abs() <= 4.0 && (dp(&v.kids[0], "layout_height") - 60.0).abs() <= 4.0, "{}", text(&w));
        if let Ok(out) = std::env::var("LAGHU_OUT") {
            // Every view of the palette that needs no library, for a build with the real tools.
            let mut t = first.to_string();
            for (i, n) in design::PALETTE.iter().enumerate() { if n.needs.is_empty() { t = design::apply(&t, &Edit::Drop { what: design::What::New(i), parent: 0, before: None, spot: Default::default() }).unwrap().0 } }
            std::fs::write(out, t).unwrap();
        }
        w.app.buffers.clear();
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Branches, a merge with conflicts and the history, in a repository of its own.
    #[test] fn git_through_the_window() {
        let root = std::env::temp_dir().join(format!("laghu-git-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let g = |a: &[&str]| git::cmd(&root, a).output().unwrap_or_else(|e| panic!("{a:?}: {e}"));
        g(&["init", "-b", "main"]);
        for (k, v) in [("user.name", "Ada"), ("user.email", "ada@example.com"), ("commit.gpgsign", "false"), ("core.hooksPath", "/dev/null")] { g(&["config", k, v]); }
        let put = |t: &str| std::fs::write(root.join("a.txt"), t).unwrap();
        std::fs::write(root.join("settings.gradle.kts"), "").unwrap();
        put("one\ntwo\nthree\n"); g(&["add", "-A"]); g(&["commit", "-m", "First"]);
        g(&["switch", "-c", "topic"]); put("one\nTOPIC\nthree\n"); g(&["commit", "-am", "Topic change"]);
        g(&["switch", "main"]); put("one\nMAIN\nthree\n"); g(&["commit", "-am", "Main change"]);
        let mut w = open(&root);
        w.app.side = Side::Git;
        w.until("git", |w| w.app.project.as_ref().unwrap().git.as_ref().is_some_and(|g| g.branches.len() == 2));
        let press = |w: &mut Win, t: &str| { w.frame(vec![]); w.frame(vec![]); let (x, y) = w.find(t); w.click(x, y); w.frame(vec![]) };
        let git = |w: &Win| w.app.project.as_ref().unwrap().git.clone().unwrap();
        // A new branch, and back.
        press(&mut w, "main ▾"); press(&mut w, "New branch…");
        for bad in ["a b", "-D"] {
            if let Some(Dialog::NewBranch { name, .. }) = &mut w.app.dialog { *name = bad.into() }
            press(&mut w, "Create");
            assert!(w.text.contains("does not allow"), "{}", w.text);
        }
        if let Some(Dialog::NewBranch { name, .. }) = &mut w.app.dialog { *name = "side".into() }
        press(&mut w, "Create");
        w.until("new branch", |w| git(w).branch == "side");
        w.app.git_do(vec![vec!["switch".into(), "main".into()]], "Back.".into());
        w.until("main", |w| git(w).branch == "main");
        w.app.git_do(vec![vec!["branch".into(), "-d".into(), "--".into(), "side".into()]], "Gone.".into());
        w.until("deleted", |w| git(w).branches.len() == 2);
        // A branch with work of its own is not deleted.
        w.app.git_do(vec![vec!["branch".into(), "-d".into(), "--".into(), "topic".into()]], "Gone.".into());
        w.until("refused", |w| w.app.note.as_ref().is_some_and(|n| n.0.contains("not fully merged")));
        // The merge stops at the conflict, which is solved in the editor.
        w.app.git_do(vec![vec!["merge".into(), "--no-edit".into(), "topic".into()]], "Merged.".into());
        w.until("conflict", |w| git(w).doing == Some("merge") && w.app.note.as_ref().is_some_and(|n| n.0.contains("same lines")));
        w.frame(vec![]);
        assert!(w.text.contains("waiting for 1 conflicted file"), "{}", w.text);
        press(&mut w, "a.txt");
        assert!(w.text.contains("Conflict 1 of 1 with topic"), "{}", w.text);
        press(&mut w, "Mark as solved");
        assert!(w.app.note.as_ref().unwrap().0.contains("still has conflicts"));
        press(&mut w, "Keep both");
        assert_eq!(w.app.buffers[w.app.active].text, "one\nMAIN\nTOPIC\nthree\n");
        press(&mut w, "Mark as solved");
        w.until("solved", |w| git(w).files.iter().all(|f| !git::conflicted(&f.0)) && w.text.contains("are solved"));
        press(&mut w, "Finish merge");
        w.until("merged", |w| git(w).doing.is_none() && git(w).files.is_empty());
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "one\nMAIN\nTOPIC\nthree\n");
        // The history shows it all, and what each commit changed.
        press(&mut w, "History");
        w.until("history", |w| w.app.history.commits.len() == 4);
        w.frame(vec![]);
        press(&mut w, "Topic change");
        w.until("commit", |w| w.app.history.detail.contains("+TOPIC"));
        w.app.show_history(Some(root.join("settings.gradle.kts")));
        w.until("file history", |w| w.app.history.commits.len() == 1);
        // Aborting asks first.
        g(&["switch", "-c", "other", "HEAD~1"]); put("one\nOTHER\nthree\n"); g(&["commit", "-am", "Other"]);
        w.app.git_do(vec![vec!["merge".into(), "main".into()]], "Merged.".into());
        w.until("second conflict", |w| git(w).doing == Some("merge"));
        press(&mut w, "Abort merge…");
        assert_eq!(git(&w).doing, Some("merge"));
        press(&mut w, "Abort it");
        w.until("aborted", |w| git(w).doing.is_none());
        w.app.buffers.clear();
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Runs single tests, whole files and tests on a device. Run with LAGHU_SERIAL and LAGHU_SRC set to the sample with tests.
    #[test] #[ignore] fn testing_through_the_window() {
        use testing::State::*;
        let src = PathBuf::from(std::env::var("LAGHU_SRC").unwrap());
        let root = src.ancestors().find(|d| d.join("settings.gradle.kts").exists()).unwrap().to_path_buf();
        let mut w = open(&root);
        w.app.serial = std::env::var("LAGHU_SERIAL").unwrap();
        let serial = w.app.serial.clone();
        w.until("ready", |w| w.app.devices.iter().any(|d| d.serial == serial) && w.app.project.as_ref().unwrap().index.symbols.iter().any(|s| s.name == "SumTest"));
        let got = |w: &Win| w.app.tests.cases.iter().map(|c| (c.name.clone(), c.state)).collect::<Vec<_>>();
        let done = |w: &mut Win, what: &str| { assert!(w.app.building(), "{:?}", w.app.note.as_ref().map(|n| &n.0)); let t = Instant::now(); w.until(what, |w| !w.app.building()); w.frame(vec![]); println!("{what}: {:?} {}", t.elapsed(), w.app.build_label) };
        w.app.open_file(&src, Some((8, 5)));
        w.frame(vec![]);
        w.key(Key::T, M { command: true, mac_cmd: true, shift: true, ..M::NONE });
        done(&mut w, "one test");
        assert_eq!(got(&w), [("adds".to_string(), Passed)], "{}", w.app.build.lines.join("\n"));
        w.app.run_test_here(true);
        done(&mut w, "whole file");
        let mut all = got(&w); all.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(all, [("adds".to_string(), Passed), ("later".into(), Skipped), ("two words fail".into(), Failed)]);
        assert!(w.text.contains("1 passed, 1 failed, 1 skipped"), "{}", w.text);
        // A click on the failed test goes to the line that failed.
        let (x, y) = w.find("two words fail"); w.click(x, y);
        for _ in 0..3 { w.frame(vec![]) }
        let b = &w.app.buffers[w.app.active];
        assert_eq!((b.path.file_name().unwrap().to_str().unwrap(), b.line_col().0), ("SumTest.kt", 12));
        let (x, y) = w.find("Run failed again"); w.click(x, y);
        done(&mut w, "failed again");
        assert_eq!(got(&w), [("two words fail".to_string(), Failed)]);
        // Nothing changed, so Gradle skips the tests, and their results are still shown.
        w.app.open_file(&src, Some((8, 5))); w.frame(vec![]);
        for _ in 0..2 { w.app.run_test_here(false); done(&mut w, "unchanged"); assert_eq!(got(&w), [("adds".to_string(), Passed)]) }
        // On the device, and only on the chosen one.
        let dev = root.join("app/src/androidTest/java/dev/laghu/tested/OnDevice.kt");
        w.app.open_file(&dev, Some((10, 5))); w.frame(vec![]);
        w.app.run_test_here(false);
        done(&mut w, "on the device");
        // Gradle downloads the runner for this when it is first used, which a test should not do.
        if w.app.build.lines.iter().any(|l| l.contains("unified-test-platform")) { println!("SKIPPED the device test: its runner is not on this computer"); return }
        assert_eq!(got(&w), [("name".to_string(), Passed)], "{}", w.app.build.lines.join("\n"));
    }

    /// Translates a string, adds and deletes one, and imports an SVG file, in a project of its own.
    #[test] fn resources_through_the_window() {
        let root = std::env::temp_dir().join(format!("laghu-resources-{}", std::process::id()));
        let dir = root.join("app/src/main/res");
        std::fs::create_dir_all(dir.join("values")).unwrap();
        std::fs::create_dir_all(dir.join("mipmap-hdpi")).unwrap();
        std::fs::write(root.join("settings.gradle.kts"), "include(\":app\")").unwrap();
        std::fs::write(root.join("app/build.gradle.kts"), "plugins { id(\"com.android.application\") }").unwrap();
        std::fs::write(dir.join("values/strings.xml"), "<resources>\n    <string name=\"hello\">Hello</string>\n    <string name=\"bye\">Bye</string>\n</resources>\n").unwrap();
        std::fs::write(dir.join("values/colors.xml"), "<resources>\n    <color name=\"brand\">#ff8800</color>\n</resources>\n").unwrap();
        let mut png = vec![];
        { let mut e = png::Encoder::new(&mut png, 300, 150); e.set_color(png::ColorType::Rgb); e.write_header().unwrap().write_image_data(&[200u8; 300 * 150 * 3]).unwrap(); }
        std::fs::write(dir.join("mipmap-hdpi/logo.png"), png).unwrap();
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
        let mut w = open(&root);
        w.until("index", |w| w.app.project.as_ref().unwrap().index.resources.contains_key("@color/brand"));
        let press = |w: &mut Win, t: &str| { w.frame(vec![]); w.frame(vec![]); let (x, y) = w.find(t); w.click(x, y); for _ in 0..3 { w.frame(vec![]) } };
        press(&mut w, "Resources");
        assert!(w.text.contains("2 strings") && w.text.contains("hello"), "{}", w.text);
        press(&mut w, "Add language");
        w.app.res.lang = "de".into();
        press(&mut w, "Add");
        assert_eq!((read("values-de/strings.xml").as_str(), w.app.res.table.langs.len()), ("<resources>\n</resources>\n", 2));
        assert!(w.text.contains("de  (2 missing)"), "{}", w.text);
        // Typed in the last empty field, and saved by clicking elsewhere.
        press(&mut w, "Missing");
        w.frame(vec![egui::Event::Text("Hall' & Tag".into())]);
        assert!(!read("values-de/strings.xml").contains("Hall"), "not before the field is left");
        press(&mut w, "Translations");
        assert_eq!(read("values-de/strings.xml"), "<resources>\n    <string name=\"bye\">Hall\\' &amp; Tag</string>\n</resources>\n");
        // Escape takes it back.
        press(&mut w, "Missing");
        w.frame(vec![egui::Event::Text("nope".into())]);
        w.key(Key::Escape, M::NONE);
        for _ in 0..3 { w.frame(vec![]) }
        assert!(!read("values-de/strings.xml").contains("nope") && w.app.res.draft.is_none());
        // A file with unsaved edits is changed in the editor only.
        w.app.open_file(&dir.join("values/strings.xml"), None);
        let i = w.app.active;
        w.app.buffers[i].text.insert_str(0, "<!-- mine -->\n");
        assert!(w.app.set_string("bye", 0, Some("See you")));
        assert!(w.app.buffers[i].text.contains("mine") && w.app.buffers[i].text.contains("See you") && !read("values/strings.xml").contains("See you"));
        assert!(w.app.save_all());
        // Deleting asks, and covers all languages.
        w.app.dialog = Some(Dialog::DeleteString("bye".into()));
        press(&mut w, "Delete");
        assert!(!read("values/strings.xml").contains("bye") && !read("values-de/strings.xml").contains("bye") && read("values/strings.xml").contains("hello"));
        // An SVG file.
        let svg = root.join("My Star.svg");
        std::fs::write(&svg, include_str!("../assets/test.svg")).unwrap();
        w.app.import_vector(&svg);
        for _ in 0..3 { w.frame(vec![]) }
        assert!(w.text.contains("Not taken over: Gradients"), "{}", w.text);
        if let Some(Dialog::Vector { name, .. }) = &mut w.app.dialog { assert_eq!(name, "my_star"); *name = "Bad".into() }
        press(&mut w, "Import");
        assert!(w.text.contains("small letters"), "{}", w.text);
        if let Some(Dialog::Vector { name, .. }) = &mut w.app.dialog { *name = "my_star".into() }
        press(&mut w, "Import");
        assert!(w.app.dialog.is_none() && read("drawable/my_star.xml").starts_with("<vector"));
        if let Ok(out) = std::env::var("LAGHU_VECTOR") { std::fs::write(out, read("drawable/my_star.xml")).unwrap() }
        w.app.import_vector(&svg);
        press(&mut w, "Import");
        assert!(w.text.contains("exists already"));
        w.app.dialog = None;
        // Pictures and colours.
        w.until("index", |w| w.app.project.as_ref().unwrap().index.files.iter().any(|f| f.ends_with("my_star.xml")));
        press(&mut w, "Pictures");
        assert!(w.text.contains("logo") && w.text.contains("my_star"), "{}", w.text);
        assert_eq!(w.app.res.pictures.values().filter(|p| p.is_some()).count(), 2);
        press(&mut w, "Colors");
        press(&mut w, "brand");
        assert_eq!((w.app.buffers[w.app.active].name(), w.app.buffers[w.app.active].line_col().0), ("colors.xml".into(), 2));
        w.app.buffers.clear();
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Adds a library, a permission and an activity. With LAGHU_SRC set it does so in that project, for a real build.
    #[test] fn project_helpers_through_the_window() {
        let given = std::env::var("LAGHU_HELP").ok().map(PathBuf::from);
        let root = given.clone().unwrap_or(std::env::temp_dir().join(format!("laghu-helpers-{}", std::process::id())));
        if given.is_none() {
            std::fs::create_dir_all(root.join("app/src/main/java/a/b")).unwrap();
            std::fs::write(root.join("settings.gradle.kts"), "include(\":app\")").unwrap();
            std::fs::write(root.join("app/build.gradle.kts"), "plugins { id(\"com.android.application\") }\nandroid {\n    namespace = \"a.b\"\n}\n").unwrap();
            std::fs::write(root.join("app/src/main/java/a/b/Main.kt"), "package a.b\nclass Main\n").unwrap();
            std::fs::write(root.join("app/src/main/AndroidManifest.xml"), "<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\">\n    <application>\n    </application>\n</manifest>\n").unwrap();
        }
        let read = |f: &str| std::fs::read_to_string(root.join(f)).unwrap();
        let mut w = open(&root);
        w.until("index", |w| w.app.project.as_ref().unwrap().index.files.iter().any(|f| f.extension().is_some_and(|e| e == "kt")));
        let press = |w: &mut Win, t: &str| {
            // A dialog takes a few frames to find its size and place.
            w.frame(vec![]);
            w.frame(vec![]);
            let mut at = w.find(t);
            for n in 0.. { w.frame(vec![]); let now = w.find(t); if now == at { break } at = now; assert!(n < 20, "{t} never comes to rest") }
            let (x, y) = at;
            w.click(x, y); for _ in 0..3 { w.frame(vec![]) } };
        w.app.libraries_dialog();
        if let Some(Dialog::Libraries { add, .. }) = &mut w.app.dialog { *add = "nonsense".into() }
        press(&mut w, "Add");
        assert!(w.text.contains("group:name:version, such as"), "{}", w.text);
        if let Some(Dialog::Libraries { add, conf, .. }) = &mut w.app.dialog { *add = "junit:junit:4.13.1".into(); *conf = "testImplementation".into() }
        press(&mut w, "Add");
        assert!(read("app/build.gradle.kts").contains("    testImplementation(\"junit:junit:4.13.1\")\n"));
        // A newer version is offered, and one click writes it.
        w.app.res.latest.insert("junit:junit".into(), Some(Ok("4.13.2".into())));
        press(&mut w, "Update to 4.13.2");
        assert!(read("app/build.gradle.kts").contains("junit:4.13.2") && !read("app/build.gradle.kts").contains("4.13.1") && w.text.contains("newest"), "{}", w.text);
        press(&mut w, "Close");
        w.app.permissions_dialog();
        press(&mut w, "INTERNET"); press(&mut w, "CAMERA"); press(&mut w, "CAMERA");
        let m = read("app/src/main/AndroidManifest.xml");
        assert!(m.contains("android.permission.INTERNET") && !m.contains("CAMERA"), "{m}");
        press(&mut w, "Close");
        w.app.activity_dialog(None);
        if let Some(Dialog::NewActivity { name, .. }) = &mut w.app.dialog { *name = "second".into() }
        press(&mut w, "Create");
        assert!(w.text.contains("capital letter"));
        if let Some(Dialog::NewActivity { name, ui, .. }) = &mut w.app.dialog { *name = "SecondActivity".into(); assert_eq!(*ui, deps::Ui::Plain) }
        press(&mut w, "Create");
        assert!(w.app.dialog.is_none() && w.app.buffers[w.app.active].name() == "SecondActivity.kt");
        assert!(read("app/src/main/AndroidManifest.xml").contains("android:name=\".SecondActivity\"") && read("app/src/main/res/layout/activity_second.xml").contains("LinearLayout"));
        assert!(w.app.new_activity(&w.app.sources().unwrap().1.join("a/b"), "SecondActivity", deps::Ui::Plain, false).is_err() || given.is_some());
        w.app.buffers.clear();
        if given.is_none() { std::fs::remove_dir_all(&root).unwrap() }
    }
    /// Asks the real lists.
    #[test] #[ignore] fn newest_versions_from_the_net() {
        for (id, now) in [("androidx.core:core-ktx", "1.10.0"), ("com.squareup.okhttp3:okhttp", "4.0.0"), ("com.google.guava:guava", "30.0-android")] { let v = deps::latest(id, Some(now)); println!("{id} {v:?}"); assert!(deps::compare(&v.unwrap(), now).is_gt()) }
        assert!(deps::latest("no.such.group.laghu:thing", None).is_err());
    }

    #[test] fn folding_and_several_cursors_through_the_window() {
        let root = std::env::temp_dir().join(format!("laghu-edit-{}", std::process::id()));
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::write(root.join("settings.gradle.kts"), "include(\":app\")").unwrap();
        std::fs::write(root.join("app/build.gradle.kts"), "plugins { id(\"com.android.application\") }").unwrap();
        let f = root.join("app/A.kt");
        std::fs::write(&f, "fun a() {\n    val x = 1\n    use(x)\n}\nfun b() {\n    max(x)\n}\n").unwrap();
        let mut w = open(&root);
        w.app.open_file(&f, Some((1, 1)));
        for _ in 0..4 { w.frame(vec![]) }
        let i = w.app.active;
        let text = |w: &Win| w.app.buffers[i].text.clone();
        let line = |w: &Win| w.app.buffers[i].line_col();
        let typed = |w: &mut Win, t: &str| { w.frame(vec![egui::Event::Text(t.into())]); w.frame(vec![]) };
        let y = |w: &Win, n: &str| w.spots.iter().filter(|s| s.0 == n && s.1.x < 700.0).map(|s| s.1.y).next();
        let two = M { alt: true, ..M::COMMAND };
        // Folding: the lines go, the numbers after them stay, and the text is untouched.
        let before = (y(&w, "4").unwrap(), y(&w, "2").unwrap(), y(&w, "3").unwrap());
        w.key(Key::OpenBracket, two);
        w.frame(vec![]);
        assert!(y(&w, "2").is_none() && y(&w, "3").is_none(), "{}", w.text);
        assert!((y(&w, "4").unwrap() - before.1).abs() < 1.0, "{:?} {before:?}", y(&w, "4"));
        assert!(!w.app.buffers[i].dirty());
        // The arrow keys step over it in both directions.
        w.key(Key::ArrowDown, M::NONE); w.frame(vec![]);
        assert_eq!(line(&w), (4, 1));
        w.key(Key::ArrowUp, M::NONE); w.frame(vec![]);
        assert_eq!((line(&w), w.app.buffers[i].folds.on.len()), ((1, 1), 1));
        // An edit above moves the fold, and jumping inside opens it.
        w.key(Key::Enter, M::NONE); w.frame(vec![]);
        assert_eq!(w.app.buffers[i].folds.on, [2].into());
        w.app.buffers[i].goto = Some((3, 5)); w.frame(vec![]); w.frame(vec![]);
        assert!(w.app.buffers[i].folds.on.is_empty() && y(&w, "3").is_some() && line(&w) == (3, 5));
        w.app.buffers[i].goto = Some((1, 1)); w.frame(vec![]); w.frame(vec![]);
        w.key(Key::Delete, M::NONE); w.frame(vec![]);
        assert_eq!(text(&w), std::fs::read_to_string(&f).unwrap());
        // Several cursors: the word x, then the next one, then all of them. "max" is not a match.
        w.app.buffers[i].goto = Some((2, 9)); w.frame(vec![]); w.frame(vec![]);
        let (m, k) = NEXT;
        w.key(k, m); w.key(k, m); typed(&mut w, "yy");
        assert_eq!(text(&w), "fun a() {\n    val yy = 1\n    use(yy)\n}\nfun b() {\n    max(x)\n}\n");
        w.key(Key::Backspace, M::NONE); w.key(Key::ArrowLeft, M { shift: true, ..M::NONE }); typed(&mut w, "x");
        w.key(Key::Escape, M::NONE);
        w.app.buffers[i].goto = Some((2, 9)); w.frame(vec![]); w.frame(vec![]);
        w.key(k, M { shift: true, ..m }); typed(&mut w, "zoo");
        assert_eq!(text(&w), "fun a() {\n    val zoo = 1\n    use(zoo)\n}\nfun b() {\n    max(zoo)\n}\n");
        // One undo takes the typing back, and one cursor is left.
        w.t += 5.0; w.frame(vec![]);
        w.key(Key::Z, M::COMMAND); w.frame(vec![]);
        assert_ne!(text(&w), "fun a() {\n    val zoo = 1\n    use(zoo)\n}\nfun b() {\n    max(zoo)\n}\n");
        w.app.buffers[i].text = "aa\nbb\ncc\n".into();
        w.app.buffers[i].goto = Some((1, 1)); w.frame(vec![]); w.frame(vec![]);
        w.key(Key::ArrowDown, two); w.key(Key::ArrowDown, two); typed(&mut w, "-");
        assert_eq!(text(&w), "-aa\n-bb\n-cc\n");
        w.key(Key::Escape, M::NONE); typed(&mut w, "+");
        assert_eq!(text(&w).matches('+').count(), 1);
        // Alt and a click adds one, and a plain click leaves one.
        w.app.buffers[i].text = "aa\nbb\ncc\n".into();
        w.app.buffers[i].goto = Some((1, 1)); for _ in 0..3 { w.frame(vec![]) }
        let (n, _) = w.find("aa\nbb\ncc\n");
        let at = egui::pos2(n, y(&w, "3").unwrap());
        for pressed in [true, false] { w.frame(vec![egui::Event::PointerMoved(at)]); w.frame(vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: M::ALT }]) }
        typed(&mut w, "!");
        let t = text(&w);
        assert!(t.starts_with("!aa\nbb\n") && t.matches('!').count() == 2, "{t}");
        w.t += 2.0; w.click(at.x, at.y); typed(&mut w, "?");
        assert_eq!(text(&w).matches('?').count(), 1);
        // The small arrow beside the line folds as well.
        w.app.buffers[i].text = "fun a() {\n    val x = 1\n}\n".into();
        for _ in 0..3 { w.frame(vec![]) }
        let one = w.spots.iter().find(|s| s.0 == "1" && s.1.x < 700.0).unwrap().1;
        w.click(one.x + 14.0, one.y); w.frame(vec![]);
        assert!(y(&w, "2").is_none() && w.text.contains('…'), "{}", w.text);
        assert!(w.app.dbg.breaks.values().all(|b| b.is_empty()));
        w.app.buffers.clear();
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Bundles, signed builds and retries all get the chosen Java, and a bare version number as the reason is explained.
    #[cfg(unix)]
    #[test] fn every_build_gets_the_chosen_java() {
        let root = std::env::temp_dir().join(format!("laghu-java-{}", std::process::id()));
        let put = |f: &str, s: &str| { let p = root.join(f); std::fs::create_dir_all(p.parent().unwrap()).unwrap(); std::fs::write(p, s).unwrap() };
        put("settings.gradle", "include ':app'\n");
        put("build.gradle", "plugins {\n id 'com.android.application' version '8.3.0' apply false\n id 'org.jetbrains.kotlin.android' version '1.9.21' apply false\n}\n");
        put("app/build.gradle", "plugins { id 'com.android.application' }\nandroid { defaultConfig { applicationId 'a.b' } }\n");
        put("gradle/wrapper/gradle-wrapper.properties", "distributionUrl=https\\://services.gradle.org/distributions/gradle-8.6-bin.zip\n");
        // Stands in for Gradle: shows what it was given, and fails the way kapt does on a Java that is too new.
        put("gradlew", "echo \"ARGS $*\"\necho \"HOME $JAVA_HOME\"\ncat <<'END'\n\nFAILURE: Build failed with an exception.\n\n* What went wrong:\nExecution failed for task ':app:kaptReleaseKotlin'.\n> Error while evaluating property 'javacOptions' of task ':app:kaptReleaseKotlin'.\n   > Failed to calculate the value of task ':app:kaptReleaseKotlin' property 'javacOptions'.\n      > 25.0.1\n\nEND\nexit 1\n");
        let mut w = open(&root);
        let Some(java) = w.app.java.jdk.clone().filter(|j| (17..=21).contains(&j.major)) else { eprintln!("no JDK from 17 to 21, skipped"); std::fs::remove_dir_all(&root).unwrap(); return };
        let check = |w: &mut Win, task: &str, java: &jdk::Jdk| {
            w.until("the build", |w| !w.app.building());
            let line = |p: &str| w.app.build.lines.iter().find(|l| l.starts_with(p)).cloned().unwrap_or_default();
            assert!(line("ARGS").contains(&format!("-Dorg.gradle.java.home={}", java.home.display())) && line("ARGS").ends_with(task), "{}", line("ARGS"));
            assert!(line("ARGS").contains("-Dorg.gradle.daemon.registry.base="), "tests must keep to their own daemons");
            assert_eq!(line("HOME"), format!("HOME {}", java.home.display()));
            assert!(line("Java ").starts_with(&format!("Java {}:", java.version)));
        };
        w.app.variant = "release".into();
        // Twice, because a retry must not fall back to another Java.
        for _ in 0..2 {
            let t = w.app.task_name("bundle");
            w.app.gradle(&[&t], After::Nothing);
            check(&mut w, ":app:bundleRelease", &java);
            assert!(w.app.build_label.contains(&format!("although Java {} was chosen", java.version)), "{}", w.app.build_label);
        }
        let k = sign::Key { store: root.join("k.jks"), pass: "secret-pw-1".into(), alias: "upload".into(), key_pass: String::new() };
        sign::create(&w.app.tools, &k, "Ada", "").unwrap();
        for (bundle, task) in [(true, ":app:bundleRelease"), (false, ":app:assembleRelease")] {
            w.app.dialog = Some(Dialog::Sign { variant: "release".into(), bundle, store: k.store.clone(), alias: k.alias.clone(), pass: k.pass.clone(), key_pass: String::new(), error: String::new() });
            for _ in 0..3 { w.frame(vec![]) }
            let (x, y) = w.find("Build and sign"); w.click(x, y);
            check(&mut w, task, &java);
        }
        // With the newer Java picked, the same failure offers the one that fits.
        if let Some(new) = w.app.jdks.iter().find(|j| j.major == 25).cloned() {
            w.app.use_java(Some(new.home.clone()));
            w.app.gradle(&[":app:bundleRelease"], After::Nothing);
            check(&mut w, ":app:bundleRelease", &new);
            assert_eq!(w.app.build_label, "Build failed: Java 25 is too new for Kotlin 1.9.21");
            for _ in 0..3 { w.frame(vec![]) }
            let button = format!("Use Java {} for this project", w.app.java_note().unwrap().better.as_ref().unwrap().version);
            let (x, y) = w.find(&button); w.click(x, y);
            assert!(w.app.java_note().is_none() && w.app.java.jdk.as_ref().unwrap().major < 22);
        }
        std::fs::remove_dir_all(root).unwrap();
    }
    /// A project whose Kotlin is too old for the picked Java fails with a clear line, and builds after one click. Run with LAGHU_SRC and LAGHU_JDK (the newer JDK) set.
    #[test] #[ignore] fn building_with_the_wrong_java() {
        let src = PathBuf::from(std::env::var("LAGHU_SRC").unwrap());
        let root = src.ancestors().find(|p| p.join("gradlew").is_file()).unwrap().to_path_buf();
        let mut w = open(&root);
        w.app.use_java(None);
        println!("automatic: {:?}", w.app.java);
        assert!(w.app.java.warn.is_none() && w.app.java.tell, "{:?}", w.app.java);
        w.app.use_java(Some(std::env::var("LAGHU_JDK").unwrap().into()));
        w.app.gradle(&["clean", ":app:assembleDebug", "--offline"], After::Nothing);
        w.until("the first build", |w| !w.app.building());
        println!("label: {}\n{}", w.app.build_label, w.app.build.lines.iter().filter(|l| l.contains("Java")).take(8).cloned().collect::<Vec<_>>().join("\n"));
        for _ in 0..3 { w.frame(vec![]) }
        assert!(w.app.build_label.starts_with("Build failed: Java") && w.text.contains("is too new for Kotlin"), "{}\n{}", w.app.build_label, w.text);
        let button = format!("Use Java {} for this project", w.app.java.better.as_ref().unwrap().version);
        let (x, y) = w.find(&button); w.click(x, y);
        assert!(w.app.java.warn.is_none() && w.app.java_trouble.is_none(), "{:?}", w.app.java);
        w.app.gradle(&["clean", ":app:assembleDebug", "--offline"], After::Nothing);
        w.until("the second build", |w| !w.app.building());
        println!("label: {}\n{}", w.app.build_label, w.app.build.lines.iter().filter(|l| l.starts_with("Java") || l.contains("BUILD")).cloned().collect::<Vec<_>>().join("\n"));
        assert!(w.app.build_label.starts_with("Build finished"), "{}", w.app.build.lines.join("\n"));
        assert!(!w.app.build.lines.iter().any(|l| l.contains("IllegalArgumentException")));
    }
    #[test] fn settings_from_the_old_name_are_taken_over() {
        let root = std::env::temp_dir().join(format!("laghu-move-{}", std::process::id()));
        let (old, new) = (root.join("ferrostudio"), root.join("laghu"));
        let write = |f: PathBuf, t: &str| { std::fs::create_dir_all(f.parent().unwrap()).unwrap(); std::fs::write(f, t).unwrap() };
        let read = |f: PathBuf| std::fs::read_to_string(f).unwrap_or_default();
        Config::take_over(&old, &new);
        assert!(!new.exists(), "nothing to take over");
        write(old.join("settings.conf"), "light=true\nrecent=/a b\n");
        write(old.join("breakpoints/1.txt"), "3 /a b/X.kt\n");
        write(old.join("servers/kotlin/bin/x"), "large");
        Config::take_over(&old, &new);
        assert_eq!((read(new.join("settings.conf")).as_str(), read(new.join("breakpoints/1.txt")).as_str()), ("light=true\nrecent=/a b\n", "3 /a b/X.kt\n"));
        assert!(!new.join("servers").exists() && old.join("settings.conf").exists() && old.join("breakpoints/1.txt").exists());
        // Later starts keep what was changed since.
        write(new.join("settings.conf"), "light=false\n");
        std::fs::remove_file(new.join("breakpoints/1.txt")).unwrap();
        Config::take_over(&old, &new);
        assert_eq!(read(new.join("settings.conf")), "light=false\n");
        assert!(!new.join("breakpoints/1.txt").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
