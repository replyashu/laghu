//! Approximate preview of XML layouts: common views, LinearLayout, FrameLayout and ConstraintLayout.
use crate::design::{self, Edit, Spot, What};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2, pos2, vec2};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct View { pub tag: String, pub attrs: HashMap<String, String>, pub kids: Vec<View>, pub at: usize, pub end: usize }

pub fn parse(src: &str) -> Result<View, String> {
    let d = roxmltree::Document::parse(src).map_err(|e| e.to_string())?;
    fn conv(n: roxmltree::Node) -> View {
        View {
            tag: n.tag_name().name().rsplit('.').next().unwrap_or("").into(),
            attrs: n.attributes().map(|a| (a.name().to_string(), a.value().to_string())).collect(),
            kids: n.children().filter(|c| c.is_element()).map(|c| conv(c)).collect(),
            at: n.range().start,
            end: n.range().end,
        }
    }
    let mut v = conv(d.root_element());
    if v.tag == "layout" { v = v.kids.into_iter().find(|k| k.tag != "data").ok_or("The layout is empty.")? }
    Ok(v)
}

/// What can hold each side of a view (left, top, right, bottom), and which side of the target it goes to.
pub const EDGES: [&[(&str, u8)]; 4] = [
    &[("layout_constraintStart_toStartOf", 0), ("layout_constraintStart_toEndOf", 2), ("layout_constraintLeft_toLeftOf", 0), ("layout_constraintLeft_toRightOf", 2), ("layout_alignParentStart", 0), ("layout_alignParentLeft", 0), ("layout_toEndOf", 2), ("layout_toRightOf", 2), ("layout_alignStart", 0), ("layout_alignLeft", 0)],
    &[("layout_constraintTop_toTopOf", 1), ("layout_constraintTop_toBottomOf", 3), ("layout_constraintBaseline_toBaselineOf", 1), ("layout_alignParentTop", 1), ("layout_below", 3), ("layout_alignTop", 1)],
    &[("layout_constraintEnd_toEndOf", 2), ("layout_constraintEnd_toStartOf", 0), ("layout_constraintRight_toRightOf", 2), ("layout_constraintRight_toLeftOf", 0), ("layout_alignParentEnd", 2), ("layout_alignParentRight", 2), ("layout_toStartOf", 0), ("layout_toLeftOf", 0), ("layout_alignEnd", 2), ("layout_alignRight", 2)],
    &[("layout_constraintBottom_toBottomOf", 3), ("layout_constraintBottom_toTopOf", 1), ("layout_alignParentBottom", 3), ("layout_above", 1), ("layout_alignBottom", 3)],
];

pub struct Cx<'a> { pub res: &'a HashMap<String, String>, pub scale: f32, pub ui: &'a egui::Ui }

impl View {
    fn a(&self, k: &str) -> Option<&str> { self.attrs.get(k).map(String::as_str) }
    fn id(&self) -> &str { self.a("id").and_then(|s| s.rsplit('/').next()).unwrap_or("") }
}

pub fn dimen(s: &str) -> Option<f32> {
    let n = s.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    n.parse().ok()
}

pub fn color(s: &str) -> Option<Color32> {
    let h = s.strip_prefix('#')?;
    if !h.is_ascii() { return None }
    let h: String = if h.len() <= 4 { h.chars().flat_map(|c| [c, c]).collect() } else { h.into() };
    let n = u32::from_str_radix(&h, 16).ok()?;
    let a = match h.len() { 6 => 255, 8 => (n >> 24) as u8, _ => return None };
    Some(Color32::from_rgba_unmultiplied((n >> 16) as u8, (n >> 8) as u8, n as u8, a))
}

const INK: Color32 = Color32::from_rgb(0x1d, 0x1b, 0x20);
const ACCENT: Color32 = Color32::from_rgb(0x67, 0x50, 0xa4);
const LINE: Color32 = Color32::from_rgb(0x79, 0x74, 0x7e);

impl Cx<'_> {
    fn resolve<'b>(&'b self, s: &'b str) -> &'b str {
        let mut s = s;
        for _ in 0..8 { match self.res.get(s) { Some(v) => s = v, None => break } }
        s
    }
    fn dim(&self, v: &View, k: &str) -> f32 { v.a(k).and_then(|s| dimen(self.resolve(s))).unwrap_or(0.0) }
    fn sides(&self, v: &View, base: &str) -> [f32; 4] {
        // left, top, right, bottom
        let all = self.dim(v, base);
        let pick = |ks: [&str; 3]| ks.iter().find(|k| v.a(&format!("{base}{k}")).is_some()).map_or(all, |k| self.dim(v, &format!("{base}{k}")));
        [pick(["Start", "Left", "Horizontal"]), pick(["Top", "Vertical", "Vertical"]), pick(["End", "Right", "Horizontal"]), pick(["Bottom", "Vertical", "Vertical"])]
    }
    fn col(&self, v: &View, k: &str) -> Option<Color32> {
        let s = self.resolve(v.a(k)?);
        match s { "@android:color/white" => Some(Color32::WHITE), "@android:color/black" => Some(Color32::BLACK), "@android:color/transparent" => None, _ => color(s) }
    }
    fn text(&self, v: &View) -> String {
        let t = v.a("text").or(v.a("title")).or(v.a("hint")).unwrap_or("");
        let t = self.resolve(t).to_string();
        if v.a("textAllCaps") == Some("true") { t.to_uppercase() } else { t }
    }
    fn font(&self, v: &View) -> f32 { let s = self.dim(v, "textSize"); if s > 0.0 { s } else if v.tag.contains("Toolbar") { 20.0 } else { 14.0 } }
    fn galley(&self, v: &View, w: f32, c: Color32) -> std::sync::Arc<egui::Galley> {
        self.ui.painter().layout(self.text(v), FontId::proportional(self.font(v) * self.scale), c, w.max(8.0) * self.scale)
    }

    /// Size the view wants, in dp and without margins.
    fn wrap(&self, v: &View, avail: Vec2) -> Vec2 {
        let p = self.sides(v, "padding");
        let pad = vec2(p[0] + p[2], p[1] + p[3]);
        let inner = (avail - pad).max(Vec2::ZERO);
        let t = v.tag.as_str();
        let text = || self.galley(v, inner.x, INK).size() / self.scale;
        let kind = kind(v);
        let s = match kind {
            Kind::Group => {
                let vertical = v.a("orientation") == Some("vertical") || matches!(t, "RadioGroup" | "ScrollView" | "NestedScrollView");
                let linear = matches!(t, "LinearLayout" | "RadioGroup");
                let mut s = Vec2::ZERO;
                for k in shown(v) {
                    let m = self.sides(k, "layout_margin");
                    let z = self.measure(k, inner) + vec2(m[0] + m[2], m[1] + m[3]);
                    if !linear { s = s.max(z) } else if vertical { s = vec2(s.x.max(z.x), s.y + z.y) } else { s = vec2(s.x + z.x, s.y.max(z.y)) }
                }
                s
            }
            Kind::Button => text() + vec2(48.0, 0.0),
            Kind::Edit => vec2(text().x.max(120.0) + 24.0, 0.0),
            Kind::Check => text() + vec2(36.0, 0.0),
            Kind::Switch => text() + vec2(60.0, 0.0),
            Kind::Image => vec2(48.0, 48.0),
            Kind::Progress => if v.a("style").is_some_and(|s| s.contains("orizontal")) || t == "SeekBar" { vec2(160.0, 20.0) } else { vec2(48.0, 48.0) },
            Kind::Bar => vec2(inner.x, 56.0),
            Kind::List => inner,
            Kind::Text => text(),
        };
        let min = match kind { Kind::Button | Kind::Check | Kind::Switch => 48.0, Kind::Edit => 52.0, _ => 0.0 };
        let s = s + pad;
        vec2(s.x.max(self.dim(v, "minWidth")), s.y.max(min).max(self.dim(v, "minHeight"))).min(avail.max(Vec2::ZERO))
    }

    fn measure(&self, v: &View, avail: Vec2) -> Vec2 {
        let w = v.a("layout_width").unwrap_or("wrap_content");
        let h = v.a("layout_height").unwrap_or("wrap_content");
        let m = self.sides(v, "layout_margin");
        let one = |s: &str, wrap: f32, all: f32| match s { "match_parent" | "fill_parent" => all, "wrap_content" => wrap, s => dimen(self.resolve(s)).unwrap_or(wrap) };
        let avail = vec2(avail.x - m[0] - m[2], avail.y - m[1] - m[3]);
        let ww = if w == "wrap_content" || w.starts_with("match") { avail.x } else { one(w, avail.x, avail.x) };
        let wrap = self.wrap(v, vec2(ww, avail.y));
        vec2(one(w, wrap.x, avail.x), one(h, wrap.y, avail.y)).max(Vec2::ZERO)
    }

    /// Places `v` in `r` (dp) and records where every view landed.
    pub fn place<'v>(&self, v: &'v View, r: Rect, out: &mut Vec<(&'v View, Rect)>) {
        out.push((v, r));
        if kind(v) != Kind::Group { return }
        let inner = self.inside(v, r);
        match v.tag.as_str() {
            "LinearLayout" | "RadioGroup" => self.linear(v, inner, out),
            "ConstraintLayout" | "RelativeLayout" | "MotionLayout" => self.constraint(v, inner, out),
            _ => for k in shown(v) {
                let z = self.measure(k, inner.size());
                let m = self.sides(k, "layout_margin");
                let g = k.a("layout_gravity").or(v.a("foregroundGravity")).unwrap_or("");
                self.place(k, align(g, z, inner, m), out);
            },
        }
    }

    fn linear<'v>(&self, v: &'v View, r: Rect, out: &mut Vec<(&'v View, Rect)>) {
        let vertical = v.a("orientation") == Some("vertical") || v.tag == "RadioGroup";
        let ax = |z: Vec2| if vertical { z.y } else { z.x };
        let weight = |k: &View| k.a("layout_weight").and_then(|w| w.parse::<f32>().ok()).unwrap_or(0.0);
        let mut items: Vec<(&View, Vec2, [f32; 4])> = shown(v).map(|k| (k, self.measure(k, r.size()), self.sides(k, "layout_margin"))).collect();
        let margins = |m: &[f32; 4]| if vertical { m[1] + m[3] } else { m[0] + m[2] };
        let used: f32 = items.iter().map(|(_, z, m)| ax(*z) + margins(m)).sum();
        let total: f32 = items.iter().map(|i| weight(i.0)).sum();
        let spare = ax(r.size()) - used;
        if total > 0.0 { for (k, z, _) in &mut items {
            let extra = spare * weight(k) / total;
            if vertical { z.y = (z.y + extra).max(0.0) } else { z.x = (z.x + extra).max(0.0) }
        } }
        let g = v.a("gravity").unwrap_or("");
        let free = if total > 0.0 { 0.0 } else { spare.max(0.0) };
        let mut at = if vertical { if g == "center" || g.contains("center_vertical") { free / 2.0 } else if g.contains("bottom") { free } else { 0.0 } }
            else if g == "center" || g.contains("center_horizontal") { free / 2.0 } else if g.contains("end") || g.contains("right") { free } else { 0.0 };
        for (k, z, m) in items {
            let kg = k.a("layout_gravity").unwrap_or(g);
            let slot = if vertical { Rect::from_min_size(r.min + vec2(0.0, at), vec2(r.width(), z.y + m[1] + m[3])) }
                else { Rect::from_min_size(r.min + vec2(at, 0.0), vec2(z.x + m[0] + m[2], r.height())) };
            at += ax(z) + margins(&m);
            self.place(k, align(kg, z, slot, m), out);
        }
    }

    fn constraint<'v>(&self, v: &'v View, r: Rect, out: &mut Vec<(&'v View, Rect)>) {
        let kids: Vec<&View> = shown(v).collect();
        let mut got: HashMap<&str, Rect> = HashMap::new();
        let mut rects: Vec<Rect> = kids.iter().map(|k| Rect::from_min_size(r.min, self.measure(k, r.size()))).collect();
        // Repeated passes let chains of references settle.
        for _ in 0..kids.len().clamp(2, 12) {
            for (i, k) in kids.iter().enumerate() {
                let m = self.sides(k, "layout_margin");
                let z = self.measure(k, r.size());
                let edge = |side: usize| self.edge(k, side, r, &got);
                let l = edge(0);
                let e = edge(2);
                let t = edge(1);
                let b = edge(3);
                let bias = |n: &str| k.a(n).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.5);
                let zero = |n: &str| k.a(n).and_then(dimen) == Some(0.0);
                let yes = |n: &str| k.a(n) == Some("true");
                let axis = |lo: Option<f32>, hi: Option<f32>, size: f32, m0: f32, m1: f32, fill: bool, bias: f32, base: f32, full: f32, center: bool| -> (f32, f32) {
                    match (lo.map(|x| x + m0), hi.map(|x| x - m1)) {
                        (Some(a), Some(b)) if fill => (a, (b - a).max(0.0)),
                        (Some(a), Some(b)) => (a + (b - a - size) * bias, size),
                        (Some(a), None) => (a, size),
                        (None, Some(b)) => (b - size, size),
                        _ if center => (base + (full - size) / 2.0, size),
                        _ => (base + m0, size),
                    }
                };
                let (x, w) = axis(l, e, z.x, m[0], m[2], zero("layout_width"), bias("layout_constraintHorizontal_bias"), r.left(), r.width(), yes("layout_centerHorizontal") || yes("layout_centerInParent"));
                let (y, h) = axis(t, b, z.y, m[1], m[3], zero("layout_height"), bias("layout_constraintVertical_bias"), r.top(), r.height(), yes("layout_centerVertical") || yes("layout_centerInParent"));
                rects[i] = Rect::from_min_size(pos2(x, y), vec2(w, h));
                if !k.id().is_empty() { got.insert(k.id(), rects[i]); }
            }
        }
        for (k, q) in kids.into_iter().zip(rects) { self.place(k, q, out) }
    }

    /// Where the edge lies that holds a side of `k`.
    fn edge(&self, k: &View, side: usize, parent: Rect, got: &HashMap<&str, Rect>) -> Option<f32> {
        EDGES[side].iter().find_map(|(n, to)| {
            let t = k.a(n)?;
            if t == "false" { return None }
            let q = if t == "parent" || t == "true" { parent } else { *got.get(t.rsplit('/').next()?)? };
            Some(match to { 0 => q.left(), 1 => q.top(), 2 => q.right(), _ => q.bottom() })
        })
    }
    fn inside(&self, v: &View, r: Rect) -> Rect {
        let p = self.sides(v, "padding");
        Rect::from_min_max(r.min + vec2(p[0], p[1]), (r.max - vec2(p[2], p[3])).max(r.min + vec2(p[0], p[1])))
    }
    /// The container under a point that can take a view, the sibling the view would go before, and a line that shows it.
    fn target<'v>(&self, boxes: &[(&'v View, Rect)], p: Pos2, moving: Option<&View>) -> Option<(&'v View, Rect, Option<usize>, Option<[Pos2; 2]>)> {
        let (v, r) = boxes.iter().rev().find(|(v, r)| {
            let Some(how) = design::place(&v.tag) else { return false };
            r.contains(p) && !moving.is_some_and(|m| m.at <= v.at && v.at < m.end) && (how != design::Place::One || v.kids.iter().all(|k| moving.is_some_and(|m| m.at == k.at)))
        })?;
        let inner = self.inside(v, *r);
        if design::place(&v.tag) != Some(design::Place::Line) { return Some((v, inner, None, None)) }
        let down = v.a("orientation") == Some("vertical") || v.tag == "RadioGroup";
        let kids: Vec<(&View, Rect)> = v.kids.iter().filter(|k| moving.is_none_or(|m| m.at != k.at)).filter_map(|k| boxes.iter().find(|b| b.0.at == k.at).copied()).collect();
        let next = kids.iter().find(|(_, q)| if down { q.center().y > p.y } else { q.center().x > p.x });
        let line = |at: f32| if down { [pos2(inner.left(), at), pos2(inner.right(), at)] } else { [pos2(at, inner.top()), pos2(at, inner.bottom())] };
        let mark = match (next, kids.last()) {
            (Some((_, q)), _) => line(if down { q.top() } else { q.left() }),
            (None, Some((_, q))) => line(if down { q.bottom() } else { q.right() }),
            _ => line(if down { inner.top() } else { inner.left() }),
        };
        Some((v, inner, next.map(|n| n.0.at), Some(mark)))
    }

    pub fn paint(&self, v: &View, r: Rect, clip: Rect) {
        let p = self.ui.painter().with_clip_rect(clip);
        let s = self.scale;
        let bg = self.col(v, "background");
        let k = kind(v);
        if let (Some(c), true) = (bg, k != Kind::Button) { p.rect_filled(r, 0, c); }
        if v.tag.contains("CardView") { p.rect(r, CornerRadius::same((12.0 * s) as u8), self.col(v, "cardBackgroundColor").unwrap_or(Color32::from_rgb(0xf7, 0xf2, 0xfa)), Stroke::new(1.0, Color32::from_rgb(0xca, 0xc4, 0xd0)), StrokeKind::Inside); }
        let pad = self.sides(v, "padding");
        let inner = Rect::from_min_max(r.min + vec2(pad[0], pad[1]) * s, r.max - vec2(pad[2], pad[3]) * s);
        let ink = self.col(v, "textColor");
        let g = v.a("gravity").unwrap_or("");
        let put = |rect: Rect, c: Color32, g: &str| {
            let gal = self.galley(v, rect.width() / s, c);
            let q = align(g, gal.size(), rect, [0.0; 4]);
            p.galley(q.min, gal, c);
        };
        match k {
            Kind::Text => put(inner, ink.unwrap_or(INK), g),
            Kind::Button => {
                let q = r.shrink2(vec2(0.0, 6.0 * s));
                let flat = v.a("style").is_some_and(|s| s.contains("Text") || s.contains("Outlined"));
                if flat { p.rect_stroke(q, q.height() / 2.0, Stroke::new(1.0, LINE), StrokeKind::Inside); } else { p.rect_filled(q, q.height() / 2.0, bg.or(self.col(v, "backgroundTint")).unwrap_or(ACCENT)); }
                put(q, ink.unwrap_or(if flat { ACCENT } else { Color32::WHITE }), "center");
            }
            Kind::Edit => {
                p.rect_stroke(r.shrink(1.0), 4.0 * s, Stroke::new(1.0, LINE), StrokeKind::Inside);
                put(inner.shrink2(vec2(12.0 * s, 0.0)), ink.unwrap_or(LINE), "center_vertical");
            }
            Kind::Check => {
                let c = pos2(inner.left() + 16.0 * s, inner.center().y);
                if v.tag.contains("Radio") { p.circle_stroke(c, 8.0 * s, Stroke::new(1.5, LINE)); } else { p.rect_stroke(Rect::from_center_size(c, Vec2::splat(16.0 * s)), 2.0, Stroke::new(1.5, LINE), StrokeKind::Inside); }
                put(Rect::from_min_max(pos2(inner.left() + 32.0 * s, inner.top()), inner.max), ink.unwrap_or(INK), "center_vertical");
            }
            Kind::Switch => {
                put(inner, ink.unwrap_or(INK), "center_vertical");
                let q = Rect::from_center_size(pos2(inner.right() - 26.0 * s, inner.center().y), vec2(44.0, 24.0) * s);
                p.rect(q, 12.0 * s, Color32::from_rgb(0xe6, 0xe0, 0xe9), Stroke::new(1.0, LINE), StrokeKind::Inside);
                p.circle_filled(pos2(q.left() + 12.0 * s, q.center().y), 7.0 * s, LINE);
            }
            Kind::Image => {
                p.rect_filled(r, 0, Color32::from_rgb(0xe7, 0xe0, 0xec));
                p.line_segment([r.left_top(), r.right_bottom()], Stroke::new(1.0, LINE.gamma_multiply(0.4)));
                p.line_segment([r.right_top(), r.left_bottom()], Stroke::new(1.0, LINE.gamma_multiply(0.4)));
            }
            Kind::Progress => {
                if r.width() > r.height() * 2.0 { p.hline(r.x_range(), r.center().y, Stroke::new(4.0 * s, ACCENT)); }
                else { p.circle_stroke(r.center(), r.width().min(r.height()) * 0.38, Stroke::new(4.0 * s, ACCENT)); }
            }
            Kind::Bar => {
                if bg.is_none() { p.rect_filled(r, 0, Color32::from_rgb(0xf3, 0xed, 0xf7)); }
                put(r.shrink2(vec2(16.0 * s, 0.0)), INK, "center_vertical");
            }
            Kind::List => for i in 0..((r.height() / (56.0 * s)) as i32).min(20) {
                let y = r.top() + (i as f32 * 56.0 + 28.0) * s;
                p.text(pos2(r.left() + 16.0 * s, y), Align2::LEFT_CENTER, format!("Item {i}"), FontId::proportional(14.0 * s), INK);
                p.hline(r.x_range(), y + 28.0 * s, Stroke::new(1.0, Color32::from_gray(225)));
            },
            Kind::Group => {}
        }
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Kind { Group, Text, Button, Edit, Check, Switch, Image, Progress, Bar, List }
fn kind(v: &View) -> Kind {
    let t = v.tag.as_str();
    if t.contains("RecyclerView") || t.contains("ListView") || t == "GridView" { Kind::List }
    else if t.ends_with("Toolbar") || t == "BottomNavigationView" { Kind::Bar }
    else if t == "FloatingActionButton" || t.contains("Image") { Kind::Image }
    else if t.contains("Switch") { Kind::Switch }
    else if t == "CheckBox" || t == "RadioButton" || t.ends_with("CheckBox") { Kind::Check }
    else if t.ends_with("Button") || t == "Chip" { Kind::Button }
    else if t.contains("EditText") || t == "AutoCompleteTextView" || t == "Spinner" || t == "SearchView" { Kind::Edit }
    else if t.contains("Progress") || t == "SeekBar" || t == "Slider" { Kind::Progress }
    else if t.contains("Layout") || !v.kids.is_empty() || matches!(t, "RadioGroup" | "ScrollView" | "NestedScrollView" | "CardView" | "MaterialCardView" | "View" | "Space" | "FragmentContainerView" | "include" | "merge") { Kind::Group }
    else { Kind::Text }
}

fn shown(v: &View) -> impl Iterator<Item = &View> {
    v.kids.iter().filter(|k| k.a("visibility") != Some("gone") && !matches!(k.tag.as_str(), "requestFocus" | "Guideline" | "Barrier" | "Group" | "Flow"))
}

fn align(g: &str, z: Vec2, r: Rect, m: [f32; 4]) -> Rect {
    let has = |s: &str| g.split('|').any(|p| p == s);
    let x = if has("center") || has("center_horizontal") { r.center().x + (m[0] - m[2] - z.x) / 2.0 } else if has("end") || has("right") { r.right() - m[2] - z.x } else { r.left() + m[0] };
    let y = if has("center") || has("center_vertical") { r.center().y + (m[1] - m[3] - z.y) / 2.0 } else if has("bottom") { r.bottom() - m[3] - z.y } else { r.top() + m[1] };
    Rect::from_min_size(pos2(x, y), z)
}

/// A view that is being dragged: where the pointer took hold of it, or which sides are being resized.
#[derive(Clone, Copy)]
pub struct Grab { at: usize, from: Pos2, size: Option<[bool; 2]> }
pub enum Act { Pick(usize), Edit(Edit) }
/// The innermost view around a place in the text.
pub fn around(v: &View, at: usize) -> Option<&View> { if v.at <= at && at < v.end { Some(v.kids.iter().find_map(|k| around(k, at)).unwrap_or(v)) } else { None } }
pub fn parent<'v>(v: &'v View, at: usize) -> Option<&'v View> { if v.kids.iter().any(|k| k.at == at) { Some(v) } else { v.kids.iter().find_map(|k| parent(k, at)) } }

const MARK: Color32 = Color32::from_rgb(0xc4, 0x53, 0x2d);
/// Draws the preview. `grab` is given when views can be moved. Says what a click or a drag asked for.
pub fn show(ui: &mut egui::Ui, v: &View, res: &HashMap<String, String>, screen: Vec2, selected: Option<usize>, grab: Option<&mut Option<Grab>>) -> Option<Act> {
    let avail = ui.available_size() - vec2(16.0, 16.0);
    let scale = (avail.x / screen.x).min(avail.y / screen.y).clamp(0.2, 2.0);
    let (outer, resp) = ui.allocate_exact_size(screen * scale + vec2(16.0, 16.0), if grab.is_some() { egui::Sense::click_and_drag() } else { egui::Sense::click() });
    let phone = Rect::from_min_size(outer.min + vec2(8.0, 8.0), screen * scale);
    ui.painter().rect_filled(phone, 0, Color32::from_rgb(0xfe, 0xf7, 0xff));
    let cx = Cx { res, scale, ui };
    let mut boxes = vec![];
    let root = Rect::from_min_size(Pos2::ZERO, cx.measure(v, screen));
    cx.place(v, root, &mut boxes);
    let map = |r: Rect| Rect::from_min_size(phone.min + r.min.to_vec2() * scale, r.size() * scale);
    let back = |p: Pos2| ((p - phone.min) / scale).to_pos2();
    for (v, r) in &boxes { cx.paint(v, map(*r), phone.intersect(ui.clip_rect())) }
    let hit = |p: Pos2| boxes.iter().rev().find(|(_, r)| map(*r).contains(p));
    let p = ui.painter().with_clip_rect(ui.clip_rect());
    let sel = selected.and_then(|at| boxes.iter().find(|(v, _)| v.at == at));
    if let Some((_, r)) = sel {
        let q = map(*r);
        p.rect_stroke(q, 0, Stroke::new(2.0, MARK), StrokeKind::Outside);
        if grab.is_some() { for c in [q.right_center(), q.center_bottom(), q.right_bottom()] { p.rect_filled(Rect::from_center_size(c, Vec2::splat(7.0)), 1, MARK); } }
    }
    // The sides of the selected view that the pointer is on.
    let sides = |m: Pos2| sel.and_then(|(_, r)| { let q = map(*r); let s = [(m.x - q.right()).abs() < 6.0, (m.y - q.bottom()).abs() < 6.0]; (q.expand(6.0).contains(m) && (s[0] || s[1])).then_some(s) });
    let click = |act: Option<Act>| act.or_else(|| if resp.clicked() { resp.interact_pointer_pos().and_then(hit).map(|(v, _)| Act::Pick(v.at)) } else { None });
    let Some(grab) = grab else {
        hover(&resp, &p, hit, map);
        return click(None);
    };
    if resp.drag_started() && let Some(m) = ui.input(|i| i.pointer.press_origin()) {
        *grab = sides(m).zip(sel).map(|(s, (v, _))| Grab { at: v.at, from: back(m), size: Some(s) }).or_else(|| {
            let (h, _) = hit(m)?;
            // A selected container moves as a whole, also when it is held by something inside it.
            let v = sel.map(|s| s.0).filter(|s| s.at <= h.at && h.at < s.end && s.at != v.at).unwrap_or(h);
            (v.at != boxes[0].0.at).then_some(Grab { at: v.at, from: back(m), size: None })
        });
    }
    let new = resp.dnd_hover_payload::<usize>();
    let let_go = resp.dnd_release_payload::<usize>();
    let over = ui.input(|i| i.pointer.latest_pos());
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) { *grab = None }
    let held = grab.and_then(|g| Some((g, *boxes.iter().find(|b| b.0.at == g.at)?)));
    if grab.is_none() && new.is_none() && let_go.is_none() {
        if let Some(s) = resp.hover_pos().and_then(sides) { ui.ctx().set_cursor_icon(match s { [true, true] => egui::CursorIcon::ResizeNwSe, [true, _] => egui::CursorIcon::ResizeHorizontal, _ => egui::CursorIcon::ResizeVertical }) } else { hover(&resp, &p, hit, map) }
        return click(None);
    }
    let m = back(over?);
    if let Some((Grab { from, size: Some(s), .. }, (v, r))) = held {
        let z = (r.size() + (m - from) * vec2(s[0] as u8 as f32, s[1] as u8 as f32)).max(Vec2::splat(4.0));
        p.rect_stroke(map(Rect::from_min_size(r.min, z)), 0, Stroke::new(1.5, MARK), StrokeKind::Outside);
        p.text(map(Rect::from_min_size(r.min, z)).right_bottom() + vec2(6.0, 6.0), Align2::LEFT_TOP, format!("{:.0} × {:.0} dp", z.x, z.y), FontId::proportional(11.0), MARK);
        if !resp.drag_stopped() { return None }
        *grab = None;
        return Some(Act::Edit(Edit::Size { at: v.at, w: s[0].then_some(z.x), h: s[1].then_some(z.y) }));
    }
    let moving = held.map(|h| h.1);
    let ghost = match held { Some((g, (_, r))) => r.translate(m - g.from), None => Rect::from_center_size(m, vec2(96.0, 40.0)) };
    p.rect(map(ghost), 0, MARK.gamma_multiply(0.15), Stroke::new(1.5, MARK), StrokeKind::Inside);
    let target = cx.target(&boxes, m, moving.map(|x| x.0));
    if let Some((_, r, _, line)) = &target {
        p.rect_stroke(map(*r), 0, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
        if let Some(l) = line { p.line_segment(l.map(|q| map(Rect::from_min_size(q, Vec2::ZERO)).min), Stroke::new(3.0, ACCENT)); }
    }
    if !(resp.drag_stopped() && held.is_some() || let_go.is_some()) { return None }
    *grab = None;
    let (to, inner, before, _) = target?;
    let what = match (moving, let_go) { (Some((v, _)), _) => What::View(v.at), (_, Some(i)) => What::New(*i), _ => return None };
    let mut spot = Spot { at: (ghost.min - inner.min).into(), size: ghost.size().into(), ..Spot::default() };
    if let Some((v, r)) = moving {
        spot.moved = (ghost.min - r.min).into();
        spot.margin = cx.sides(v, "layout_margin");
        let got: HashMap<&str, Rect> = to.kids.iter().filter(|k| !k.id().is_empty()).filter_map(|k| Some((k.id(), boxes.iter().find(|b| b.0.at == k.at)?.1))).collect();
        let e: [Option<f32>; 4] = std::array::from_fn(|i| cx.edge(v, i, inner, &got));
        for a in 0..2 { spot.span[a] = e[a].zip(e[a + 2]).map(|(l, h)| (l + spot.margin[a] - inner.min[a], h - spot.margin[a + 2] - inner.min[a])) }
    }
    Some(Act::Edit(Edit::Drop { what, parent: to.at, before, spot }))
}
fn hover<'b>(resp: &egui::Response, p: &egui::Painter, hit: impl Fn(Pos2) -> Option<&'b (&'b View, Rect)>, map: impl Fn(Rect) -> Rect) {
    if let Some((v, r)) = resp.hover_pos().and_then(hit) {
        p.rect_stroke(map(*r), 0, Stroke::new(1.0, MARK), StrokeKind::Outside);
        resp.clone().on_hover_text(format!("{} {}  {:.0} × {:.0} dp", v.tag, v.id(), r.width(), r.height()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn boxes(src: &str) -> Vec<(String, Rect)> {
        let v = parse(src).unwrap();
        let mut out = vec![];
        let mut full = egui::Context::default().run_ui(Default::default(), |ui| {
            let res = HashMap::new();
            let cx = Cx { res: &res, scale: 1.0, ui };
            let mut b = vec![];
            cx.place(&v, Rect::from_min_size(Pos2::ZERO, vec2(400.0, 800.0)), &mut b);
            out = b.into_iter().map(|(v, r)| (v.id().to_string(), r)).collect();
        });
        full.textures_delta.clear();
        out
    }
    #[test] fn weights_share_space() {
        let b = boxes(r#"<LinearLayout xmlns:a="x" a:orientation="vertical"><View a:id="@+id/p" a:layout_width="match_parent" a:layout_height="0dp" a:layout_weight="1"/><View a:id="@+id/q" a:layout_width="100dp" a:layout_height="0dp" a:layout_weight="3" a:layout_gravity="end"/></LinearLayout>"#);
        assert_eq!(b[1].1, Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 200.0)));
        assert_eq!(b[2].1, Rect::from_min_size(pos2(300.0, 200.0), vec2(100.0, 600.0)));
    }
    #[test] fn constraints_resolve_out_of_order() {
        let b = boxes(r#"<androidx.constraintlayout.widget.ConstraintLayout xmlns:a="x" xmlns:p="y"><View a:id="@+id/below" a:layout_width="0dp" a:layout_height="50dp" a:layout_margin="10dp" p:layout_constraintStart_toStartOf="parent" p:layout_constraintEnd_toEndOf="parent" p:layout_constraintTop_toBottomOf="@id/top"/><View a:id="@+id/top" a:layout_width="100dp" a:layout_height="40dp" p:layout_constraintStart_toStartOf="parent" p:layout_constraintEnd_toEndOf="parent" p:layout_constraintTop_toTopOf="parent"/></androidx.constraintlayout.widget.ConstraintLayout>"#);
        assert_eq!(b[1].1, Rect::from_min_size(pos2(10.0, 50.0), vec2(380.0, 50.0)));
        assert_eq!(b[2].1.left(), 150.0);
    }
    #[test] fn colours() { assert_eq!(color("#fff"), Some(Color32::WHITE)); assert_eq!(color("#zz"), None); assert_eq!(color("#ééé"), None); assert_eq!(dimen("16dp"), Some(16.0)); }
}
