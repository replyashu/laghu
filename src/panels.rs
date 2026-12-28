//! Side bar, tool panes, palette and dialogs.
use crate::git::{self, Commit};
use crate::app::*;
use crate::debug::{Req, Step, Var};
use crate::proc::{Cmd, Console};
use crate::project::{self, fuzzy};
use crate::syntax::Lang;
use crate::templates::{self, Template};
use crate::apk::size;
use crate::profile::{Node, Point};
use crate::{apk, inspect, logcat, lsp, sdk, sign};
use eframe::egui::{self, Align2, Color32, FontId, Key, RichText, Stroke, vec2};
use std::path::{Path, PathBuf};

fn rel(p: &Path, root: &Path) -> String { p.strip_prefix(root).unwrap_or(p).display().to_string() }

fn console(ui: &mut egui::Ui, c: &Console, id: &str) {
    let h = ui.text_style_height(&egui::TextStyle::Monospace);
    egui::ScrollArea::both().id_salt(id).auto_shrink([false, false]).stick_to_bottom(true).show_rows(ui, h, c.lines.len(), |ui, r| {
        for l in &c.lines[r] {
            let mut t = RichText::new(l).monospace();
            if l.starts_with("e: ") || l.contains("error:") || l.contains("FAILED") || l.starts_with("FAILURE") { t = t.color(ui.visuals().error_fg_color) }
            else if l.starts_with("w: ") || l.contains("warning:") { t = t.color(ui.visuals().warn_fg_color) }
            else if l.starts_with("$ ") { t = t.strong() }
            ui.add(egui::Label::new(t).wrap_mode(egui::TextWrapMode::Extend));
        }
    });
}

/// A diff with its added and removed lines in colour.
fn diff_text(ui: &mut egui::Ui, text: &str, id: &str) {
    let lines: Vec<&str> = text.lines().collect();
    let h = ui.text_style_height(&egui::TextStyle::Monospace);
    egui::ScrollArea::both().id_salt(id).auto_shrink([false, false]).show_rows(ui, h, lines.len(), |ui, r| for l in &lines[r] {
        let c = match l.as_bytes().first() { Some(b'+') => Color32::from_rgb(0x7d, 0xa8, 0x5c), Some(b'-') => ui.visuals().error_fg_color, Some(b'@') => ACCENT, _ => ui.visuals().text_color() };
        ui.add(egui::Label::new(RichText::new(*l).monospace().color(c)).wrap_mode(egui::TextWrapMode::Extend));
    });
}

impl App {
    pub fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (s, n) in [(Side::Files, "Files"), (Side::Structure, "Structure"), (Side::Git, "Git")] { ui.selectable_value(&mut self.side, s, n); }
        });
        ui.separator();
        match self.side {
            Side::Files => { let root = self.project.as_ref().unwrap().root.clone(); egui::ScrollArea::both().id_salt("tree").auto_shrink([false, false]).show(ui, |ui| self.tree(ui, &root, 0)); }
            Side::Structure => self.structure(ui),
            Side::Git => self.git_side(ui),
        }
    }

    fn tree(&mut self, ui: &mut egui::Ui, dir: &Path, depth: usize) {
        if !self.dirs.contains_key(dir) {
            let mut v: Vec<(PathBuf, bool)> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| (e.path(), e.path().is_dir())).filter(|(p, _)| p.file_name().is_some_and(|n| n != ".git" && n != ".DS_Store" && n != ".gradle" && n != ".kotlin" && n != ".idea")).collect();
            v.sort_by_key(|(p, d)| (!d, p.file_name().unwrap_or_default().to_string_lossy().to_lowercase()));
            self.dirs.insert(dir.into(), v);
        }
        let mut rows = self.dirs[dir].clone();
        if depth == 0 { rows.insert(0, (dir.into(), true)) }
        for (i, (p, is_dir)) in rows.into_iter().enumerate() {
            let root_row = depth == 0 && i == 0;
            let mut name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
            // com/example/app reads better on one row.
            let mut end = p.clone();
            let in_source = self.project.as_ref().and_then(|p| dir.strip_prefix(&p.root).ok()).is_some_and(|r| r.components().any(|c| c.as_os_str() == "java" || c.as_os_str() == "kotlin"));
            if is_dir && !root_row && in_source {
                while let Ok(mut d) = std::fs::read_dir(&end) {
                    let (Some(Ok(only)), None) = (d.next(), d.next()) else { break };
                    if !only.path().is_dir() { break }
                    end = only.path();
                    name = format!("{name}.{}", end.file_name().unwrap_or_default().to_string_lossy());
                }
            }
            let open = is_dir && self.open_dirs.contains(&end);
            let sel = self.buffers.get(self.active).is_some_and(|b| b.path == p);
            let indent = if root_row { 0 } else { depth + 1 } as f32 * 12.0;
            let g = ui.painter().layout_no_wrap(name, FontId::proportional(13.0), ui.visuals().text_color());
            let (rect, resp) = ui.allocate_exact_size(vec2((indent + g.size().x + 26.0).max(ui.available_width()), 20.0), egui::Sense::click());
            if sel || resp.hovered() { ui.painter().rect_filled(rect, 3, if sel { ui.visuals().selection.bg_fill } else { ui.visuals().widgets.hovered.weak_bg_fill }); }
            let x = rect.left() + indent;
            if is_dir { 
                let c = egui::pos2(x + 8.0, rect.center().y);
                let pts = if open { [vec2(-4.0, -2.0), vec2(4.0, -2.0), vec2(0.0, 3.0)] } else { [vec2(-2.0, -4.0), vec2(3.0, 0.0), vec2(-2.0, 4.0)] };
                ui.painter().add(egui::Shape::convex_polygon(pts.map(|p| c + p).to_vec(), ui.visuals().weak_text_color(), egui::Stroke::NONE));
             }
            else {
                let c = match Lang::of(&p) { Lang::Kotlin => Color32::from_rgb(0xa8, 0x7b, 0xe0), Lang::Java => Color32::from_rgb(0x5b, 0x9b, 0xd5), Lang::Xml => Color32::from_rgb(0xd0, 0x67, 0x3f), _ => Color32::from_gray(0x80) };
                ui.painter().rect_filled(egui::Rect::from_center_size(egui::pos2(x + 8.0, rect.center().y), vec2(5.0, 9.0)), 1, c);
            }
            ui.painter().galley(egui::pos2(x + 18.0, rect.center().y - g.size().y / 2.0), g, Color32::WHITE);
            if resp.clicked() {
                if is_dir { if !self.open_dirs.remove(&end) { self.open_dirs.insert(end.clone()); } } else { self.open_file(&p, None) }
            }
            resp.context_menu(|ui| {
                let into = if is_dir { end.clone() } else { p.parent().unwrap().to_path_buf() };
                if ui.button("New file…").clicked() { self.dialog = Some(Dialog::NewFile { dir: into.clone(), name: String::new(), folder: false, error: String::new() }) }
                if into.components().any(|c| matches!(c.as_os_str().to_str(), Some("java" | "kotlin"))) && ui.button("New activity…").clicked() { self.activity_dialog(Some(into.clone())) }
                if ui.button("New folder…").clicked() { self.dialog = Some(Dialog::NewFile { dir: into, name: String::new(), folder: true, error: String::new() }) }
                if !root_row && p.is_file() && ui.button("Git history").clicked() { self.show_history(Some(p.clone())) }
                if ui.button("Copy path").clicked() { self.ctx.copy_text(p.display().to_string()) }
                if p.extension().is_some_and(|e| e == "apk") && ui.button("Analyze APK").clicked() { self.analyze(p.clone()) }
                if !root_row {
                    ui.separator();
                    if ui.button("Rename…").clicked() { self.dialog = Some(Dialog::Rename { path: p.clone(), name: p.file_name().unwrap_or_default().to_string_lossy().into(), error: String::new() }) }
                    if ui.button("Delete…").clicked() { self.dialog = Some(Dialog::Delete(p.clone())) }
                }
            });
            if root_row && !open { return }
            if open && !root_row { self.tree(ui, &end, depth + 1) }
        }
    }

    fn structure(&mut self, ui: &mut egui::Ui) {
        let (Some(b), Some(p)) = (self.buffers.get(self.active), &self.project) else { ui.weak("Open a file to see its structure."); return };
        let path = b.path.clone();
        let mut go = None;
        egui::ScrollArea::both().id_salt("structure").auto_shrink([false, false]).show(ui, |ui| for s in p.index.symbols.iter().filter(|s| s.file == path) {
            let pad = if s.container.is_empty() || s.container.starts_with("R.") { "" } else { "    " };
            ui.horizontal(|ui| { ui.label(pad); ui.weak(s.kind); if ui.add(egui::Button::new(&s.name).frame(false)).clicked() { go = Some(s.line) } });
        });
        if let Some(l) = go { self.open_file(&path, Some((l, 1))) }
    }

    fn git_side(&mut self, ui: &mut egui::Ui) {
        let Some(g) = self.project.as_ref().and_then(|p| p.git.clone()) else {
            ui.weak("This project is not in a Git repository.");
            if ui.button("Create repository").clicked() {
                let c = Cmd::new("git", &["init"]).cwd(&self.project.as_ref().unwrap().root);
                self.task(move || match c.output() { Ok(_) => Msg::Note("Repository created.".into(), false), Err(e) => Msg::Note(e, true) });
            }
            return;
        };
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        ui.horizontal_wrapped(|ui| {
            let mut run = None;
            ui.menu_button(format!("{} ▾", if g.branch.is_empty() { "No branch" } else { &g.branch }), |ui| {
                if ui.button("New branch…").clicked() { self.dialog = Some(Dialog::NewBranch { name: String::new(), from: None, error: String::new() }); ui.close() }
                ui.separator();
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| for b in &g.branches {
                    if b.current { ui.strong(format!("{}  {}", b.name, b.track)); continue }
                    ui.menu_button(format!("{}  {}", b.name, b.track), |ui| {
                        if ui.button("Switch to it").clicked() {
                            // A branch of a server gets a local one that follows it, unless that exists.
                            let short = b.name.split_once('/').map_or("", |x| x.1);
                            let local = g.branches.iter().any(|l| !l.remote && l.name == short);
                            let a = if !b.remote { args(&["switch", &b.name]) } else if local { args(&["switch", short]) } else { args(&["switch", "--track", &b.name]) };
                            run = Some((a, format!("Switched to {}.", if b.remote { short } else { &b.name })));
                            ui.close()
                        }
                        if !g.branch.is_empty() && ui.button(format!("Merge it into {}", g.branch)).clicked() { run = Some((args(&["merge", "--no-edit", &b.name]), format!("Merged {} into {}.", b.name, g.branch))); ui.close() }
                        if !b.remote && ui.button("Delete…").clicked() {
                            self.dialog = Some(Dialog::GitAsk { title: format!("Delete the branch {}?", b.name), detail: "Git refuses this if the branch has commits that are not merged.".into(), go: "Delete".into(), steps: vec![args(&["branch", "-d", "--", &b.name])], done: format!("Deleted {}.", b.name) });
                            ui.close()
                        }
                    });
                });
            });
            if let Some((a, done)) = run { self.git_do(vec![a], done) }
            if ui.button("Refresh").clicked() { self.refresh_git() }
            if ui.button("Pull").clicked() { let c = self.git_cmd(&["pull", "--ff-only"]); self.term_run(c) }
            if ui.button("Push").clicked() { let c = self.push_cmd(&g); self.term_run(c) }
            if ui.button("History").clicked() { self.show_history(None) }
        });
        if let Some(doing) = g.doing {
            let left = g.files.iter().filter(|f| git::conflicted(&f.0)).count();
            ui.colored_label(ui.visuals().warn_fg_color, if left > 0 { format!("A {doing} is waiting for {left} conflicted file{}.", if left == 1 { "" } else { "s" }) } else { format!("All conflicts of this {doing} are solved.") });
            ui.horizontal(|ui| {
                let a = if doing == "merge" { args(&["commit", "--no-edit"]) } else { args(&[doing, "--continue"]) };
                if ui.add_enabled(left == 0, egui::Button::new(format!("Finish {doing}"))).on_disabled_hover_text("Solve the conflicts and mark the files as solved first.").clicked() { self.git_do(vec![a], format!("Finished the {doing}.")) }
                if ui.button(format!("Abort {doing}…")).clicked() { self.dialog = Some(Dialog::GitAsk { title: format!("Abort the {doing}?"), detail: "The files go back to how they were before it. What you have solved so far is lost.".into(), go: "Abort it".into(), steps: vec![args(&[doing, "--abort"])], done: format!("Aborted the {doing}.") }) }
            });
        }
        ui.add(egui::TextEdit::multiline(&mut self.commit_msg).hint_text("Commit message").desired_rows(2).desired_width(f32::INFINITY));
        let ready = g.doing.is_none() && !self.commit_pick.is_empty() && !self.commit_msg.trim().is_empty();
        ui.horizontal(|ui| {
            if ui.add_enabled(ready, egui::Button::new(format!("Commit {} of {}", self.commit_pick.len(), g.files.len()))).on_disabled_hover_text(if g.doing.is_some() { "Finish or abort what is in progress first." } else { "Tick some files and write a message." }).clicked() && self.save_all() {
                let mut files: Vec<&str> = self.commit_pick.iter().map(String::as_str).collect();
                files.sort();
                let msg = self.commit_msg.clone();
                let add = self.git_cmd(&[&["add", "-A", "--"], &files[..]].concat());
                let com = self.git_cmd(&[&["commit", "-m", &msg, "--"], &files[..]].concat());
                self.commit_msg.clear();
                self.task(move || match add.output().and_then(|_| com.output()) { Ok(o) => Msg::Note(o.lines().next().unwrap_or("Committed.").into(), false), Err(e) => Msg::Note(format!("Commit failed: {}", e.trim()), true) });
            }
            if ui.button("All").clicked() { self.commit_pick = g.files.iter().map(|f| f.1.clone()).collect() }
            if ui.button("None").clicked() { self.commit_pick.clear() }
        });
        egui::ScrollArea::both().id_salt("git").auto_shrink([false, false]).show(ui, |ui| {
            if g.files.is_empty() { ui.weak("No changes."); }
            for (st, f) in &g.files {
                ui.horizontal(|ui| {
                    let mut on = self.commit_pick.contains(f);
                    if ui.checkbox(&mut on, "").changed() { if on { self.commit_pick.insert(f.clone()); } else { self.commit_pick.remove(f); } }
                    let (t, c) = match st.trim() { _ if git::conflicted(st) => ("conflict", ui.visuals().error_fg_color), "??" | "A" => ("new", Color32::from_rgb(0x7d, 0xa8, 0x5c)), "D" => ("deleted", ui.visuals().error_fg_color), _ => ("changed", ui.visuals().warn_fg_color) };
                    ui.label(RichText::new(t).color(c).small());
                    let short = f.rsplit('/').next().unwrap_or(f);
                    if ui.add(egui::Button::new(short).frame(false)).on_hover_text(f).clicked() {
                        let full = g.top.join(f);
                        if git::conflicted(st) && full.is_file() { let at = std::fs::read_to_string(&full).ok().and_then(|t| git::conflicts(&t).first().map(|c| t[..c.all.start].matches('\n').count() + 1)); self.open_file(&full, at.map(|l| (l, 1))); return }
                        let c = if st == "??" { self.git_cmd(&["diff", "--no-index", "--", "/dev/null", f]) } else { self.git_cmd(&["diff", "HEAD", "--", f]) };
                        let f = f.clone();
                        // --no-index exits with 1 when files differ, so both results carry the diff.
                        self.task(move || Msg::Diff(f, c.output().unwrap_or_else(|e| e)));
                    }
                    if git::conflicted(st) {
                        let full = g.top.join(f);
                        if full.is_file() && ui.small_button("Mark as solved").clicked() && self.save_all() {
                            if std::fs::read_to_string(&full).is_ok_and(|t| !git::conflicts(&t).is_empty()) { self.notify(format!("{short} still has conflicts."), true) }
                            else { self.git_do(vec![args(&["add", "--", f])], format!("{short} is solved.")) }
                        }
                        // One side deleted the file, so there is nothing to merge in it.
                        if st.contains('D') && ui.small_button("Delete file…").clicked() { self.dialog = Some(Dialog::GitAsk { title: format!("Solve this by deleting {short}?"), detail: f.clone(), go: "Delete".into(), steps: vec![args(&["rm", "-f", "--", f])], done: format!("{short} is deleted.") }) }
                    }
                });
            }
        });
    }
    /// The first push of a branch also says where it goes.
    fn push_cmd(&self, g: &git::Git) -> Cmd {
        let c = self.git_cmd(&["push"]);
        let has = Cmd { args: ["rev-parse", "--abbrev-ref", "@{upstream}"].map(String::from).into(), ..c.clone() }.output().is_ok();
        let remote = Cmd { args: vec!["remote".into()], ..c.clone() }.output().unwrap_or_default();
        match remote.lines().find(|r| *r == "origin").or(remote.lines().next()) { Some(r) if !has && !g.branch.is_empty() => Cmd { args: ["push", "-u", r, &g.branch].map(String::from).into(), ..c }, _ => c }
    }
    fn resources_pane(&mut self, ui: &mut egui::Ui) {
        use crate::app::Kind;
        let Some(dir) = self.res_dir() else { ui.weak("Open a project first."); return };
        if self.res.table.dir != dir { self.load_strings() }
        ui.horizontal(|ui| {
            for (k, t) in [(Kind::Strings, "Translations"), (Kind::Pictures, "Pictures"), (Kind::Colors, "Colors")] { ui.selectable_value(&mut self.res.kind, k, t); }
            ui.separator();
            ui.add(egui::TextEdit::singleline(&mut self.res.filter).hint_text("Filter").desired_width(140.0));
            if ui.button("Refresh").clicked() { self.load_strings() }
            if self.res.kind == Kind::Pictures && ui.button("Import SVG…").clicked() && let Some(f) = rfd::FileDialog::new().add_filter("SVG", &["svg"]).pick_file() { self.import_vector(&f) }
            if self.res.kind == Kind::Strings {
                ui.checkbox(&mut self.res.missing, "Only missing");
                ui.menu_button("Add language", |ui| {
                    ui.label("Language code, such as de, pt-rBR or b+sr+Latn");
                    let r = ui.text_edit_singleline(&mut self.res.lang);
                    let l = self.res.lang.trim().to_string();
                    let ok = crate::res::language(&l) && !self.res.table.langs.contains(&l);
                    if ui.add_enabled(ok, egui::Button::new("Add")).clicked() || (ok && r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                        let d = dir.join(format!("values-{l}"));
                        let f = d.join("strings.xml");
                        // The folder can be there already with other values in it.
                        let made = std::fs::create_dir_all(&d).and_then(|_| if f.exists() { Ok(()) } else { std::fs::write(&f, "<resources>\n</resources>\n") });
                        match made { Ok(()) => { self.res.lang.clear(); self.load_strings(); self.refresh_git() } Err(e) => self.notify(e.to_string(), true) }
                        ui.close()
                    }
                });
            }
        });
        let q = self.res.filter.to_lowercase();
        match self.res.kind {
            Kind::Strings => self.strings_view(ui, &q),
            Kind::Pictures => {
                let Some(p) = &self.project else { return };
                // One entry per name, with the sharpest of its versions.
                let mut all: std::collections::BTreeMap<(String, String), Vec<PathBuf>> = Default::default();
                for f in p.index.files.iter().filter(|f| f.starts_with(&dir)) {
                    let folder = f.parent().and_then(|d| d.file_name()).unwrap_or_default().to_string_lossy().to_string();
                    let kind = folder.split('-').next().unwrap_or("").to_string();
                    let name = f.file_name().unwrap_or_default().to_string_lossy().split('.').next().unwrap_or("").to_string();
                    if matches!(kind.as_str(), "drawable" | "mipmap") && !name.is_empty() && name.to_lowercase().contains(&q) { all.entry((name, kind)).or_default().push(f.clone()) }
                }
                if all.is_empty() { ui.weak("No pictures."); }
                let all: Vec<_> = all.into_iter().collect();
                let cols = ((ui.available_width() / 128.0) as usize).max(1);
                egui::ScrollArea::vertical().id_salt("pictures").auto_shrink([false, false]).show_rows(ui, 104.0, all.len().div_ceil(cols), |ui, r| for row in r {
                    ui.horizontal(|ui| for ((name, kind), files) in all.iter().skip(row * cols).take(cols) {
                        let best = files.iter().find(|f| f.extension().is_some_and(|e| e == "xml") && self.picture(f).is_some()).or(files.iter().max_by_key(|f| f.metadata().map_or(0, |m| m.len()))).unwrap().clone();
                        let pic = self.picture(&best);
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(120.0, 100.0), egui::Sense::click());
                        if resp.hovered() { ui.painter().rect_filled(rect, 4, ui.visuals().widgets.hovered.bg_fill); }
                        let area = egui::Rect::from_center_size(rect.center_top() + egui::vec2(0.0, 38.0), egui::Vec2::splat(64.0));
                        match pic {
                            Some(t) => { let z = t.resolution_vec2(); let z = z * (64.0 / z.max_elem()); ui.painter().image(t.id(), egui::Rect::from_center_size(area.center(), z), egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE); }
                            None => { ui.painter().text(area.center(), egui::Align2::CENTER_CENTER, best.extension().unwrap_or_default().to_string_lossy(), egui::FontId::proportional(13.0), ui.visuals().weak_text_color()); }
                        }
                        let short: String = if name.chars().count() > 17 { name.chars().take(16).chain(['…']).collect() } else { name.clone() };
                        ui.painter().text(rect.center_bottom() - egui::vec2(0.0, 12.0), egui::Align2::CENTER_CENTER, short, egui::FontId::proportional(12.0), ui.visuals().text_color());
                        let full = format!("@{kind}/{name}");
                        resp.context_menu(|ui| {
                            for t in [full.clone(), format!("R.{kind}.{name}")] { if ui.button(format!("Copy {t}")).clicked() { self.ctx.copy_text(t); ui.close() } }
                            if best.extension().is_some_and(|e| e == "xml") && ui.button("Open").clicked() { self.open_file(&best, None); ui.close() }
                        });
                        if resp.on_hover_text(format!("{full}\n{}", files.iter().map(|f| f.strip_prefix(&dir).unwrap_or(f).display().to_string()).collect::<Vec<_>>().join("\n"))).clicked() && best.extension().is_some_and(|e| e == "xml") { self.open_file(&best, None) }
                    });
                });
            }
            Kind::Colors => {
                let Some(p) = &self.project else { return };
                let mut v: Vec<(String, String)> = p.index.resources.iter().filter(|(k, _)| k.starts_with("@color/") && k.to_lowercase().contains(&q)).map(|(k, v)| (k.clone(), v.clone())).collect();
                v.sort();
                if v.is_empty() { ui.weak("No colors."); }
                let mut go = None;
                let h = ui.spacing().interact_size.y;
                egui::ScrollArea::vertical().id_salt("colors").auto_shrink([false, false]).show_rows(ui, h, v.len(), |ui, r| for (k, x) in &v[r] {
                    ui.horizontal(|ui| {
                        // A colour can be the name of another one.
                        let mut c = x;
                        for _ in 0..8 { match p.index.resources.get(c) { Some(n) => c = n, None => break } }
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(28.0, 16.0), egui::Sense::hover());
                        if let Some(c) = crate::layout::color(c) { ui.painter().rect_filled(rect, 3, c); }
                        ui.painter().rect_stroke(rect, 3, egui::Stroke::new(1.0, ui.visuals().weak_text_color()), egui::StrokeKind::Inside);
                        if ui.add(egui::Button::new(&k[7..]).frame(false)).on_hover_text("Open").clicked() { go = p.index.symbols.iter().find(|s| s.name == k[7..] && s.container == "R.color").map(|s| (s.file.clone(), s.line)) }
                        ui.weak(x);
                        if ui.small_button("Copy name").clicked() { self.ctx.copy_text(k.clone()) }
                    });
                });
                if let Some((f, l)) = go { self.open_file(&f, Some((l, 1))) }
            }
        }
    }
    fn strings_view(&mut self, ui: &mut egui::Ui, q: &str) {
        const W: f32 = 230.0;
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.res.key).hint_text("Name of a new string").desired_width(180.0));
            ui.add(egui::TextEdit::singleline(&mut self.res.value).hint_text("Its text").desired_width(260.0));
            let k = self.res.key.trim().to_string();
            let bad = if self.res.table.rows.iter().any(|r| r.key == k) { Some("This name is already used.") } else { crate::res::name_error(&k, false) };
            if ui.add_enabled(bad.is_none(), egui::Button::new("Add string")).on_disabled_hover_text(bad.unwrap_or("")).clicked() { let v = self.res.value.clone(); if self.set_string(&k, 0, Some(&v)) { (self.res.key, self.res.value) = Default::default() } }
        });
        let t = self.res.table.clone();
        let rows: Vec<&crate::res::Row> = t.rows.iter().filter(|r| (q.is_empty() || r.key.to_lowercase().contains(q) || r.cells.iter().flatten().any(|c| c.0.to_lowercase().contains(q))) && (!self.res.missing || (!r.fixed && r.cells.iter().any(|c| c.is_none())))).collect();
        let mut typing = false;
        let mut drop = None;
        egui::ScrollArea::horizontal().id_salt("languages").auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_sized([W, 18.0], egui::Label::new(RichText::new(format!("{} strings", rows.len())).weak()));
                for (i, l) in t.langs.iter().enumerate() {
                    let left = t.rows.iter().filter(|r| !r.fixed && r.cells[i].is_none()).count();
                    ui.add_sized([W, 18.0], egui::Label::new(RichText::new(format!("{}{}", if l.is_empty() { "Default" } else { l }, if left > 0 { format!("  ({left} missing)") } else { String::new() })).strong()));
                }
            });
            egui::ScrollArea::vertical().id_salt("strings").auto_shrink([false, false]).show_rows(ui, 22.0, rows.len(), |ui, r| for row in &rows[r] {
                ui.horizontal(|ui| {
                    ui.add_sized([W - 28.0, 20.0], egui::Label::new(&row.key).truncate()).on_hover_text(if row.fixed { format!("{} is marked as not to be translated", row.key) } else { row.key.clone() });
                    if ui.small_button("×").on_hover_text("Delete this string").clicked() { drop = Some(row.key.clone()) }
                    for (i, c) in row.cells.iter().enumerate() {
                        let old = c.as_ref().map_or("", |c| &c.0);
                        let mine = self.res.draft.as_ref().is_some_and(|d| d.0 == row.key && d.1 == i);
                        let mut now = if mine { self.res.draft.as_ref().unwrap().2.clone() } else { old.to_string() };
                        let hint = if c.is_none() && !row.fixed { "Missing" } else { "" };
                        let e = ui.add_sized([W, 20.0], egui::TextEdit::singleline(&mut now).id_salt(("string", &row.key, i)).hint_text(RichText::new(hint).color(ui.visuals().warn_fg_color)));
                        if e.changed() { self.res.draft = Some((row.key.clone(), i, now)) }
                        if e.has_focus() && self.res.draft.as_ref().is_some_and(|d| d.0 == row.key && d.1 == i) { typing = true }
                    }
                });
            });
        });
        // Leaving a field saves it, also when it has scrolled away. Escape takes the old text back.
        if !typing && let Some((key, lang, text)) = self.res.draft.take() && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            let old = t.rows.iter().find(|r| r.key == key).and_then(|r| r.cells.get(lang)?.as_ref()).map(|c| c.0.clone());
            // An emptied translation goes back to the default text. The default itself may be empty.
            let new = if text.is_empty() && lang > 0 { None } else { Some(text.as_str()) };
            if old.as_deref() != new { self.set_string(&key, lang, new); }
        }
        if let Some(k) = drop { self.dialog = Some(Dialog::DeleteString(k)) }
    }
    fn tests_pane(&mut self, ui: &mut egui::Ui) {
        use crate::testing::State;
        let count = |s| self.tests.cases.iter().filter(|c| c.state == s).count();
        let (ok, bad, skip) = (count(State::Passed), count(State::Failed), count(State::Skipped));
        let mut run = None;
        ui.horizontal(|ui| {
            ui.strong("Tests");
            if let Some(r) = &self.tests.run {
                let busy = self.building();
                if ui.add_enabled(!busy, egui::Button::new("Run again")).clicked() { run = Some(r.clone()) }
                if bad > 0 && ui.add_enabled(!busy, egui::Button::new("Run failed again")).clicked() {
                    let only = self.tests.cases.iter().filter(|c| c.state == State::Failed).map(|c| format!("{}#{}", c.class, c.name.split('[').next().unwrap_or(&c.name))).collect();
                    run = Some(crate::testing::Run { only, ..r.clone() });
                }
                if busy { ui.spinner(); }
            }
            if !self.tests.cases.is_empty() {
                ui.label(format!("{ok} passed, {bad} failed, {skip} skipped, {:.1} s", self.tests.cases.iter().map(|c| c.secs).sum::<f32>()));
                ui.checkbox(&mut self.tests.failed, "Only failed");
            }
        });
        if let Some(r) = run { self.run_tests(r); return }
        if self.tests.cases.is_empty() { ui.weak("Put the cursor in a test and choose Build, Run test at cursor."); return }
        let mut open = None;
        egui::Panel::left("cases").resizable(true).default_size(460.0).show(ui, |ui| egui::ScrollArea::both().id_salt("cases").auto_shrink([false, false]).show(ui, |ui| {
            let mut class = "";
            for (i, c) in self.tests.cases.iter().enumerate().filter(|c| !self.tests.failed || c.1.state == State::Failed) {
                if c.class != class { class = &c.class; ui.strong(class); }
                ui.horizontal(|ui| {
                    let (t, col) = match c.state { State::Passed => ("passed", Color32::from_rgb(0x7d, 0xa8, 0x5c)), State::Failed => ("failed", ui.visuals().error_fg_color), State::Skipped => ("skipped", ui.visuals().weak_text_color()) };
                    ui.label(RichText::new(t).small().color(col));
                    if ui.selectable_label(self.tests.open == Some(i), &c.name).clicked() { open = Some(i) }
                    ui.weak(format!("{:.2} s", c.secs));
                });
            }
        }));
        if let Some(c) = self.tests.open.and_then(|i| self.tests.cases.get(i)) {
            if c.detail.is_empty() { ui.weak(if c.state == State::Skipped { "This test was skipped." } else { "This test passed." }); }
            egui::ScrollArea::both().id_salt("trace").auto_shrink([false, false]).show(ui, |ui| ui.add(egui::Label::new(RichText::new(&c.detail).monospace()).wrap_mode(egui::TextWrapMode::Extend)));
        }
        if let Some(i) = open { self.tests.open = Some(i); let c = self.tests.cases[i].clone(); self.open_test(&c) }
    }
    fn history_pane(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.strong(self.history.file.as_ref().map_or("Project".into(), |f| f.file_name().unwrap_or_default().to_string_lossy().to_string()));
            ui.add(egui::TextEdit::singleline(&mut self.history.filter).hint_text("Filter by message, person or commit").desired_width(260.0));
            if self.history.file.is_some() && ui.button("Whole project").clicked() { self.show_history(None) }
            if let Some(p) = self.buffers.get(self.active).map(|b| b.path.clone()).filter(|p| self.history.file.as_ref() != Some(p)) && ui.button("Only the open file").clicked() { self.show_history(Some(p)) }
        });
        let q = self.history.filter.to_lowercase();
        let rows: Vec<Commit> = self.history.commits.iter().filter(|c| q.is_empty() || [&c.subject, &c.who, &c.hash, &c.refs].iter().any(|t| t.to_lowercase().contains(&q))).cloned().collect();
        egui::Panel::left("commits").resizable(true).default_size(520.0).show(ui, |ui| {
            if rows.is_empty() { ui.weak("No commits."); }
            let h = ui.spacing().interact_size.y;
            egui::ScrollArea::both().id_salt("commits").auto_shrink([false, false]).show_rows(ui, h, rows.len(), |ui, r| for c in &rows[r] {
                ui.horizontal(|ui| {
                    let row = ui.selectable_label(self.history.open == c.hash, RichText::new(&c.subject)).on_hover_text(&c.hash);
                    if row.clicked() { self.show_commit(c) }
                    let branch = self.project.as_ref().and_then(|p| p.git.as_ref()).map(|g| g.branch.clone()).unwrap_or_default();
                    row.context_menu(|ui| {
                        if ui.button("Copy commit id").clicked() { self.ctx.copy_text(c.hash.clone()); ui.close() }
                        if ui.button("New branch from here…").clicked() { self.dialog = Some(Dialog::NewBranch { name: String::new(), from: Some(c.clone()), error: String::new() }); ui.close() }
                        for (verb, text, title) in [("cherry-pick", format!("Copy onto {branch}…"), format!("Copy this commit onto {branch}?")), ("revert", format!("Undo on {branch}…"), format!("Add a commit to {branch} that undoes this one?"))] {
                            if !branch.is_empty() && ui.button(text).clicked() {
                                let mut a = vec![verb.to_string()];
                                if verb == "revert" { a.push("--no-edit".into()) }
                                a.push(c.hash.clone());
                                self.dialog = Some(Dialog::GitAsk { title, detail: format!("{}  {}", c.short, c.subject), go: "Go ahead".into(), steps: vec![a], done: "Added a commit.".into() });
                                ui.close()
                            }
                        }
                    });
                    if !c.refs.is_empty() { ui.label(RichText::new(&c.refs).small().color(ACCENT)); }
                    ui.weak(format!("{}, {}", c.who, c.when));
                });
            });
        });
        if self.history.open.is_empty() { ui.weak("Pick a commit to see what it changed. Right-click it for more."); } else { diff_text(ui, &self.history.detail, "commit") }
    }
    #[cfg(unix)]
    fn term_run(&mut self, c: Cmd) { let n = c.line(); self.open_term(c, &n) }
    #[cfg(unix)]
    fn open_term(&mut self, c: Cmd, name: &str) {
        self.pane = Some(Pane::Terminal);
        let ctx = self.ctx.clone();
        match crate::term::Term::start(&self.tools.env(c), name, move || ctx.request_repaint()) { Ok(t) => { self.terms.push(t); self.term_tab = self.terms.len() - 1; self.term_input = "focus".into() } Err(e) => self.notify(e, true) }
    }
    #[cfg(unix)]
    pub fn open_shell(&mut self) {
        let root = self.project.as_ref().map(|p| p.root.clone()).unwrap_or(sdk::home());
        let sh = std::env::var("SHELL").ok().filter(|s| Path::new(s).is_file()).unwrap_or("/bin/sh".into());
        let name = sh.rsplit('/').next().unwrap_or("shell").to_string();
        self.open_term(Cmd::new(sh, &["-l"]).cwd(&root), &name)
    }
    #[cfg(unix)]
    fn terminal_pane(&mut self, ui: &mut egui::Ui) {
        if self.terms.is_empty() { self.open_shell() }
        let mut close = None;
        ui.horizontal(|ui| {
            for (i, t) in self.terms.iter().enumerate() {
                let n = match t.ended { None => t.title().to_string(), Some(0) => format!("{} (done)", t.title()), Some(c) => format!("{} (exit {c})", t.title()) };
                if ui.selectable_label(i == self.term_tab, n).clicked() { self.term_tab = i; self.term_input = "focus".into() }
                if ui.add(egui::Button::new(RichText::new("×").weak()).frame(false)).on_hover_text("Close this terminal").clicked() { close = Some(i) }
            }
            if ui.small_button("New").clicked() { self.open_shell() }
        });
        if let Some(i) = close { self.terms.remove(i); if self.terms.is_empty() { self.pane = None; return } if self.term_tab >= i { self.term_tab = self.term_tab.saturating_sub(1) } }
        let (th, focus) = (self.theme(), !std::mem::take(&mut self.term_input).is_empty());
        self.term_tab = self.term_tab.min(self.terms.len().saturating_sub(1));
        if let Some(t) = self.terms.get_mut(self.term_tab) { ui.push_id(self.term_tab, |ui| self.term_focus = t.show(ui, &th, focus)); }
    }
    #[cfg(windows)]
    fn term_run(&mut self, c: Cmd) { self.pane = Some(Pane::Terminal); self.term.line(format!("$ {}", c.line())); self.spawn(Work::Terminal, c); }

    pub fn pane(&mut self, ui: &mut egui::Ui, p: Pane) {
        // Panels shrink to their content, so claim the height the person chose.
        ui.set_min_height(ui.available_height());
        ui.add_space(3.0);
        match p {
            Pane::Build => {
                ui.horizontal(|ui| { ui.strong("Build"); ui.label(&self.build_label); if ui.small_button("Copy").clicked() { self.ctx.copy_text(self.build.lines.join("\n")) } });
                console(ui, &self.build, "build");
            }
            Pane::Problems => self.problems_pane(ui),
            Pane::Logcat => self.logcat_pane(ui),
            Pane::Terminal => self.terminal_pane(ui),
            Pane::Devices => self.devices_pane(ui),
            Pane::Sdk => self.sdk_pane(ui),
            Pane::Search => self.search_pane(ui),
            Pane::Apk => self.apk_pane(ui),
            Pane::Debug => self.debug_pane(ui),
            Pane::Profile => self.profile_pane(ui),
            Pane::Inspect => self.inspect_pane(ui),
            Pane::History => self.history_pane(ui),
            Pane::Tests => self.tests_pane(ui),
            Pane::Resources => self.resources_pane(ui),
            Pane::Diff => {
                ui.strong(&self.diff.0);
                diff_text(ui, &self.diff.1, "diff");
            }
        }
    }

    fn inspect_pane(&mut self, ui: &mut egui::Ui) {
        let was = self.insp.look;
        ui.horizontal(|ui| {
            for (v, t) in [(Look::Layout, "Layout"), (Look::Files, "App files"), (Look::Data, "Databases")] { ui.selectable_value(&mut self.insp.look, v, t); }
            ui.separator();
            if ui.add_enabled(!self.insp.busy, egui::Button::new(if self.insp.look == Look::Layout { "Capture screen" } else { "Refresh" })).clicked() {
                match self.insp.look {
                    Look::Layout => self.look_at_screen(),
                    Look::Files => { let d = self.insp.dir.clone(); self.look_at_files(d) }
                    Look::Data => if self.insp.db.is_some() && !self.insp.table.is_empty() { let (t, p) = (self.insp.table.clone(), self.insp.page); self.read_db(t, Some(p), true) } else { self.look_at_dbs() },
                }
            }
            if self.insp.busy { ui.spinner(); }
            if let Some(a) = &self.insp.at { ui.weak(&a.app); }
        });
        ui.separator();
        // The first visit to a tab loads it.
        if was != self.insp.look && !self.insp.busy { match self.insp.look { Look::Files if self.insp.files.is_none() => self.look_at_files(String::new()), Look::Data if self.insp.dbs.is_none() => self.look_at_dbs(), _ => {} } }
        match self.insp.look { Look::Layout => self.layout_view(ui), Look::Files => self.files_view(ui), Look::Data => self.data_view(ui) }
    }
    fn layout_view(&mut self, ui: &mut egui::Ui) {
        let (Some(root), Some(tex)) = (&self.insp.root, &self.insp.shot) else { ui.weak("Capture the screen of the device to see which views it is made of."); return };
        let mut pick: Option<Vec<usize>> = None;
        let mut open = None;
        let size = self.insp.size;
        let (h, w) = (ui.available_height(), ui.available_width());
        let scale = (h / size[1] as f32).min(w * 0.4 / size[0] as f32);
        ui.horizontal_top(|ui| {
            let (r, resp) = ui.allocate_exact_size(vec2(size[0] as f32 * scale, size[1] as f32 * scale), egui::Sense::click());
            egui::Image::new(tex).paint_at(ui, r);
            let to = |b: &[i32; 4]| egui::Rect::from_min_max(r.min + vec2(b[0] as f32, b[1] as f32) * scale, r.min + vec2(b[2] as f32, b[3] as f32) * scale).intersect(r);
            let under = resp.hover_pos().and_then(|p| { let p = (p - r.min) / scale; inspect::hit(root, p.x as i32, p.y as i32) });
            if let Some(v) = under.as_ref().and_then(|p| inspect::view(root, p)) { ui.painter().rect_stroke(to(&v.rect), 0, Stroke::new(1.0, Color32::from_rgb(0x5b, 0x9b, 0xd5)), egui::StrokeKind::Inside); }
            if let Some(v) = inspect::view(root, &self.insp.sel) { ui.painter().rect_stroke(to(&v.rect), 0, Stroke::new(2.0, crate::app::ACCENT), egui::StrokeKind::Inside); }
            if resp.clicked() { pick = under }
            let rest = ui.available_width();
            ui.allocate_ui(vec2(rest * 0.6, h), |ui| egui::ScrollArea::both().id_salt("views").auto_shrink([false, false]).show(ui, |ui| view_tree(ui, root, &mut vec![], &self.insp.sel, self.insp.show_sel, &mut pick)));
            ui.vertical(|ui| if let Some(v) = inspect::view(root, &self.insp.sel) {
                ui.strong(&v.class);
                egui::Grid::new("view").num_columns(2).show(ui, |ui| {
                    let b = v.rect;
                    for (k, t) in [("Id", v.id.clone()), ("Text", v.text.clone()), ("Description", v.desc.clone()), ("Position", format!("{}, {}", b[0], b[1])), ("Size", format!("{} × {} px", b[2] - b[0], b[3] - b[1])), ("State", v.flags.join(", "))] { if !t.is_empty() { ui.weak(k); ui.add(egui::Label::new(t).wrap()); ui.end_row(); } }
                });
                if v.id.contains(":id/") && !v.id.starts_with("android:") && ui.button("Open in layout file").clicked() { open = Some(v.id.clone()) }
            });
        });
        self.insp.show_sel = false;
        if let Some(p) = pick { self.insp.show_sel = true; self.insp.sel = p }
        if let Some(id) = open { self.open_view_source(&id) }
    }
    fn files_view(&mut self, ui: &mut egui::Ui) {
        let dir = self.insp.dir.clone();
        let join = |n: &str| if dir.is_empty() { n.to_string() } else { format!("{dir}/{n}") };
        let mut go = None;
        ui.horizontal(|ui| {
            if ui.link("App data").clicked() { go = Some(String::new()) }
            let mut at = String::new();
            for p in dir.split('/').filter(|p| !p.is_empty()) { ui.weak("/"); if !at.is_empty() { at.push('/') } at += p; if ui.link(p).clicked() { go = Some(at.clone()) } }
            ui.separator();
            if ui.add_enabled(!self.insp.busy && self.insp.files.is_some(), egui::Button::new("Add file…")).clicked() && let Some(f) = rfd::FileDialog::new().pick_file() {
                let to = join(&f.file_name().unwrap_or_default().to_string_lossy());
                match std::fs::read(&f) { Ok(b) => { let old = self.insp.files.iter().flatten().any(|e| join(&e.name) == to); self.dialog = Some(Dialog::Confirm { title: if old { "Replace this file on the device?" } else { "Add this file to the device?" }.into(), detail: format!("{to}\n{}", size(b.len() as u64)), go: if old { "Replace" } else { "Add" }.into(), act: Change::Write(to, b) }) } Err(e) => self.notify(e.to_string(), true) }
            }
        });
        let Some(files) = self.insp.files.clone() else { ui.weak("Shows the private files of the app. This needs a debug build."); return };
        if files.is_empty() { ui.weak("This folder is empty."); }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| for e in &files {
            ui.horizontal(|ui| {
                let p = join(&e.name);
                if ui.add(egui::Button::new(if e.dir { RichText::new(format!("{}/", e.name)).strong() } else { RichText::new(&e.name) }).frame(false)).clicked() { if e.dir { go = Some(p.clone()) } else if dir == "databases" { self.open_db(p.clone()) } else { self.view_app_file(p.clone(), e.size) } }
                if !e.dir { ui.weak(size(e.size)); }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Delete…").clicked() { self.dialog = Some(Dialog::Confirm { title: if e.dir { "Delete this folder and everything in it?" } else { "Delete this file?" }.into(), detail: format!("{p}\nIt is removed from the device and cannot be brought back."), go: "Delete".into(), act: Change::Delete(p.clone()) }) }
                    if !e.dir && ui.small_button("Save to computer…").clicked() && let Some(to) = rfd::FileDialog::new().set_file_name(&e.name).save_file() { self.save_app_file(p.clone(), to) }
                });
            });
        });
        if let Some(d) = go { self.look_at_files(d) }
    }
    fn data_view(&mut self, ui: &mut egui::Ui) {
        let Some(dbs) = self.insp.dbs.clone() else { ui.weak("Shows the SQLite databases of the app, Room's included. This needs a debug build."); return };
        if dbs.is_empty() { ui.weak("The app has no databases yet."); return }
        let (mut table, mut run, mut cell) = (None, false, None);
        ui.horizontal(|ui| {
            let cur = self.insp.db.as_ref().map(|d| d.path.clone()).unwrap_or("Choose a database".into());
            let mut pick = None;
            egui::ComboBox::from_id_salt("db").selected_text(cur.trim_start_matches("databases/")).show_ui(ui, |ui| for d in &dbs { if ui.selectable_label(*d == cur, d.trim_start_matches("databases/")).clicked() { pick = Some(d.clone()) } });
            if let Some(p) = pick { self.open_db(p) }
            if self.insp.db.is_none() { return }
            let r = ui.add(egui::TextEdit::singleline(&mut self.insp.sql).font(egui::TextStyle::Monospace).hint_text("SQL statement").desired_width(ui.available_width() - 60.0));
            run = ui.add_enabled(!self.insp.busy, egui::Button::new("Run")).clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
        });
        if run {
            let sql = self.insp.sql.trim().to_string();
            if inspect::reads(&sql) { self.read_db(sql, None, false) } else if !sql.is_empty() { self.confirm_sql(sql) }
        }
        let Some(db) = &self.insp.db else { return };
        let rows = &self.insp.rows;
        ui.horizontal_top(|ui| {
            let h = ui.available_height();
            ui.allocate_ui(vec2(170.0, h), |ui| egui::ScrollArea::vertical().id_salt("tables").auto_shrink([false, false]).show(ui, |ui| for t in &db.tables { if ui.selectable_label(*t == self.insp.table, t).clicked() { table = Some((t.clone(), 0)) } }));
            ui.vertical(|ui| {
                if !self.insp.table.is_empty() { ui.horizontal(|ui| {
                    let p = self.insp.page;
                    if ui.add_enabled(p > 0, egui::Button::new("Previous").small()).clicked() { table = Some((self.insp.table.clone(), p - 1)) }
                    ui.weak(if rows.rows.is_empty() { "No rows".into() } else { format!("Rows {} to {}", p * PAGE + 1, p * PAGE + rows.rows.len()) });
                    if ui.add_enabled(rows.rows.len() == PAGE, egui::Button::new("Next").small()).clicked() { table = Some((self.insp.table.clone(), p + 1)) }
                    if !rows.ids.is_empty() { ui.weak("Click a value to change it."); }
                }); }
                egui::ScrollArea::both().id_salt("rows").auto_shrink([false, false]).show(ui, |ui| egui::Grid::new("rows").striped(true).show(ui, |ui| {
                    for c in &rows.cols { ui.strong(c); }
                    ui.end_row();
                    for (i, r) in rows.rows.iter().enumerate() {
                        for (j, v) in r.iter().enumerate() {
                            let short: String = v.as_deref().unwrap_or("NULL").chars().take(80).map(|c| if c == '\n' { ' ' } else { c }).collect();
                            let t = if v.is_none() { RichText::new(short).weak() } else { RichText::new(short).monospace() };
                            if ui.add(egui::Button::new(t).frame(false)).clicked() && !self.insp.table.is_empty() && let (Some(id), Some(c)) = (rows.ids.get(i), rows.cols.get(j)) { cell = Some((c.clone(), *id, v.clone())) }
                        }
                        ui.end_row();
                    }
                }));
            });
        });
        if let Some((column, id, v)) = cell {
            let t = inspect::name(&self.insp.table);
            self.dialog = Some(Dialog::Cell { head: format!("UPDATE {t} SET {} = ", inspect::name(&column)), tail: format!(" WHERE rowid = {id}"), column, null: v.is_none(), value: v.unwrap_or_default() })
        }
        if let Some((t, p)) = table { self.read_db(t, Some(p), false) }
    }
    fn sql_confirm(&self, sql: String) -> Dialog {
        let closes = self.insp.db.as_ref().is_some_and(|d| !d.live);
        Dialog::Confirm { title: "Change the database on the device?".into(), detail: format!("{sql}{}", if closes { "\n\nThis device has no sqlite3, so the app is closed first." } else { "" }), go: "Change".into(), act: Change::Sql(sql) }
    }
    fn confirm_sql(&mut self, sql: String) { self.dialog = Some(self.sql_confirm(sql)) }
    fn profile_pane(&mut self, ui: &mut egui::Ui) {
        let (on, busy) = (self.profiling(), !self.prof.busy.is_empty());
        ui.horizontal(|ui| {
            for (v, t) in [(Prof::Live, "Live"), (Prof::Cpu, "CPU recording"), (Prof::Memory, "Memory")] { ui.selectable_value(&mut self.prof.view, v, t); }
            ui.separator();
            if on { if ui.button("Stop graphs").clicked() { self.stop_profile() } } else if ui.button("Start graphs").clicked() { self.prof.view = Prof::Live; self.start_profile() }
            ui.add_enabled_ui(!busy, |ui| {
                ui.menu_button("Record CPU", |ui| for s in [5, 10, 30] { if ui.button(format!("{s} seconds")).clicked() { self.record_cpu(s) } });
                if ui.button("Dump memory").on_hover_text("Pauses the app for a moment").clicked() { self.dump_heap() }
            });
            if busy { ui.spinner(); ui.label(&self.prof.busy); }
        });
        ui.separator();
        match self.prof.view { Prof::Live => self.live_graphs(ui, on), Prof::Cpu => self.cpu_view(ui), Prof::Memory => self.heap_view(ui) }
    }
    fn live_graphs(&mut self, ui: &mut egui::Ui, on: bool) {
        let l = &self.prof.live;
        if l.points.is_empty() { ui.weak(if on { "Waiting for the first reading." } else { "Start the graphs to see how much CPU, memory and network the app uses." }); return }
        ui.weak(if l.pid == 0 { format!("{} is not running.", self.prof.app) } else { format!("{} · process {} · last five minutes", self.prof.app, l.pid) });
        let p = l.points.back().copied().unwrap_or_default();
        let mb = |kb: u32| kb as f32 / 1024.0;
        let h = ((ui.available_height() - 78.0) / 3.0).max(36.0);
        let (a, b, c) = (crate::app::ACCENT, Color32::from_rgb(0x5b, 0x9b, 0xd5), Color32::from_rgb(0x7d, 0xa8, 0x5c));
        let get = |f: fn(&Point) -> f32| l.points.iter().map(f).collect::<Vec<f32>>();
        let most = |v: &[Vec<f32>], min: f32| v.iter().flatten().fold(min, |a, b| a.max(*b)) * 1.1;
        ui.label(format!("CPU  app {:.0}%  ·  rest of the device {:.0}%", p.cpu, p.other));
        graph(ui, h, 100.0, &[(get(|p| p.cpu + p.other), ui.visuals().weak_text_color()), (get(|p| p.cpu), a)]);
        ui.label(format!("Memory  {:.0} MB  ·  Java {:.1}  ·  native {:.1}  ·  graphics {:.1}", mb(p.total), mb(p.java), mb(p.native), mb(p.graphics)));
        let v = [get(|p| p.total as f32), get(|p| p.java as f32), get(|p| p.native as f32)];
        let top = most(&v, 1024.0);
        let [t, j, n] = v;
        graph(ui, h, top, &[(t, a), (j, b), (n, c)]);
        ui.label(format!("Network  in {}/s  ·  out {}/s", size(p.rx as u64), size(p.tx as u64)));
        let v = [get(|p| p.rx), get(|p| p.tx)];
        let top = most(&v, 1024.0);
        let [i, o] = v;
        graph(ui, h, top, &[(i, b), (o, c)]);
    }
    fn cpu_view(&mut self, ui: &mut egui::Ui) {
        let Some(c) = &self.prof.cpu else { ui.weak("Record the CPU to see which code the app spends its time in."); return };
        let mut open = None;
        let (mut thread, mut zoom) = (self.prof.thread.min(c.threads.len() - 1), self.prof.zoom.clone());
        let all = c.samples as f32;
        ui.columns(2, |col| {
            let ui = &mut col[0];
            ui.horizontal(|ui| {
                let name = |n: &Node| format!("{}  {:.0}%", n.name, n.total as f32 / all * 100.0);
                egui::ComboBox::from_id_salt("cpu thread").selected_text(name(&c.threads[thread])).width(230.0).show_ui(ui, |ui| for (i, t) in c.threads.iter().enumerate() { if ui.selectable_label(i == thread, name(t)).clicked() { thread = i; zoom.clear() } });
                if !zoom.is_empty() && ui.button("Show all").clicked() { zoom.clear() }
                ui.weak(format!("{} samples in {} s", c.samples, c.secs));
            });
            egui::ScrollArea::vertical().id_salt("flame").auto_shrink([false, false]).show(ui, |ui| flame(ui, &c.threads[thread], &mut zoom));
            let ui = &mut col[1];
            ui.horizontal(|ui| { ui.strong("Busiest code"); ui.add(egui::TextEdit::singleline(&mut self.prof.filter).hint_text("Filter").desired_width(160.0)); });
            let q = self.prof.filter.to_lowercase();
            let rows: Vec<&(String, u32, u32)> = c.hot.iter().filter(|h| h.0.to_lowercase().contains(&q)).collect();
            ui.weak(" itself  with calls");
            egui::ScrollArea::both().id_salt("hot").auto_shrink([false, false]).show_rows(ui, 18.0, rows.len(), |ui, r| for (n, own, total) in &rows[r] {
                if ui.add(egui::Button::new(RichText::new(format!("{:>6.1}% {:>9.1}%  {n}", *own as f32 / all * 100.0, *total as f32 / all * 100.0)).monospace()).frame(false).wrap_mode(egui::TextWrapMode::Extend)).on_hover_text("Click to open the source").clicked() { open = Some(n.clone()) }
            });
        });
        (self.prof.thread, self.prof.zoom) = (thread, zoom);
        if let Some(n) = open { self.open_method(&n) }
    }
    fn heap_view(&mut self, ui: &mut egui::Ui) {
        let Some(h) = &self.prof.heap else { ui.weak("Dump the memory to see what fills it, and which closed activities were never released."); return };
        let mut save = false;
        ui.horizontal(|ui| {
            ui.strong(format!("{} in {} objects", size(h.bytes), h.objects));
            ui.add(egui::TextEdit::singleline(&mut self.prof.filter).hint_text("Filter").desired_width(160.0));
            save = ui.button("Save dump…").on_hover_text("It can hold private data from the app").clicked();
        });
        ui.columns(2, |col| {
            let ui = &mut col[0];
            if h.leaks.is_empty() { ui.weak("No closed activity is still in memory."); }
            egui::ScrollArea::both().id_salt("leaks").auto_shrink([false, false]).show(ui, |ui| for (i, l) in h.leaks.iter().enumerate() {
                let name = l.name.rsplit('.').next().unwrap_or(&l.name);
                egui::CollapsingHeader::new(RichText::new(format!("{name} was closed but still holds {}", size(l.retained))).color(ui.visuals().error_fg_color)).id_salt(("leak", i)).default_open(i == 0).show(ui, |ui| { ui.weak("Kept in memory by, nearest first:"); for p in l.path.iter().rev() { ui.add(egui::Label::new(RichText::new(p).monospace()).wrap_mode(egui::TextWrapMode::Extend)); } });
            });
            let ui = &mut col[1];
            let q = self.prof.filter.to_lowercase();
            let mut rows: Vec<&crate::profile::Class> = h.classes.iter().filter(|c| c.name.to_lowercase().contains(&q)).collect();
            match self.prof.sort { 1 => rows.sort_by_key(|c| std::cmp::Reverse(c.count)), 2 => rows.sort_by_key(|c| std::cmp::Reverse(c.retained)), _ => {} }
            ui.horizontal(|ui| { ui.weak("Sort by"); for (i, t) in ["Size", "Count", "Largest kept by one"].iter().enumerate() { ui.selectable_value(&mut self.prof.sort, i as u8, *t); } });
            egui::ScrollArea::both().id_salt("classes").auto_shrink([false, false]).show_rows(ui, 18.0, rows.len(), |ui, r| for c in &rows[r] {
                ui.add(egui::Label::new(RichText::new(format!("{:>10} {:>8} × {:>10}  {}", size(c.shallow), c.count, size(c.retained), c.name)).monospace()).wrap_mode(egui::TextWrapMode::Extend));
            });
        });
        if save && let Some(f) = self.prof.dump.clone() && let Some(to) = rfd::FileDialog::new().set_file_name("memory.hprof").save_file() {
            match std::fs::copy(&f, &to) { Ok(_) => self.notify(format!("Saved {}", to.display()), false), Err(e) => self.notify(e.to_string(), true) }
        }
    }
    fn debug_pane(&mut self, ui: &mut egui::Ui) {
        let (on, paused, up) = (self.dbg.on.is_some(), self.dbg.paused, self.dbg.attached);
        ui.horizontal(|ui| {
            for (t, k, r) in [("Resume", "F9", Req::Resume), ("Step over", "F8", Req::Step(Step::Over)), ("Step into", "F7", Req::Step(Step::Into)), ("Step out", "Shift+F8", Req::Step(Step::Out))] { if ui.add_enabled(paused, egui::Button::new(t)).on_hover_text(k).clicked() { self.debug(r) } }
            if ui.add_enabled(up && !paused, egui::Button::new("Pause")).clicked() { self.debug(Req::Pause) }
            ui.separator();
            if on {
                if ui.button(if up { "Detach" } else { "Cancel" }).on_hover_text("Leaves the app running").clicked() { self.debug(Req::Detach) }
                if ui.button("Stop app").clicked() { self.stop_debugged_app() }
            } else if ui.button("Attach to running app").clicked() { self.attach_debug() }
            if ui.checkbox(&mut self.dbg.crashes, "Pause on crashes").on_hover_text("Stops where an exception that would end the app is thrown").changed() { let c = self.dbg.crashes; self.debug(Req::Crashes(c)) }
            if on && !up { ui.spinner(); }
            ui.label(RichText::new(&self.dbg.status).strong());
        });
        ui.separator();
        if !paused { self.break_table(ui); return }
        ui.columns(2, |c| {
            let ui = &mut c[0];
            let name = self.dbg.threads.iter().find(|t| t.0 == self.dbg.thread).map_or("thread".to_string(), |t| t.1.clone());
            let mut pick = None;
            egui::ComboBox::from_id_salt("thread").selected_text(name).width(240.0).show_ui(ui, |ui| for (id, n) in &self.dbg.threads { if ui.selectable_label(*id == self.dbg.thread, n).clicked() { pick = Some(*id) } });
            if let Some(t) = pick { self.debug(Req::Thread(t)) }
            let mut go = None;
            egui::ScrollArea::vertical().id_salt("frames").auto_shrink([false, false]).show(ui, |ui| {
                if self.dbg.frames.is_empty() { ui.weak("This thread has no code to show."); }
                for (i, f) in self.dbg.frames.iter().enumerate() {
                    let mine = self.project.as_ref().is_some_and(|p| p.index.files.iter().any(|x| x.file_name().is_some_and(|n| *n == *f.file)));
                    let mut t = RichText::new(format!("{}.{}  {}:{}", f.class, f.method, f.file, f.line));
                    if !mine { t = t.weak() }
                    if ui.selectable_label(i == self.dbg.frame, t).on_hover_text(&f.pkg).clicked() { go = Some(i) }
                }
            });
            if let Some(i) = go { self.show_frame(i); self.debug(Req::Frame(i)) }

            let ui = &mut c[1];
            let mut want = vec![];
            egui::ScrollArea::both().id_salt("vars").auto_shrink([false, false]).show(ui, |ui| {
                let mut drop = None;
                for (i, w) in self.dbg.watches.clone().iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui.small_button("×").on_hover_text("Remove this watch").clicked() { drop = Some(i) }
                        match self.dbg.seen.iter().find(|s| &s.0 == w).map(|s| s.1.clone()) {
                            Some(Ok(v)) => { ui.vertical(|ui| self.var_row(ui, &format!("watch {w}"), &v, 0, &mut want)); }
                            Some(Err(e)) => { ui.monospace(w); ui.weak(e); }
                            None => { ui.monospace(w); }
                        }
                    });
                }
                if let Some(i) = drop { self.dbg.watches.remove(i); let w = self.dbg.watches.clone(); self.debug(Req::Watches(w)) }
                let r = ui.add(egui::TextEdit::singleline(&mut self.dbg.watch_input).font(egui::TextStyle::Monospace).hint_text("Watch, such as user.tags[0]").desired_width(260.0));
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    let w = std::mem::take(&mut self.dbg.watch_input).trim().to_string();
                    if !w.is_empty() && !self.dbg.watches.contains(&w) { self.dbg.watches.push(w); let w = self.dbg.watches.clone(); self.debug(Req::Watches(w)) }
                    r.request_focus();
                }
                ui.separator();
                if self.dbg.vars.is_empty() { ui.weak("No variables here."); }
                for v in self.dbg.vars.clone() { self.var_row(ui, &v.name, &v, 0, &mut want) }
            });
            for o in want { self.debug(Req::Expand(o)) }
        });
    }
    /// One variable and, when open, its fields. Nodes stay open between steps because they are remembered by path.
    fn var_row(&mut self, ui: &mut egui::Ui, path: &str, v: &Var, depth: usize, want: &mut Vec<u64>) {
        let mut open = v.obj.is_some() && self.dbg.open.contains(path);
        ui.horizontal(|ui| {
            ui.add_space(depth as f32 * 16.0);
            if v.obj.is_some() {
                if ui.add(egui::Button::new(RichText::new(if open { "−" } else { "+" }).monospace()).small()).clicked() { open = !open; if open { self.dbg.open.insert(path.into()); } else { self.dbg.open.remove(path); } }
            } else { ui.add_space(20.0) }
            ui.add(egui::Label::new(RichText::new(&v.name).monospace().color(ACCENT)).wrap_mode(egui::TextWrapMode::Extend));
            if !v.value.is_empty() { ui.add(egui::Label::new(RichText::new(&v.value).monospace()).wrap_mode(egui::TextWrapMode::Extend)); }
            ui.weak(&v.kind);
        });
        if let (true, Some(o)) = (open, v.obj) {
            match self.dbg.kids.get(&o).cloned() {
                Some(k) => for c in k { self.var_row(ui, &format!("{path}/{}", c.name), &c, depth + 1, want) },
                // An empty entry marks the request as sent.
                None => { self.dbg.kids.insert(o, vec![]); want.push(o) }
            }
        }
    }
    fn break_table(&mut self, ui: &mut egui::Ui) {
        let root = self.project.as_ref().map(|p| p.root.clone()).unwrap_or_default();
        let mut v: Vec<(PathBuf, usize)> = self.dbg.breaks.iter().flat_map(|(p, l)| l.iter().map(move |l| (p.clone(), *l))).collect();
        v.sort();
        if v.is_empty() { ui.weak("No breakpoints. Click beside a line number in a Kotlin or Java file to add one."); return }
        let (mut go, mut drop) = (None, None);
        egui::ScrollArea::vertical().id_salt("breaks").auto_shrink([false, false]).show(ui, |ui| for (p, l) in &v { ui.horizontal(|ui| {
            if ui.small_button("×").on_hover_text("Remove this breakpoint").clicked() { drop = Some((p.clone(), *l)) }
            if ui.link(format!("{}:{l}", rel(p, &root))).clicked() { go = Some((p.clone(), *l)) }
        }); });
        if let Some((p, l)) = go { self.open_file(&p, Some((l, 1))) }
        if let Some((p, l)) = drop { if let Some(s) = self.dbg.breaks.get_mut(&p) { s.remove(&l); if s.is_empty() { self.dbg.breaks.remove(&p); } } self.breaks_changed() }
    }

    fn java_row(&mut self, ui: &mut egui::Ui, c: &crate::jdk::Choice) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Java").color(if self.java_trouble.is_some() { ui.visuals().error_fg_color } else { ui.visuals().warn_fg_color }));
            ui.label(c.warn.as_deref().unwrap_or_default());
            if let Some(j) = &c.better { if ui.button(format!("Use Java {} for this project", j.version)).on_hover_text(j.home.display().to_string()).clicked() { self.use_java(Some(j.home.clone())) } }
            else if let Some(v) = c.get { ui.hyperlink_to(format!("Download Java {v} from Adoptium"), crate::jdk::download_page(v)); }
        });
    }
    fn problems_pane(&mut self, ui: &mut egui::Ui) {
        let root = self.project.as_ref().map(|p| p.root.clone()).unwrap_or_default();
        let list = self.all_problems();
        if let Some(j) = self.java_note().cloned() { self.java_row(ui, &j) }
        if list.is_empty() { if self.java_note().is_none() { ui.weak("No problems from the last build."); } return }
        let mut go = None;
        egui::ScrollArea::both().id_salt("problems").auto_shrink([false, false]).show(ui, |ui| for p in &list {
            let c = if p.error { ui.visuals().error_fg_color } else { ui.visuals().warn_fg_color };
            let r = ui.horizontal(|ui| {
                ui.label(RichText::new(if p.error { "Error" } else { "Warning" }).color(c));
                let r = ui.link(format!("{}:{}", rel(&p.file, &root), p.line));
                ui.label(&p.msg);
                r
            }).inner;
            if r.clicked() { go = Some((p.file.clone(), p.line, p.col)) }
        });
        if let Some((f, l, c)) = go { self.open_file(&f, Some((l, c))) }
    }

    fn logcat_pane(&mut self, ui: &mut egui::Ui) {
        let on = self.jobs.values().any(|(w, _)| matches!(w, Work::Logcat(s) if *s == self.serial));
        let mut changed = false;
        ui.horizontal(|ui| {
            if on { if ui.button("Pause").clicked() { self.stop_where(|w| matches!(w, Work::Logcat(_))) } }
            else if ui.add_enabled(!self.serial.is_empty(), egui::Button::new("Start")).on_disabled_hover_text("Connect a device first.").clicked() { let s = self.serial.clone(); self.start_logcat(&s) }
            if ui.button("Clear").clicked() { self.log.all.clear(); changed = true }
            egui::ComboBox::from_id_salt("level").selected_text(logcat::LEVELS[self.log.min].1).width(80.0).show_ui(ui, |ui| for (i, l) in logcat::LEVELS.iter().enumerate() { changed |= ui.selectable_value(&mut self.log.min, i, l.1).changed(); });
            changed |= ui.add(egui::TextEdit::singleline(&mut self.log.text).hint_text("Filter by tag or message").desired_width(240.0)).changed();
            changed |= ui.checkbox(&mut self.log.mine, "Only my app").on_hover_text("Applies once the app has been run from here.").changed();
            ui.checkbox(&mut self.log.follow, "Follow");
            ui.weak(format!("{} of {}", self.log.view.len(), self.log.all.len()));
        });
        if changed || self.log.key.is_empty() { self.log.key.clear(); self.filter_log() }
        let h = ui.text_style_height(&egui::TextStyle::Monospace);
        let mut copy = None;
        egui::ScrollArea::both().id_salt("logcat").auto_shrink([false, false]).stick_to_bottom(self.log.follow).show_rows(ui, h, self.log.view.len(), |ui, r| for i in &self.log.view[r] {
            let e = &self.log.all[*i];
            let c = match e.level { 'E' | 'F' => ui.visuals().error_fg_color, 'W' => ui.visuals().warn_fg_color, 'V' | 'D' => ui.visuals().weak_text_color(), _ => ui.visuals().text_color() };
            let t = format!("{}  {} {:<24.24} {}", e.time, e.level, e.tag, e.msg);
            ui.add(egui::Label::new(RichText::new(&t).monospace().color(c)).wrap_mode(egui::TextWrapMode::Extend)).context_menu(|ui| if ui.button("Copy line").clicked() { copy = Some(t.clone()) });
        });
        if let Some(t) = copy { self.ctx.copy_text(t) }
    }

    #[cfg(windows)]
    fn terminal_pane(&mut self, ui: &mut egui::Ui) {
        let busy = self.jobs.values().any(|(w, _)| matches!(w, Work::Terminal));
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.term_input).font(egui::TextStyle::Monospace).hint_text(if busy { "Send input to the running command" } else { "Run a command in the project folder" }).desired_width(ui.available_width() - 130.0));
            if r.has_focus() && ui.input(|i| i.key_pressed(Key::ArrowUp)) && let Some(l) = self.term_past.last() { self.term_input = l.clone() }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && (busy || !self.term_input.trim().is_empty()) {
                let l = std::mem::take(&mut self.term_input);
                if busy { for (w, j) in self.jobs.values_mut() { if matches!(w, Work::Terminal) { j.send(&l); } } }
                else {
                    let root = self.project.as_ref().map(|p| p.root.clone()).unwrap_or(sdk::home());
                    let c = if cfg!(windows) { Cmd::new("cmd", &["/C", &l]) } else { Cmd::new(std::env::var("SHELL").unwrap_or("/bin/sh".into()), &["-lc", &l]) };
                    let c = self.tools.env(c.cwd(&root));
                    self.term.line(format!("$ {l}"));
                    self.term_past.push(l);
                    self.spawn(Work::Terminal, c);
                }
                r.request_focus();
            }
            if ui.add_enabled(busy, egui::Button::new("Stop")).clicked() { self.stop_where(|w| matches!(w, Work::Terminal)) }
            if ui.button("Clear").clicked() { self.term.clear() }
        });
        console(ui, &self.term, "term");
    }

    fn devices_pane(&mut self, ui: &mut egui::Ui) {
        if self.tools.adb().is_none() { ui.label("Install platform-tools from the SDK panel to connect devices."); }
        egui::ScrollArea::vertical().id_salt("devices").auto_shrink([false, false]).show(ui, |ui| {
            ui.strong("Connected");
            if self.devices.is_empty() { ui.weak("Nothing connected. On a phone, turn on USB debugging in Developer options, then plug it in."); }
            for d in self.devices.clone() {
                ui.horizontal(|ui| {
                    ui.label(if d.model.is_empty() { &d.serial } else { &d.model });
                    ui.weak(&d.serial);
                    match d.state.as_str() { "device" => {} "unauthorized" => { ui.colored_label(ui.visuals().warn_fg_color, "Accept the USB debugging prompt on the phone."); } s => { ui.weak(s); } }
                    if d.state != "device" { return }
                    let Some(adb) = self.tools.adb() else { return };
                    if ui.small_button("Screenshot").clicked() {
                        let out = sdk::home().join(if cfg!(target_os = "macos") { "Desktop" } else { "" }).join(format!("screenshot-{}.png", std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_secs()));
                        let (s, adb) = (d.serial.clone(), adb.clone());
                        self.task(move || {
                            let r = Cmd::new(&adb, &["-s", &s, "shell", "screencap", "-p", "/data/local/tmp/fs.png"]).output().and_then(|_| Cmd::new(&adb, &["-s", &s, "pull", "/data/local/tmp/fs.png", &out.display().to_string()]).output());
                            let _ = Cmd::new(&adb, &["-s", &s, "shell", "rm", "-f", "/data/local/tmp/fs.png"]).output();
                            match r { Ok(_) => Msg::Note(format!("Saved {}", out.display()), false), Err(e) => Msg::Note(e, true) }
                        });
                    }
                    if d.serial.starts_with("emulator-") && ui.small_button("Shut down").clicked() { let c = sdk::adb(&adb, &d.serial, &["emu", "kill"]); self.task(move || match c.output() { Ok(_) => Msg::Note("Emulator is shutting down.".into(), false), Err(e) => Msg::Note(e, true) }) }
                });
            }
            ui.add_space(8.0);
            ui.strong("Emulators");
            if self.tools.emulator().is_none() { ui.weak("Install the emulator package from the SDK panel to use virtual devices."); return }
            for a in self.avds.clone() { ui.horizontal(|ui| { ui.label(&a); if ui.small_button("Start").clicked() { let c = self.tools.env(Cmd::new(self.tools.emulator().unwrap(), &["-avd", &a])); self.sdk_out.line(format!("$ {}", c.line())); self.spawn(Work::Emulator, c); } }); }
            if self.avds.is_empty() { ui.weak("No virtual devices yet."); }
            let images = self.system_images();
            ui.horizontal(|ui| {
                ui.label("New");
                ui.add(egui::TextEdit::singleline(&mut self.avd_form.0).desired_width(120.0));
                egui::ComboBox::from_id_salt("image").width(300.0).selected_text(if self.avd_form.1.is_empty() { "Choose a system image" } else { &self.avd_form.1 }).show_ui(ui, |ui| for i in &images { ui.selectable_value(&mut self.avd_form.1, i.clone(), i); });
                let name = self.avd_form.0.replace(' ', "_");
                let ok = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !self.avd_form.1.is_empty() && !self.avds.contains(&name);
                if let Some(m) = self.tools.avdmanager() && ui.add_enabled(ok, egui::Button::new("Create")).clicked() { let c = Cmd::new(m, &["create", "avd", "-n", &name, "-k", &self.avd_form.1, "-d", "medium_phone"]); self.sdk_job(c, false) }
            });
            if images.is_empty() { ui.weak("Install a system image from the SDK panel first."); }
        });
    }
    fn system_images(&self) -> Vec<String> {
        let ls = |p: PathBuf| -> Vec<PathBuf> { std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect() };
        let Some(s) = &self.tools.sdk else { return vec![] };
        let mut v: Vec<String> = ls(s.join("system-images")).into_iter().flat_map(ls).flat_map(ls).filter_map(|p| Some(p.strip_prefix(s).ok()?.to_string_lossy().replace(['/', '\\'], ";"))).collect();
        v.sort();
        v
    }

    fn sdk_pane(&mut self, ui: &mut egui::Ui) {
        let show = |p: &Option<PathBuf>| p.as_ref().map_or("not found".into(), |p| p.display().to_string());
        ui.horizontal(|ui| {
            ui.strong("SDK"); ui.label(show(&self.tools.sdk));
            if ui.small_button("Change").clicked() && let Some(d) = rfd::FileDialog::new().pick_folder() { self.cfg.sdk = Some(d); self.cfg.save(); self.redetect() }
            ui.add_space(12.0);
            ui.strong("JDK"); ui.label(show(&self.tools.jdk));
            if ui.small_button("Change").clicked() && let Some(d) = rfd::FileDialog::new().pick_folder() { self.cfg.jdk = Some(d); self.cfg.save(); self.redetect() }
            if self.cfg.jdk.is_some() && ui.small_button("Automatic").on_hover_text("Choose the Java for each project by its versions").clicked() { self.cfg.jdk = None; self.cfg.save(); self.redetect() }
        });
        if let Some(root) = self.project.as_ref().map(|p| p.root.clone()) {
            let mine = self.cfg.java_for.get(&root).cloned();
            let mut to = mine.clone();
            ui.horizontal(|ui| {
                ui.strong("Java for this project");
                let now = self.java.jdk.as_ref().map_or("none".into(), |j| j.version.clone());
                egui::ComboBox::from_id_salt("java").width(220.0).selected_text(if mine.is_some() { now } else { format!("Automatic ({now})") }).show_ui(ui, |ui| {
                    ui.selectable_value(&mut to, None, "Automatic");
                    for j in &self.jdks { ui.selectable_value(&mut to, Some(j.home.clone()), &j.version).on_hover_text(j.home.display().to_string()); }
                });
                ui.weak(format!("Used because {}", self.java.why));
            });
            if let Some(c) = Some(self.java.clone()).filter(|c| c.warn.is_some()) { self.java_row(ui, &c) }
            if to != mine { self.use_java(to) }
        }
        let working = self.jobs.values().any(|(w, _)| matches!(w, Work::Sdk { .. }));
        if self.tools.sdkmanager().is_none() {
            ui.horizontal(|ui| {
                ui.label("Google's command-line tools are needed to install SDK packages.");
                let to = self.tools.sdk.clone().unwrap_or_else(sdk::default_sdk);
                if !cfg!(windows) && ui.add_enabled(!working, egui::Button::new("Download them")).clicked() { let _ = std::fs::create_dir_all(&to); let c = Cmd::new("/bin/sh", &["-c", &sdk::bootstrap_script(&to)]); self.sdk_job(c, true) }
            });
        } else {
            ui.horizontal(|ui| {
                if ui.add_enabled(!self.packages_busy, egui::Button::new("Load package list")).clicked() { self.list_packages() }
                if self.packages_busy { ui.spinner(); }
                ui.add(egui::TextEdit::singleline(&mut self.sdk_filter).hint_text("Filter, such as platforms or build-tools").desired_width(280.0));
            });
        }
        if working { ui.horizontal(|ui| {
            ui.spinner();
            let r = ui.add(egui::TextEdit::singleline(&mut self.sdk_input).hint_text("Answer a prompt, such as y").desired_width(220.0));
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) { let l = std::mem::take(&mut self.sdk_input); for (w, j) in self.jobs.values_mut() { if matches!(w, Work::Sdk { .. }) { j.send(&l); } } self.sdk_out.feed(&format!("{l}\n")); r.request_focus() }
            if ui.button("Stop").clicked() { self.stop_where(|w| matches!(w, Work::Sdk { .. })) }
        }); }
        let list: Vec<sdk::Package> = match &self.packages { Ok(v) => v.iter().filter(|p| { let q = self.sdk_filter.to_lowercase(); if q.is_empty() { p.installed || !p.path.contains(';') } else { p.path.to_lowercase().contains(&q) || p.desc.to_lowercase().contains(&q) } }).cloned().collect(), Err(e) => { ui.colored_label(ui.visuals().error_fg_color, e); vec![] } };
        if list.is_empty() || working { console(ui, &self.sdk_out, "sdkout"); return }
        egui::ScrollArea::vertical().id_salt("packages").auto_shrink([false, false]).show_rows(ui, 22.0, list.len(), |ui, r| for p in &list[r] {
            ui.horizontal(|ui| {
                ui.set_height(18.0);
                let m = self.tools.sdkmanager().unwrap_or_default();
                if p.installed { if ui.small_button("Remove").clicked() { self.sdk_job(Cmd::new(m, &["--uninstall", &p.path]), true) } }
                else if ui.small_button("Install").clicked() { self.sdk_job(Cmd::new(m, &["--install", &p.path]), true) }
                ui.monospace(&p.path);
                ui.weak(format!("{}  {}", p.version, p.desc));
            });
        });
    }

    fn search_pane(&mut self, ui: &mut egui::Ui) {
        let mut go = false;
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.search.query).hint_text("Find in files").desired_width(260.0));
            if self.search.focus { r.request_focus(); self.search.focus = false }
            go |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            go |= ui.checkbox(&mut self.search.case, "Case").changed();
            go |= ui.checkbox(&mut self.search.word, "Whole word").changed();
            go |= ui.checkbox(&mut self.search.regex, "Regex").changed();
            ui.add(egui::TextEdit::singleline(&mut self.search.with).hint_text("Replace with").desired_width(160.0));
            if ui.add_enabled(!self.search.hits.is_empty() && !self.search.busy, egui::Button::new("Replace all…")).clicked() { self.dialog = Some(Dialog::Replace) }
            if !self.search.error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, "That regex is not valid."); }
            else if self.search.busy { ui.spinner(); } else if !self.search.hits.is_empty() { let n = self.search.hits.len(); ui.weak(if n >= 5000 { "First 5,000 matches".into() } else { format!("{n} lines") }); }
            else if self.search.turn > 0 && !self.search.query.is_empty() { ui.weak("No matches"); }
        });
        if go { self.save_all(); self.run_search() }
        let root = self.project.as_ref().map(|p| p.root.clone()).unwrap_or_default();
        let h = ui.text_style_height(&egui::TextStyle::Monospace);
        let mut open = None;
        egui::ScrollArea::both().id_salt("hits").auto_shrink([false, false]).show_rows(ui, h, self.search.hits.len(), |ui, r| for x in &self.search.hits[r] {
            ui.horizontal(|ui| { if ui.link(format!("{}:{}", rel(&x.file, &root), x.line)).clicked() { open = Some((x.file.clone(), x.line)) } ui.add(egui::Label::new(RichText::new(&x.text).monospace()).wrap_mode(egui::TextWrapMode::Extend)); });
        });
        if let Some((f, l)) = open { self.open_file(&f, Some((l, 1))) }
    }

    fn apk_pane(&mut self, ui: &mut egui::Ui) {
        let Some(r) = &self.apk else { ui.spinner(); return };
        ui.horizontal(|ui| { ui.strong(r.path.file_name().unwrap_or_default().to_string_lossy()); ui.label(apk::size(r.total)); ui.weak(format!("{} dex file{}, {} method references", r.dex, if r.dex == 1 { "" } else { "s" }, r.methods)); });
        ui.columns(2, |c| {
            egui::ScrollArea::vertical().id_salt("groups").auto_shrink([false, false]).show(&mut c[0], |ui| {
                let max = r.groups.first().map_or(1, |g| g.1.max(1)) as f32;
                for (n, s) in &r.groups { ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(120.0, 12.0), egui::Sense::hover());
                    ui.painter().rect_filled(egui::Rect::from_min_size(rect.min, vec2(120.0 * *s as f32 / max, 12.0)), 2, ACCENT);
                    ui.label(n); ui.weak(apk::size(*s));
                }); }
            });
            egui::ScrollArea::both().id_salt("apkfiles").auto_shrink([false, false]).show_rows(&mut c[1], 18.0, r.files.len(), |ui, q| for (n, p, s) in &r.files[q] { ui.horizontal(|ui| { ui.label(apk::size(*p)); ui.weak(format!("{} unpacked", apk::size(*s))); ui.label(n); }); });
        });
    }

    pub fn show_palette(&mut self) {
        let Some(mut p) = self.palette.take() else { return };
        let Some(proj) = &self.project else { return };
        if !p.fresh {
            let mut v: Vec<(i32, (String, String, PathBuf, usize))> = match p.mode {
                Pal::Files => proj.index.files.iter().filter_map(|f| { let n = f.file_name()?.to_string_lossy().to_string(); let s = if p.query.contains('/') { fuzzy(&p.query, &rel(f, &proj.root))? } else { fuzzy(&p.query, &n)? }; Some((s, (n, rel(f.parent()?, &proj.root), f.clone(), 0))) }).collect(),
                Pal::Symbols => proj.index.symbols.iter().filter_map(|s| Some((fuzzy(&p.query, &s.name)?, (s.name.clone(), format!("{} {} {}:{}", s.kind, s.container, rel(&s.file, &proj.root), s.line), s.file.clone(), s.line)))).collect(),
                Pal::Line => vec![],
            };
            v.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.0.cmp(&b.1.0)));
            p.rows = v.into_iter().take(200).map(|x| x.1).collect();
            p.fresh = true;
            p.sel = 0;
        }
        let (mut close, mut go) = (false, None);
        let ctx = self.ctx.clone();
        ctx.input_mut(|i| {
            close |= i.consume_key(egui::Modifiers::NONE, Key::Escape);
            if i.consume_key(egui::Modifiers::NONE, Key::ArrowDown) { p.sel = (p.sel + 1).min(p.rows.len().saturating_sub(1)) }
            if i.consume_key(egui::Modifiers::NONE, Key::ArrowUp) { p.sel = p.sel.saturating_sub(1) }
            if i.consume_key(egui::Modifiers::NONE, Key::Enter) { go = Some(p.sel) }
        });
        let r = egui::Area::new(egui::Id::unique("palette")).anchor(Align2::CENTER_TOP, [0.0, 90.0]).order(egui::Order::Foreground).show(&ctx, |ui| egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_width(620.0);
            let hint = match p.mode { Pal::Files => "File name", Pal::Symbols => "Class, function or resource", Pal::Line => "Line number" };
            let r = ui.add(egui::TextEdit::singleline(&mut p.query).hint_text(hint).desired_width(f32::INFINITY));
            r.request_focus();
            if r.changed() { p.fresh = false }
            let first = p.sel.saturating_sub(13);
            for (i, (n, d, _, _)) in p.rows.iter().enumerate().skip(first).take(14) {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 21.0), egui::Sense::click());
                if i == p.sel || resp.hovered() { ui.painter().rect_filled(rect, 3, if i == p.sel { ui.visuals().selection.bg_fill } else { ui.visuals().widgets.hovered.weak_bg_fill }); }
                let pt = ui.painter().with_clip_rect(rect);
                let u = pt.text(rect.left_center() + vec2(6.0, 0.0), Align2::LEFT_CENTER, n, FontId::proportional(13.5), ui.visuals().strong_text_color());
                pt.text(egui::pos2(u.right() + 10.0, rect.center().y), Align2::LEFT_CENTER, d, FontId::proportional(11.5), ui.visuals().weak_text_color());
                if resp.clicked() { go = Some(i) }
            }
            if p.rows.is_empty() && p.mode != Pal::Line { ui.weak(if proj.indexing { "Indexing" } else { "No matches" }); }
        }));
        close |= ctx.input(|i| i.pointer.any_pressed()) && !r.response.contains_pointer();
        if let Some(i) = go {
            if p.mode == Pal::Line { if let (Ok(l), Some(b)) = (p.query.trim().parse::<usize>(), self.buffers.get_mut(self.active)) { b.goto = Some((l, 1)) } }
            else if let Some((_, _, f, l)) = p.rows.get(i).cloned() { self.open_file(&f, if l > 0 { Some((l, 1)) } else { None }) }
            return;
        }
        if !close { self.palette = Some(p) }
    }

    pub fn show_dialog(&mut self) {
        let Some(mut d) = self.dialog.take() else { return };
        let ctx = self.ctx.clone();
        let mut keep = true;
        let mut next: Option<Dialog> = None;
        let r = egui::Modal::new(egui::Id::unique("dialog")).show(&ctx, |ui| {
            ui.set_width(440.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            let enter = ui.input(|i| i.key_pressed(Key::Enter));
            match &mut d {
                Dialog::NewProject { name, pkg, parent, kind, error } => {
                    ui.heading("New project");
                    egui::Grid::new("np").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                        ui.label("App name");
                        let old = suggested(name);
                        if ui.add(egui::TextEdit::singleline(name).desired_width(280.0)).changed() && *pkg == old { *pkg = suggested(name) }
                        ui.end_row();
                        ui.label("Package"); ui.add(egui::TextEdit::singleline(pkg).desired_width(280.0)); ui.end_row();
                        ui.label("Kind"); egui::ComboBox::from_id_salt("kind").width(280.0).selected_text(kind.label()).show_ui(ui, |ui| for t in Template::ALL { ui.selectable_value(kind, t, t.label()); }); ui.end_row();
                        ui.label("Folder"); ui.horizontal(|ui| { ui.label(parent.join(name.replace(' ', "")).display().to_string()); if ui.small_button("Change").clicked() && let Some(f) = rfd::FileDialog::new().pick_folder() { *parent = f } }); ui.end_row();
                    });
                    if !error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, error.as_str()); }
                    ui.horizontal(|ui| {
                        if ui.button("Create project").clicked() {
                            let dir = parent.join(name.replace(' ', ""));
                            match templates::create(&dir, name.trim(), pkg, *kind, self.tools.sdk.as_deref()) { Ok(()) => { keep = false; self.open_project(dir) } Err(e) => *error = e }
                        }
                        if ui.button("Cancel").clicked() { keep = false }
                    });
                }
                Dialog::Confirm { title, detail, go, act } => {
                    ui.heading(title.as_str());
                    if let Some(a) = &self.insp.at { ui.weak(format!("{} on {}", a.app, a.serial)); }
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| ui.monospace(detail.as_str()));
                    ui.horizontal(|ui| {
                        // Enter does nothing here, so a change always takes a click.
                        if ui.button("Cancel").clicked() { keep = false }
                        if ui.button(go.as_str()).clicked() { self.change_app(act.clone()); keep = false }
                    });
                }
                Dialog::Cell { column, head, tail, value, null } => {
                    ui.heading(format!("Change {column}"));
                    ui.add_enabled(!*null, egui::TextEdit::multiline(value).font(egui::TextStyle::Monospace).desired_rows(4).desired_width(f32::INFINITY));
                    ui.checkbox(null, "No value (NULL)");
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() { keep = false }
                        if ui.button("Review change").clicked() { let v = if *null { "NULL".into() } else { inspect::text(value) }; next = Some(self.sql_confirm(format!("{head}{v}{tail}"))) }
                    });
                }
                Dialog::AppFile { path, text, was } => {
                    ui.set_width(720.0);
                    ui.heading(path.as_str());
                    egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| ui.add(egui::TextEdit::multiline(text).font(egui::TextStyle::Monospace).desired_rows(20).desired_width(f32::INFINITY)));
                    ui.horizontal(|ui| {
                        if ui.button("Close").clicked() { keep = false }
                        if ui.add_enabled(text != was, egui::Button::new("Write to device…")).clicked() { next = Some(Dialog::Confirm { title: "Replace this file on the device?".into(), detail: format!("{path}\n\nA running app may not notice, or may write over it. Close the app first if the file holds its settings."), go: "Replace".into(), act: Change::Write(path.clone(), text.clone().into_bytes()) }) }
                    });
                }
                Dialog::Servers => {
                    ui.heading("Code analysis");
                    ui.label("Shows errors while you type, and makes completion, usages, rename and fixes exact. It uses separate programs, which take much more memory than Laghu itself.");
                    let root = self.project.as_ref().map(|p| p.root.clone());
                    let working = self.jobs.values().any(|(w, _)| matches!(w, Work::Sdk { .. }));
                    let mut any = false;
                    for k in &lsp::KINDS { ui.group(|ui| {
                        ui.set_width(420.0);
                        let have = lsp::command(k.lang, &self.tools, root.as_deref().unwrap_or(Path::new("/"))).is_some();
                        any |= have;
                        ui.horizontal(|ui| {
                            ui.strong(k.name);
                            if self.lsp.get(k.lang).is_some_and(|s| s.ready) { ui.weak("Running"); } else if have { ui.weak("Installed"); }
                            else if !cfg!(windows) && ui.add_enabled(!working, egui::Button::new(format!("Download ({} MB)", k.mb))).clicked() { self.sdk_job(Cmd::new("/bin/sh", &["-c", &lsp::install_script(k.lang)]), false); keep = false }
                        });
                        ui.weak(k.note);
                    }); }
                    if working { ui.weak("A download is running. See the SDK panel."); }
                    if let Some(root) = root {
                        let mut on = self.cfg.analyze.contains(&root);
                        if ui.add_enabled(any || on, egui::Checkbox::new(&mut on, "Analyze this project")).changed() {
                            self.cfg.analyze.retain(|r| r != &root);
                            if on { self.cfg.analyze.push(root); self.start_analysis() } else { self.stop_analysis() }
                            self.cfg.save();
                        }
                        ui.weak("This runs the project's Gradle build files, so turn it on only for projects you trust.");
                    }
                    if ui.button("Close").clicked() { keep = false }
                }
                Dialog::RenameSymbol { name, path, at } => {
                    ui.heading("Rename everywhere");
                    ui.weak("You will see every change before it is made.");
                    let r = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                    if !r.has_focus() && !enter { r.request_focus() }
                    let ok = !name.trim().is_empty() && name.trim().chars().all(|c| c.is_alphanumeric() || c == '_') && !name.trim().starts_with(|c: char| c.is_ascii_digit());
                    ui.horizontal(|ui| {
                        if ui.add_enabled(ok, egui::Button::new("Preview")).clicked() || (enter && ok) { let n = name.trim().to_string(); self.send_rename(n, path, *at); keep = false }
                        if ui.button("Cancel").clicked() { keep = false }
                    });
                }
                Dialog::Fixes(v) => {
                    ui.heading("Fixes");
                    let mut pick = None;
                    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| for (i, a) in v.iter().enumerate() { if ui.add(egui::Button::new(a.at("title").str()).frame(false)).clicked() || (enter && i == 0) { pick.get_or_insert(i); } });
                    if let Some(i) = pick { self.run_fix(v[i].clone()); keep = false }
                    if ui.button("Cancel").clicked() { keep = false }
                }
                Dialog::Edits { title, files, error } => {
                    ui.heading(title.as_str());
                    let n = files.len();
                    ui.weak(format!("{n} file{}. Open files are changed in the editor, the others on disk.", if n == 1 { "" } else { "s" }));
                    egui::ScrollArea::both().max_height(380.0).show(ui, |ui| for (p, old, new) in files.iter() {
                        ui.strong(p.file_name().unwrap_or_default().to_string_lossy()).on_hover_text(p.display().to_string());
                        if old.lines().count() == new.lines().count() {
                            for (i, (a, b)) in old.lines().zip(new.lines()).enumerate().filter(|x| x.1.0 != x.1.1).take(200) {
                                ui.add(egui::Label::new(RichText::new(format!("{:>4} − {}", i + 1, a.trim())).monospace().color(ui.visuals().error_fg_color)).wrap_mode(egui::TextWrapMode::Extend));
                                ui.add(egui::Label::new(RichText::new(format!("     + {}", b.trim())).monospace().color(Color32::from_rgb(0x7d, 0xa8, 0x5c))).wrap_mode(egui::TextWrapMode::Extend));
                            }
                        } else { ui.weak(format!("{} lines become {}", old.lines().count(), new.lines().count())); }
                    });
                    if !error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, error.as_str()); }
                    ui.horizontal(|ui| {
                        if ui.button("Apply").clicked() { match self.carry_out(files) { Ok(()) => keep = false, Err(e) => *error = e } }
                        if ui.button("Cancel").clicked() { keep = false }
                    });
                }
                Dialog::Sign { variant, bundle, store, alias, pass, key_pass, error } => {
                    ui.heading("Build signed release");
                    let vars = self.current_module().map(|m| m.variants).unwrap_or_default();
                    egui::Grid::new("sign").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                        ui.label("Format"); ui.horizontal(|ui| { ui.radio_value(bundle, true, "App bundle, for Google Play"); ui.radio_value(bundle, false, "APK"); }); ui.end_row();
                        ui.label("Variant"); egui::ComboBox::from_id_salt("sv").selected_text(variant.as_str()).show_ui(ui, |ui| for v in vars { ui.selectable_value(variant, v.clone(), v); }); ui.end_row();
                        ui.label("Keystore"); ui.horizontal(|ui| {
                            ui.label(store.file_name().map_or("None chosen".into(), |n| n.to_string_lossy())).on_hover_text(store.display().to_string());
                            if ui.small_button("Choose").clicked() && let Some(f) = rfd::FileDialog::new().pick_file() { *store = f; alias.clear() }
                            if ui.small_button("Create new").clicked() { next = Some(Dialog::NewKey { store: sdk::home().join("upload-key.jks"), alias: "upload".into(), name: String::new(), org: String::new(), pass: String::new(), again: String::new(), error: String::new() }) }
                        }); ui.end_row();
                        ui.label("Password"); ui.add(egui::TextEdit::singleline(pass).password(true).desired_width(280.0)); ui.end_row();
                        ui.label("Key name"); ui.add(egui::TextEdit::singleline(alias).hint_text("Found automatically if there is one").desired_width(280.0)); ui.end_row();
                        ui.label("Key password"); ui.add(egui::TextEdit::singleline(key_pass).password(true).hint_text("Same as above").desired_width(280.0)); ui.end_row();
                    });
                    ui.weak("Passwords are used once and not saved.");
                    if !error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, error.as_str()); }
                    ui.horizontal(|ui| {
                        if ui.button("Build and sign").clicked() || enter {
                            match sign::aliases(&self.tools, store, pass) {
                                Err(e) => *error = e,
                                Ok(v) => {
                                    if alias.trim().is_empty() && v.len() == 1 { *alias = v[0].clone() }
                                    if !v.iter().any(|a| a.eq_ignore_ascii_case(alias.trim())) { *error = format!("Choose one of these key names: {}", v.join(", ")) }
                                    else if let Some(module) = self.current_module() {
                                        keep = false;
                                        self.cfg.keystore = Some(store.clone());
                                        self.cfg.key_alias = alias.trim().into();
                                        self.cfg.save();
                                        let key = std::sync::Arc::new(sign::Key { store: store.clone(), pass: std::mem::take(pass), alias: alias.trim().into(), key_pass: std::mem::take(key_pass) });
                                        let t = self.task_for(if *bundle { "bundle" } else { "assemble" }, variant);
                                        self.gradle(&[&t], After::Sign { module, variant: variant.clone(), bundle: *bundle, key });
                                    }
                                }
                            }
                        }
                        if ui.button("Cancel").clicked() { keep = false }
                    });
                }
                Dialog::NewKey { store, alias, name, org, pass, again, error } => {
                    ui.heading("Create a signing key");
                    ui.label("Keep this file and its password safe, and back them up. Without them you can't update an app you signed yourself.");
                    egui::Grid::new("key").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                        ui.label("Save as"); ui.horizontal(|ui| { ui.label(store.display().to_string()); if ui.small_button("Change").clicked() && let Some(f) = rfd::FileDialog::new().set_file_name("upload-key.jks").save_file() { *store = f } }); ui.end_row();
                        ui.label("Key name"); ui.add(egui::TextEdit::singleline(alias).desired_width(280.0)); ui.end_row();
                        ui.label("Your name"); ui.add(egui::TextEdit::singleline(name).desired_width(280.0)); ui.end_row();
                        ui.label("Organization"); ui.add(egui::TextEdit::singleline(org).hint_text("Optional").desired_width(280.0)); ui.end_row();
                        ui.label("Password"); ui.add(egui::TextEdit::singleline(pass).password(true).desired_width(280.0)); ui.end_row();
                        ui.label("Password again"); ui.add(egui::TextEdit::singleline(again).password(true).desired_width(280.0)); ui.end_row();
                    });
                    ui.weak("Your name and organization become part of every app signed with this key.");
                    if !error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, error.as_str()); }
                    ui.horizontal(|ui| {
                        if ui.button("Create key").clicked() {
                            if pass != again { *error = "The passwords don't match.".into() } else {
                                let k = sign::Key { store: store.clone(), pass: pass.clone(), alias: alias.trim().into(), key_pass: String::new() };
                                match sign::create(&self.tools, &k, name, org) {
                                    Ok(()) => { self.sign_dialog(); next = self.dialog.take().map(|d| match d { Dialog::Sign { variant, bundle, .. } => Dialog::Sign { variant, bundle, store: k.store, alias: k.alias, pass: k.pass, key_pass: String::new(), error: String::new() }, d => d }); keep = next.is_some() }
                                    Err(e) => *error = e,
                                }
                            }
                        }
                        if ui.button("Cancel").clicked() { keep = false }
                    });
                }
                Dialog::Libraries { file, conf, add, error } => {
                    use crate::deps;
                    let root = self.project.as_ref().map(|p| p.root.clone()).unwrap_or_default();
                    let toml = deps::catalog_file(&root);
                    let text = self.text_of(file).unwrap_or_default();
                    let cat = self.text_of(&toml).ok();
                    let list = deps::read(file, &text, &root, cat.as_deref().unwrap_or(""));
                    ui.heading("Libraries");
                    ui.weak(file.strip_prefix(&root).unwrap_or(file).display().to_string());
                    egui::ScrollArea::vertical().max_height(320.0).min_scrolled_height(200.0).show(ui, |ui| egui::Grid::new("libraries").num_columns(4).striped(true).show(ui, |ui| for d in &list {
                        ui.label(&d.id);
                        ui.weak(&d.conf);
                        ui.label(d.version.as_ref().map_or("set elsewhere", |v| &v.0));
                        match (self.res.latest.get(&d.id).cloned(), &d.version) {
                            (Some(None), _) => { ui.spinner(); }
                            (Some(Some(Err(e))), _) => { ui.weak("unknown").on_hover_text(e); }
                            (Some(Some(Ok(new))), Some((now, f, at))) if deps::compare(&new, now).is_gt() => {
                                if ui.button(format!("Update to {new}")).clicked() {
                                    // The text can have changed since the list was read, so the old version has to be there still.
                                    match self.text_of(f) {
                                        Ok(mut t) if t.get(at.clone()) == Some(now) => { t.replace_range(at.clone(), &new); if let Err(e) = self.put_text(f, t) { *error = e } }
                                        _ => *error = "The file changed in the meantime. Try again.".into(),
                                    }
                                }
                            }
                            (Some(Some(Ok(_))), Some(_)) => { ui.weak("newest"); }
                            _ => { ui.label(""); }
                        }
                        ui.end_row();
                    }));
                    if list.is_empty() { ui.weak("No libraries were found in this file."); }
                    ui.separator();
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("conf").selected_text(conf.as_str()).width(170.0).show_ui(ui, |ui| for c in deps::CONFS { ui.selectable_value(conf, c.to_string(), c); });
                        ui.add(egui::TextEdit::singleline(add).hint_text("group:name:version").desired_width(300.0));
                        let id: Vec<&str> = add.trim().split(':').collect();
                        if id.len() == 2 && !id[1].is_empty() {
                            let id = add.trim().to_string();
                            match self.res.latest.get(&id).cloned() {
                                Some(None) => { ui.spinner(); }
                                Some(Some(Ok(v))) => *add = format!("{id}:{v}"),
                                Some(Some(Err(e))) => { ui.colored_label(ui.visuals().error_fg_color, "not found").on_hover_text(e); }
                                None => if ui.button("Newest version").clicked() { self.look_up(vec![(id, None)]) }
                            }
                        }
                        if ui.button("Add").clicked() {
                            let kts = file.extension().is_some_and(|e| e == "kts");
                            let done = deps::add(&text, cat.as_deref(), conf, add, kts).and_then(|(g, t)| { if let Some(t) = t { self.put_text(&toml, t)? } self.put_text(file, g) });
                            match done { Ok(()) => { add.clear(); error.clear() } Err(e) => *error = e }
                        }
                    });
                    if !error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, error.as_str()); }
                    ui.horizontal(|ui| {
                        if ui.button("Check for updates").on_hover_text("Asks Google's and Maven Central's public lists about these libraries").clicked() { let v = list.iter().filter_map(|d| Some((d.id.clone(), Some(d.version.as_ref()?.0.clone())))).collect(); self.look_up(v) }
                        if ui.button("Open file").clicked() { self.open_file(file, None); keep = false }
                        if ui.button("Close").clicked() { keep = false }
                    });
                }
                Dialog::Permissions { file, filter, error } => {
                    use crate::deps;
                    let text = self.text_of(file).unwrap_or_default();
                    let have = deps::permissions(&text);
                    ui.heading("Permissions of the app");
                    ui.add(egui::TextEdit::singleline(filter).hint_text("Filter, or the full name of another permission").desired_width(f32::INFINITY));
                    let q = filter.trim().to_lowercase();
                    let mut set = None;
                    egui::ScrollArea::vertical().max_height(340.0).show(ui, |ui| {
                        let known = |p: &str| deps::PERMISSIONS.iter().any(|k| p == format!("android.permission.{}", k.0));
                        for p in have.iter().filter(|p| !known(p) && p.to_lowercase().contains(&q)) { let mut on = true; if ui.checkbox(&mut on, p).changed() { set = Some((p.clone(), false)) } }
                        for (n, what, asks) in deps::PERMISSIONS {
                            if !n.to_lowercase().contains(&q) && !what.to_lowercase().contains(&q) { continue }
                            let full = format!("android.permission.{n}");
                            let mut on = have.contains(&full);
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut on, *n).changed() { set = Some((full, on)) }
                                ui.weak(*what);
                                if *asks { ui.label(RichText::new("ask in code").small().color(ACCENT)).on_hover_text("Being in the manifest is not enough. The app also has to ask the person while it runs."); }
                            });
                        }
                        let own = filter.trim();
                        if own.contains('.') && own.chars().all(|c| c.is_ascii_alphanumeric() || "._".contains(c)) && !have.iter().any(|h| h == own) && ui.button(format!("Add {own}")).clicked() { set = Some((own.into(), true)) }
                    });
                    if let Some((n, on)) = set { match deps::set_permission(&text, &n, on).and_then(|t| self.put_text(file, t)) { Ok(()) => { error.clear(); self.refresh_git() } Err(e) => *error = e } }
                    if !error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, error.as_str()); }
                    ui.horizontal(|ui| {
                        if ui.button("Open manifest").clicked() { self.open_file(file, None); keep = false }
                        if ui.button("Close").clicked() { keep = false }
                    });
                }
                Dialog::NewActivity { dir, name, ui: kind, java, error } => {
                    use crate::deps::Ui;
                    ui.heading("New activity");
                    ui.weak(dir.display().to_string());
                    let r = ui.add(egui::TextEdit::singleline(name).hint_text("Name, such as DetailActivity").desired_width(f32::INFINITY));
                    if name.is_empty() { r.request_focus() }
                    ui.horizontal(|ui| { for (k, t) in [(Ui::Compose, "Compose"), (Ui::Xml, "XML layout"), (Ui::Plain, "XML layout, no libraries")] { ui.selectable_value(kind, k, t); } });
                    if *kind == Ui::Compose { *java = false } else { ui.checkbox(java, "Java instead of Kotlin"); }
                    ui.weak("Adds the class, its layout and its entry in the manifest.");
                    if !error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, error.as_str()); }
                    ui.horizontal(|ui| {
                        if ui.button("Create").clicked() || enter { match self.new_activity(dir, name.trim(), *kind, *java) { Ok(()) => keep = false, Err(e) => *error = e } }
                        if ui.button("Cancel").clicked() { keep = false }
                    });
                }
                Dialog::DeleteString(key) => {
                    ui.heading(format!("Delete the string {key}?"));
                    ui.label("It is removed in all languages. Code and layouts that use it no longer build.");
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() { keep = false }
                        if ui.button("Delete").clicked() {
                            let langs: Vec<usize> = self.res.table.rows.iter().find(|r| r.key == *key).map_or(vec![], |r| (0..r.cells.len()).filter(|i| r.cells[*i].is_some()).collect());
                            for l in langs { if !self.set_string(key, l, None) { break } }
                            keep = false
                        }
                    });
                }
                Dialog::Vector { v, left, name, size, picture, error } => {
                    ui.heading("Import a vector drawable");
                    ui.horizontal(|ui| {
                        let z = picture.resolution_vec2();
                        ui.add(egui::Image::new(&*picture).fit_to_exact_size(z * (96.0 / z.max_elem())));
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| { ui.label("Name"); ui.text_edit_singleline(name); });
                            ui.horizontal(|ui| {
                                ui.label("Width");
                                let shape = v.view[1] / v.view[0];
                                if ui.add(egui::DragValue::new(&mut size[0]).range(1.0..=2000.0).suffix(" dp")).changed() { size[1] = size[0] * shape }
                                ui.weak(format!("Height {:.0} dp", size[1]));
                            });
                        });
                    });
                    if !left.is_empty() { ui.colored_label(ui.visuals().warn_fg_color, format!("Not taken over: {}.", left.join("; "))); }
                    if !error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, error.as_str()); }
                    ui.horizontal(|ui| {
                        if ui.button("Import").clicked() || enter {
                            let dir = self.res_dir().unwrap_or_default();
                            let used = std::fs::read_dir(&dir).into_iter().flatten().flatten().filter(|d| d.file_name().to_string_lossy().starts_with("drawable")).flat_map(|d| std::fs::read_dir(d.path()).into_iter().flatten().flatten()).any(|f| f.file_name().to_string_lossy().split('.').next() == Some(name.trim()));
                            let to = dir.join("drawable").join(format!("{}.xml", name.trim()));
                            let done = if let Some(e) = crate::res::name_error(name.trim(), true) { Err(e.to_string()) } else if used { Err("A drawable with this name exists already.".into()) }
                                else { std::fs::create_dir_all(to.parent().unwrap()).and_then(|_| std::fs::write(&to, crate::vector::drawable(v, *size))).map_err(|e| e.to_string()) };
                            match done { Ok(()) => { keep = false; self.reindex(); self.refresh_git(); self.open_file(&to, None); self.notify(format!("Added @drawable/{}.", name.trim()), false) } Err(e) => *error = e }
                        }
                        if ui.button("Cancel").clicked() { keep = false }
                    });
                }
                Dialog::NewBranch { name, from, error } => {
                    ui.heading("New branch");
                    ui.weak(from.as_ref().map_or("Starts where you are now, and takes your uncommitted changes along.".to_string(), |c| format!("Starts at {}  {}", c.short, c.subject)));
                    let r = ui.add(egui::TextEdit::singleline(name).hint_text("Name, such as fix-login").desired_width(f32::INFINITY));
                    if name.is_empty() { r.request_focus() }
                    if !error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, error.as_str()); }
                    ui.horizontal(|ui| {
                        if ui.button("Create").clicked() || enter {
                            let n = name.trim().to_string();
                            if n.starts_with('-') || Cmd::new("git", &["check-ref-format", "--branch", &n]).output().is_err() { *error = "Git does not allow this name.".into() }
                            else {
                                let mut a = vec!["switch".to_string(), "-c".into(), n.clone()];
                                a.extend(from.as_ref().map(|c| c.hash.clone()));
                                self.git_do(vec![a], format!("Switched to the new branch {n}."));
                                keep = false
                            }
                        }
                        if ui.button("Cancel").clicked() { keep = false }
                    });
                }
                Dialog::GitAsk { title, detail, go, steps, done } => {
                    ui.heading(title.as_str());
                    ui.label(detail.as_str());
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() { keep = false }
                        if ui.button(go.as_str()).clicked() { self.git_do(steps.clone(), done.clone()); keep = false }
                    });
                }
                Dialog::NewFile { dir, name, folder, error } => {
                    ui.heading(if *folder { "New folder" } else { "New file" });
                    ui.weak(dir.display().to_string());
                    let r = ui.add(egui::TextEdit::singleline(name).hint_text(if *folder { "Folder name" } else { "Name with extension, such as Details.kt" }).desired_width(f32::INFINITY));
                    if name.is_empty() { r.request_focus() }
                    if !error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, error.as_str()); }
                    ui.horizontal(|ui| {
                        if ui.button("Create").clicked() || enter {
                            let p = dir.join(name.trim());
                            let res = if name.trim().is_empty() { Err("Enter a name.".to_string()) } else if p.exists() { Err("That name is already used here.".into()) }
                                else if *folder { std::fs::create_dir_all(&p).map_err(|e| e.to_string()) }
                                else { std::fs::create_dir_all(p.parent().unwrap()).and_then(|_| std::fs::write(&p, starter(&p))).map_err(|e| e.to_string()) };
                            match res { Ok(()) => { keep = false; self.open_dirs.insert(dir.clone()); self.reindex(); self.refresh_git(); if !*folder { self.open_file(&p, None) } } Err(e) => *error = e }
                        }
                        if ui.button("Cancel").clicked() { keep = false }
                    });
                }
                Dialog::Rename { path, name, error } => {
                    ui.heading("Rename");
                    ui.weak("Renames the file only. Code that refers to it is not changed.");
                    ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                    if !error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, error.as_str()); }
                    ui.horizontal(|ui| {
                        if ui.button("Rename").clicked() || enter {
                            let to = path.with_file_name(name.trim());
                            if name.trim().is_empty() || name.contains(['/', '\\']) { *error = "That name can't be used.".into() }
                            else if to.exists() { *error = "That name is already used here.".into() }
                            else if self.buffers.iter().any(|b| b.dirty() && b.path.starts_with(&*path)) { *error = "Save the open file first.".into() }
                            else { match std::fs::rename(&*path, &to) { Ok(()) => { keep = false; self.buffers.retain(|b| !b.path.starts_with(&*path)); self.reindex(); self.refresh_git(); if to.is_file() { self.open_file(&to, None) } } Err(e) => *error = e.to_string() } }
                        }
                        if ui.button("Cancel").clicked() { keep = false }
                    });
                }
                Dialog::Delete(p) => {
                    ui.heading(format!("Delete {}?", p.file_name().unwrap_or_default().to_string_lossy()));
                    ui.label(if p.is_dir() { "The folder and everything in it will be deleted. This can't be undone." } else { "This can't be undone." });
                    ui.horizontal(|ui| {
                        if ui.button(RichText::new("Delete").color(ui.visuals().error_fg_color)).clicked() {
                            keep = false;
                            let r = if p.is_dir() { std::fs::remove_dir_all(&*p) } else { std::fs::remove_file(&*p) };
                            match r { Ok(()) => { self.buffers.retain(|b| !b.path.starts_with(&*p)); self.reindex(); self.refresh_git() } Err(e) => self.notify(e.to_string(), true) }
                        }
                        if ui.button("Cancel").clicked() { keep = false }
                    });
                }
                Dialog::Replace => {
                    let n = self.search.hits.iter().map(|h| &h.file).collect::<std::collections::HashSet<_>>().len();
                    ui.heading(format!("Replace in {n} file{}?", if n == 1 { "" } else { "s" }));
                    ui.label(format!("Every match of \"{}\" becomes \"{}\". This edits the files on disk.", self.search.query, self.search.with));
                    ui.horizontal(|ui| {
                        if ui.button("Replace").clicked() { keep = false; self.replace_in_files() }
                        if ui.button("Cancel").clicked() { keep = false }
                    });
                }
                Dialog::CloseBuffer(_) | Dialog::Quit | Dialog::OpenProject(_) => {
                    let names: Vec<String> = if let Dialog::CloseBuffer(i) = &d { self.buffers.get(*i).map(|b| b.name()).into_iter().collect() } else { self.buffers.iter().filter(|b| b.dirty()).map(|b| b.name()).collect() };
                    ui.heading("Save changes?");
                    ui.label(names.join(", "));
                    ui.horizontal(|ui| {
                        let save = ui.button("Save").clicked();
                        let drop = ui.button("Discard").clicked();
                        if ui.button("Cancel").clicked() { keep = false }
                        if save || drop {
                            keep = false;
                            if save && !self.save_all() { return }
                            match &d {
                                Dialog::CloseBuffer(i) => self.close_buffer(*i, true),
                                Dialog::OpenProject(p) => { let p = p.clone(); self.buffers.clear(); self.open_project(p) }
                                _ => self.quit(),
                            }
                        }
                    });
                }
            }
        });
        if next.is_some() { self.dialog = next } else if keep && !r.should_close() && self.dialog.is_none() { self.dialog = Some(d) }
    }

    fn replace_in_files(&mut self) {
        if !self.save_all() { return }
        let s = &self.search;
        let Ok(re) = project::search_regex(&s.query, s.case, s.word, s.regex) else { return };
        let mut files: Vec<PathBuf> = s.hits.iter().map(|h| h.file.clone()).collect();
        files.dedup();
        let (mut n, mut err) = (0, None);
        for f in &files {
            let Ok(t) = std::fs::read_to_string(f) else { continue };
            let new = if s.regex { re.replace_all(&t, s.with.as_str()) } else { re.replace_all(&t, regex::NoExpand(&s.with)) };
            if new != t { match std::fs::write(f, new.as_bytes()) { Ok(()) => n += 1, Err(e) => err = Some(format!("{}: {e}", f.display())) } }
        }
        for b in &mut self.buffers { b.check_disk() }
        self.notify(err.clone().unwrap_or(format!("Changed {n} file{}.", if n == 1 { "" } else { "s" })), err.is_some());
        self.reindex();
        self.refresh_git();
        self.run_search();
    }
}

fn suggested(name: &str) -> String { format!("com.example.{}", name.to_lowercase().chars().filter(char::is_ascii_alphanumeric).collect::<String>()) }

/// First lines for a new file, with the package taken from its folder.
fn starter(p: &Path) -> String {
    let stem = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
    let parts: Vec<String> = p.parent().map(|d| d.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect()).unwrap_or_default();
    let pkg = parts.iter().rposition(|c| c == "java" || c == "kotlin").map(|i| parts[i + 1..].join(".")).unwrap_or_default();
    let head = |semi: &str| if pkg.is_empty() { String::new() } else { format!("package {pkg}{semi}\n\n") };
    let dir = parts.last().cloned().unwrap_or_default();
    match p.extension().and_then(|e| e.to_str()) {
        Some("kt") => format!("{}class {stem} {{\n}}\n", head("")),
        Some("java") => format!("{}public class {stem} {{\n}}\n", head(";")),
        Some("xml") if dir.starts_with("layout") => "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<LinearLayout xmlns:android=\"http://schemas.android.com/apk/res/android\"\n    android:layout_width=\"match_parent\"\n    android:layout_height=\"match_parent\"\n    android:orientation=\"vertical\">\n\n</LinearLayout>\n".into(),
        Some("xml") if dir.starts_with("values") => "<resources>\n</resources>\n".into(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn new_files_know_their_package() {
        assert!(starter(Path::new("/p/app/src/main/java/com/a/b/Foo.kt")).starts_with("package com.a.b\n\nclass Foo"));
        assert!(starter(Path::new("/p/res/layout/a.xml")).contains("LinearLayout"));
        assert_eq!(starter(Path::new("/p/notes.txt")), "");
    }
}

/// Lines over time, newest on the right.
fn graph(ui: &mut egui::Ui, h: f32, top: f32, lines: &[(Vec<f32>, Color32)]) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), egui::Sense::hover());
    let p = ui.painter().with_clip_rect(r);
    p.rect_filled(r, 2, ui.visuals().extreme_bg_color);
    for (v, c) in lines {
        let pts: Vec<egui::Pos2> = v.iter().rev().enumerate().map(|(i, y)| egui::pos2(r.right() - i as f32 * r.width() / 299.0, r.bottom() - 1.0 - (y / top).clamp(0.0, 1.0) * (r.height() - 2.0))).collect();
        p.line(pts, Stroke::new(1.5, *c));
    }
}

/// Calls as nested bars, as wide as their share of the time. Clicking one fills the width with it.
fn flame(ui: &mut egui::Ui, root: &Node, zoom: &mut Vec<usize>) {
    const H: f32 = 18.0;
    let mut top = vec![root];
    for i in zoom.iter() { match top.last().and_then(|n| n.kids.get(*i)) { Some(k) => top.push(k), None => break } }
    fn depth(n: &Node) -> usize { 1 + n.kids.iter().map(depth).max().unwrap_or(0) }
    let rows = top.len() - 1 + depth(top[top.len() - 1]);
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), rows as f32 * H), egui::Sense::click());
    let at = resp.hover_pos();
    let mut hit: Option<(Vec<usize>, &Node)> = None;
    let mut todo: Vec<(&Node, f32, f32, usize, Vec<usize>)> = top.iter().enumerate().map(|(d, n)| (*n, r.left(), r.width(), d, zoom[..d].to_vec())).collect();
    let last = top.len() - 1;
    let p = ui.painter().with_clip_rect(ui.clip_rect());
    while let Some((n, x, w, d, path)) = todo.pop() {
        let b = egui::Rect::from_min_size(egui::pos2(x, r.top() + d as f32 * H), vec2(w - 0.5, H - 1.0));
        if at.is_some_and(|m| b.contains(m)) { hit = Some((path.clone(), n)) }
        if b.bottom() > ui.clip_rect().top() && b.top() < ui.clip_rect().bottom() {
            // The device's own code is grey, so the app's stands out.
            let sys = ["android.", "androidx.", "java.", "javax.", "kotlin", "com.android.", "dalvik.", "libcore.", "sun.", "art::", "["].iter().any(|s| n.name.starts_with(s)) || !n.name.contains('.');
            p.rect_filled(b, 2, if sys { ui.visuals().widgets.inactive.bg_fill } else { crate::app::ACCENT.gamma_multiply(0.55) });
            if w > 30.0 { p.with_clip_rect(b.intersect(ui.clip_rect())).text(b.left_center() + vec2(4.0, 0.0), egui::Align2::LEFT_CENTER, &n.name, egui::FontId::proportional(11.5), ui.visuals().text_color()); }
        }
        if d < last { continue }
        let mut kx = x;
        for (i, k) in n.kids.iter().enumerate() { let kw = w * k.total as f32 / n.total as f32; if kw >= 1.0 { let mut q = path.clone(); q.push(i); todo.push((k, kx, kw, d + 1, q)) } kx += kw }
    }
    if let Some((path, n)) = hit {
        if resp.clicked() { *zoom = path }
        resp.on_hover_text(format!("{}\n{:.1}% of this thread, {:.1}% in itself", n.name, n.total as f32 / root.total as f32 * 100.0, n.own as f32 / root.total as f32 * 100.0));
    }
}

fn view_tree(ui: &mut egui::Ui, v: &inspect::View, at: &mut Vec<usize>, sel: &[usize], show: bool, pick: &mut Option<Vec<usize>>) {
    let id = v.id.rsplit('/').next().unwrap_or("");
    let mut t = v.class.rsplit('.').next().unwrap_or("").to_string();
    if !id.is_empty() { t += &format!("  #{id}") }
    let words = if v.text.is_empty() { &v.desc } else { &v.text };
    if !words.is_empty() { t += &format!("  \"{}\"", words.chars().take(40).collect::<String>().replace('\n', " ")) }
    let on = at == sel;
    ui.horizontal(|ui| {
        ui.add_space(at.len() as f32 * 12.0);
        let r = ui.selectable_label(on, t);
        if on && show { r.scroll_to_me(Some(egui::Align::Center)) }
        if r.clicked() { *pick = Some(at.clone()) }
    });
    for (i, k) in v.kids.iter().enumerate() { at.push(i); view_tree(ui, k, at, sel, show, pick); at.pop(); }
}
