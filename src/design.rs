//! The edits of the visual layout editor. Each one changes only the text it has to, so the rest of the file keeps its formatting.
use crate::layout::EDGES;
use std::ops::Range;

/// How a container arranges what is inside it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place { Line, Constraint, Relative, Stack, One }
pub fn place(tag: &str) -> Option<Place> {
    Some(match tag.rsplit('.').next().unwrap_or(tag) {
        "LinearLayout" | "LinearLayoutCompat" | "RadioGroup" | "TableRow" => Place::Line,
        "ConstraintLayout" | "MotionLayout" => Place::Constraint,
        "RelativeLayout" => Place::Relative,
        "FrameLayout" | "CardView" | "MaterialCardView" | "CoordinatorLayout" | "merge" => Place::Stack,
        "ScrollView" | "NestedScrollView" | "HorizontalScrollView" => Place::One,
        _ => return None,
    })
}

pub struct New { pub group: &'static str, pub label: &'static str, pub tag: &'static str, attrs: &'static [(&'static str, &'static str)], pub needs: &'static str }
const fn new(group: &'static str, label: &'static str, tag: &'static str, attrs: &'static [(&'static str, &'static str)]) -> New { New { group, label, tag, attrs, needs: "" } }
const W: (&str, &str) = ("layout_width", "wrap_content");
const WM: (&str, &str) = ("layout_width", "match_parent");
const H: (&str, &str) = ("layout_height", "wrap_content");
pub const PALETTE: &[New] = &[
    new("Text", "Text", "TextView", &[W, H, ("text", "Text")]),
    new("Text", "Text field", "EditText", &[WM, H, ("hint", "Hint"), ("inputType", "text")]),
    new("Buttons", "Button", "Button", &[W, H, ("text", "Button")]),
    new("Buttons", "Image button", "ImageButton", &[W, H, ("src", "@android:drawable/ic_input_add"), ("contentDescription", "Button")]),
    new("Buttons", "Check box", "CheckBox", &[W, H, ("text", "Check box")]),
    new("Buttons", "Radio button", "RadioButton", &[W, H, ("text", "Radio button")]),
    new("Buttons", "Switch", "Switch", &[W, H, ("text", "Switch")]),
    new("Widgets", "Image", "ImageView", &[("layout_width", "96dp"), ("layout_height", "96dp"), ("src", "@android:drawable/ic_menu_gallery"), ("contentDescription", "Image")]),
    new("Widgets", "Progress", "ProgressBar", &[W, H]),
    new("Widgets", "Slider", "SeekBar", &[WM, H]),
    new("Widgets", "Spinner", "Spinner", &[WM, H]),
    new("Widgets", "Line", "View", &[WM, ("layout_height", "1dp"), ("background", "?android:attr/listDivider")]),
    New { needs: "androidx.recyclerview", ..new("Widgets", "List", "androidx.recyclerview.widget.RecyclerView", &[WM, ("layout_height", "240dp")]) },
    new("Layouts", "Column", "LinearLayout", &[WM, H, ("orientation", "vertical"), ("minHeight", "48dp")]),
    new("Layouts", "Row", "LinearLayout", &[WM, H, ("orientation", "horizontal"), ("minHeight", "48dp")]),
    new("Layouts", "Frame", "FrameLayout", &[WM, ("layout_height", "120dp")]),
    New { needs: "androidx.constraintlayout", ..new("Layouts", "Constraint", "androidx.constraintlayout.widget.ConstraintLayout", &[WM, ("layout_height", "240dp")]) },
    New { needs: "androidx.cardview", ..new("Layouts", "Card", "androidx.cardview.widget.CardView", &[WM, ("layout_height", "120dp")]) },
    new("Layouts", "Scroll", "ScrollView", &[WM, ("layout_height", "240dp")]),
    new("Layouts", "Radio group", "RadioGroup", &[WM, H, ("minHeight", "48dp")]),
];

/// Where a view was let go, in dp from the inside of its new container.
#[derive(Debug, Clone, Default)]
pub struct Spot { pub at: [f32; 2], pub size: [f32; 2], pub moved: [f32; 2], pub margin: [f32; 4], pub span: [Option<(f32, f32)>; 2] }
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum What { New(usize), View(usize) }
/// Views are named by the byte offset of their tag.
#[derive(Debug, Clone)]
pub enum Edit {
    Set { at: usize, name: String, value: String },
    /// Ties a side (left, top, right, bottom) to an edge, such as `layout_constraintTop_toBottomOf` of `@id/title`.
    Tie { at: usize, side: usize, to: Option<(&'static str, String)> },
    Delete { at: usize },
    Size { at: usize, w: Option<f32>, h: Option<f32> },
    Drop { what: What, parent: usize, before: Option<usize>, spot: Spot },
}
impl Edit {
    /// Follows the views after another edit moved the text.
    pub fn follow(&mut self, f: impl Fn(usize) -> usize) {
        match self {
            Edit::Set { at, .. } | Edit::Tie { at, .. } | Edit::Delete { at } | Edit::Size { at, .. } => *at = f(*at),
            Edit::Drop { what, parent, before, .. } => { if let What::View(v) = what { *v = f(*v) } *parent = f(*parent); if let Some(b) = before { *b = f(*b) } }
        }
    }
}

const ANDROID: &str = "http://schemas.android.com/apk/res/android";
const APP: &str = "http://schemas.android.com/apk/res-auto";

pub struct Attr { pub name: String, pub value: String, from: usize, start: usize, end: usize, val: Range<usize> }
struct Tag { attrs: Vec<Attr>, name: Range<usize>, close: usize, empty: bool }
/// Reads the opening tag at `at`.
fn tag(s: &str, at: usize) -> Option<Tag> {
    let b = s.as_bytes();
    if b.get(at) != Some(&b'<') { return None }
    let ws = |mut i: usize| { while b.get(i).is_some_and(|c| c.is_ascii_whitespace()) { i += 1 } i };
    let mut i = at + 1;
    while !matches!(b.get(i)?, b'/' | b'>') && !b[i].is_ascii_whitespace() { i += 1 }
    let mut t = Tag { attrs: vec![], name: at + 1..i, close: 0, empty: false };
    loop {
        let from = i;
        i = ws(i);
        if matches!(b.get(i)?, b'/' | b'>') { (t.close, t.empty) = (i, b[i] == b'/'); return Some(t) }
        let start = i;
        while *b.get(i)? != b'=' && !b[i].is_ascii_whitespace() { i += 1 }
        let name = s[start..i].to_string();
        i = ws(i);
        if *b.get(i)? != b'=' { return None }
        i = ws(i + 1);
        let q = *b.get(i)?;
        if q != b'"' && q != b'\'' { return None }
        let val = i + 1..i + 1 + s[i + 1..].find(q as char)?;
        i = val.end + 1;
        t.attrs.push(Attr { name, value: plain(&s[val.clone()]), from, start, end: i, val });
    }
}
fn plain(s: &str) -> String { s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#10;", "\n").replace("&amp;", "&") }
fn coded(s: &str, quote: u8) -> String {
    let s = s.replace('&', "&amp;").replace('<', "&lt;").replace('\n', "&#10;");
    if quote == b'\'' { s.replace('\'', "&apos;") } else { s.replace('"', "&quot;") }
}
/// The attributes of a view as they are written, without namespaces.
pub fn attrs(s: &str, at: usize) -> Vec<Attr> { tag(s, at).map_or(vec![], |t| t.attrs.into_iter().filter(|a| !a.name.starts_with("xmlns")).collect()) }
fn local(n: &str) -> &str { n.rsplit(':').next().unwrap_or(n) }

fn set(s: &mut String, at: usize, name: &str, value: Option<&str>) {
    let Some(t) = tag(s, at) else { return };
    match (t.attrs.iter().find(|a| a.name == name), value) {
        (Some(a), Some(v)) => { let v = coded(v, s.as_bytes()[a.val.start - 1]); s.replace_range(a.val.clone(), &v) }
        (Some(a), None) => s.replace_range(a.from..a.end, ""),
        (None, Some(v)) => {
            // One attribute alone does not show whether the others go on lines of their own.
            let sep = t.attrs.last().filter(|_| t.attrs.len() > 1).map_or(" ", |a| &s[a.from..a.start]).to_string();
            s.insert_str(t.attrs.last().map_or(t.name.end, |a| a.end), &format!("{sep}{name}=\"{}\"", coded(v, b'"')));
        }
        _ => {}
    }
}

/// The prefixes a file uses for its namespaces.
pub struct Names { pub android: String, pub app: String }
pub fn names(s: &str) -> Names {
    let find = |uri: &str, or: &str| roxmltree::Document::parse(s).ok().and_then(|d| d.root_element().namespaces().find(|n| n.uri() == uri).and_then(|n| n.name().map(String::from))).unwrap_or(or.into());
    Names { android: find(ANDROID, "android"), app: find(APP, "app") }
}
impl Names {
    fn a(&self, n: &str) -> String { format!("{}:{n}", self.android) }
    pub fn of(&self, n: &str) -> String { if n.starts_with("layout_constraint") { format!("{}:{n}", self.app) } else { self.a(n) } }
}

/// Applies replacements that do not overlap and says where `at` ends up.
fn splice(s: &mut String, mut v: Vec<(Range<usize>, String)>, mut at: usize) -> usize {
    v.sort_by_key(|x| std::cmp::Reverse(x.0.start));
    for (r, t) in v {
        if r.end <= at { at = at + t.len() - r.len() }
        s.replace_range(r, &t);
    }
    at
}
fn elements(d: &roxmltree::Document) -> Vec<Range<usize>> { d.descendants().filter(|n| n.is_element()).map(|n| n.range()).collect() }
/// Offsets of all elements in order.
pub fn starts(s: &str) -> Vec<usize> { roxmltree::Document::parse(s).map_or(vec![], |d| elements(&d).iter().map(|r| r.start).collect()) }
fn id(v: &str) -> Option<&str> { v.strip_prefix("@+id/").or(v.strip_prefix("@id/")) }
/// Changes or drops the references to some ids, outside of `skip`.
fn refs(s: &str, skip: Range<usize>, f: impl Fn(&str) -> Option<Option<String>>) -> Vec<(Range<usize>, String)> {
    let Ok(d) = roxmltree::Document::parse(s) else { return vec![] };
    let mut out = vec![];
    for e in elements(&d) {
        if skip.contains(&e.start) { continue }
        for a in tag(s, e.start).map_or(vec![], |t| t.attrs) {
            if local(&a.name) == "constraint_referenced_ids" {
                let new: Vec<String> = a.value.split(',').filter_map(|i| f(i.trim()).unwrap_or(Some(i.trim().into()))).collect();
                if new.join(",") != a.value.replace(' ', "") { out.push((a.val, new.join(","))) }
            } else if local(&a.name) != "id" && let Some(i) = id(&a.value) && let Some(new) = f(i) {
                match new { Some(n) => out.push((a.val.clone(), a.value.replace(i, &n))), None => out.push((a.from..a.end, String::new())) }
            }
        }
    }
    out
}
fn ids(s: &str, within: Range<usize>) -> Vec<String> {
    let Ok(d) = roxmltree::Document::parse(s) else { return vec![] };
    elements(&d).into_iter().filter(|e| within.contains(&e.start)).flat_map(|e| attrs(s, e.start)).filter(|a| local(&a.name) == "id").filter_map(|a| Some(id(&a.value)?.to_string())).collect()
}
/// The build refuses resources with these names.
const RESERVED: &str = " abstract assert boolean break byte case catch char class const continue default do double else enum extends false final finally float for goto if implements import instanceof int interface long native new null package private protected public return short static strictfp super switch synchronized this throw throws transient true try void volatile while ";
pub fn reserved(id: &str) -> bool { RESERVED.contains(&format!(" {id} ")) }
fn indent(s: &str, at: usize) -> &str {
    let l = &s[s[..at].rfind('\n').map_or(0, |i| i + 1)..at];
    &l[..l.len() - l.trim_start().len()]
}
/// A view together with the blank space in front of it on its line.
fn cut(s: &str, r: &Range<usize>) -> Range<usize> {
    let line = s[..r.start].rfind('\n').unwrap_or(r.start);
    let from = if s[line..r.start].trim().is_empty() { line } else { r.start };
    let mut from = if s[..from].ends_with('\r') && from < r.start { from - 1 } else { from };
    // Of two blank lines around it one is enough.
    let blank = |l: Option<&str>| l.is_some_and(|l| l.trim().is_empty());
    if from < r.start && blank(s[r.end..].split('\n').nth(1)) && let Some(l) = s[..from].rfind('\n') && blank(Some(&s[l..from])) { from = if s[..l].ends_with('\r') { l - 1 } else { l } }
    from..r.end
}
/// The replacement that puts `view` into `parent`, and how far into it the view starts.
fn insert(s: &str, d: &roxmltree::Document, parent: usize, before: Option<usize>, view: &str) -> Option<(Range<usize>, String, usize)> {
    let p = d.descendants().find(|n| n.is_element() && n.range().start == parent)?;
    let kid = p.children().find(|c| c.is_element()).map(|c| c.range().start);
    let pad = indent(s, parent);
    let inner = kid.map(|k| indent(s, k)).filter(|i| i.len() > pad.len()).map_or(format!("{pad}    "), String::from);
    let view = view.replace('\n', &format!("\n{inner}"));
    if let Some(b) = before { return Some((b..b, format!("{view}\n{inner}"), 0)) }
    let t = tag(s, parent)?;
    if t.empty {
        let from = s[..t.close].trim_end().len();
        let head = format!(">\n{inner}");
        return Some((from..t.close + 2, format!("{head}{view}\n{pad}</{}>", &s[t.name]), head.len()));
    }
    let end = parent + s[p.range()].rfind("</")?;
    let line = s[..end].rfind('\n').filter(|l| *l > t.close && s[*l..end].trim().is_empty());
    let head = format!("\n{inner}");
    Some(match line { Some(l) => (l..l, format!("{head}{view}"), head.len()), None => (end..end, format!("{head}{view}\n{pad}"), head.len()) })
}

fn dp(v: f32) -> String { format!("{}dp", ((v / 4.0).round() * 4.0).max(0.0)) }
/// Writes the attributes that keep a view where it was let go.
fn position(s: &mut String, at: usize, p: Place, spot: &Spot, n: &Names, fresh: bool) {
    if matches!(p, Place::Line | Place::One) { return }
    let get = |s: &str, name: &str| attrs(s, at).into_iter().find(|a| local(&a.name) == name).map(|a| (a.name, a.value));
    let moved = |axis: usize| fresh || spot.moved[axis].abs() >= 1.0;
    if !moved(0) && !moved(1) { return }
    // A margin for several sides is split, so that one side can change.
    let all = get(s, "layout_margin");
    let split: [(&str, &[&str]); 3] = [("layout_marginHorizontal", &["layout_marginStart", "layout_marginEnd"]), ("layout_marginVertical", &["layout_marginTop", "layout_marginBottom"]), ("layout_margin", &["layout_marginStart", "layout_marginTop", "layout_marginEnd", "layout_marginBottom"])];
    for (name, parts) in split {
        let Some((q, v)) = get(s, name) else { continue };
        set(s, at, &q, None);
        if name == "layout_margin" || all.is_none() { for x in parts { set(s, at, &n.a(x), Some(&v)) } }
    }
    let margin = |s: &mut String, side: usize, v: f32| {
        let (name, old) = [("layout_marginStart", "layout_marginLeft"), ("layout_marginTop", ""), ("layout_marginEnd", "layout_marginRight"), ("layout_marginBottom", "")][side];
        let name = if get(s, name).is_none() && get(s, old).is_some() { old } else { name };
        let v = dp(v);
        set(s, at, &n.a(name), if v == "0dp" { None } else { Some(&v) });
    };
    for axis in 0..2 {
        if !moved(axis) { continue }
        let (d, to) = (spot.moved[axis], spot.at[axis]);
        let (lo, hi) = (axis, axis + 2);
        if p == Place::Stack {
            let g = get(s, "layout_gravity").map(|x| x.1).unwrap_or_default();
            let mut t: Vec<&str> = g.split('|').filter(|x| !x.is_empty()).collect();
            let (mid, far): (&str, &[&str]) = if axis == 0 { ("center_horizontal", &["end", "right"]) } else { ("center_vertical", &["bottom"]) };
            if t.iter().any(|x| far.contains(x)) { margin(s, hi, spot.margin[hi] - d); continue }
            if t.contains(&"center") || t.contains(&mid) {
                let other = if axis == 0 { "center_vertical" } else { "center_horizontal" };
                t = t.into_iter().filter(|x| *x != mid).map(|x| if x == "center" { other } else { x }).collect();
                let g = t.join("|");
                set(s, at, &n.a("layout_gravity"), Some(g.as_str()).filter(|g| !g.is_empty()));
                margin(s, hi, 0.0);
            }
            margin(s, lo, to);
            continue;
        }
        for c in [["layout_centerHorizontal", "layout_centerInParent"], ["layout_centerVertical", "layout_centerInParent"]][axis] {
            if let Some((q, v)) = get(s, c) {
                set(s, at, &q, None);
                if c == "layout_centerInParent" && v == "true" { set(s, at, &n.a(["layout_centerVertical", "layout_centerHorizontal"][axis]), Some("true")) }
            }
        }
        if axis == 1 && let Some((q, _)) = get(s, "layout_constraintBaseline_toBaselineOf") { set(s, at, &q, None) }
        let tied = |s: &str, side: usize| EDGES[side].iter().any(|(e, _)| get(s, e).is_some_and(|a| a.1 != "false"));
        let size = get(s, ["layout_width", "layout_height"][axis]).map(|a| a.1).unwrap_or_default();
        match (tied(s, lo), tied(s, hi)) {
            (true, true) if p == Place::Relative || matches!(size.as_str(), "0dp" | "0dip" | "0px") => { margin(s, lo, spot.margin[lo] + d); margin(s, hi, spot.margin[hi] - d) }
            (true, true) => if let Some((a, b)) = spot.span[axis] {
                let room = b - a - spot.size[axis];
                if room > 1.0 {
                    let v = format!("{:.2}", ((to - a) / room).clamp(0.0, 1.0));
                    let v = v.trim_end_matches('0').trim_end_matches('.');
                    set(s, at, &format!("{}:{}", n.app, ["layout_constraintHorizontal_bias", "layout_constraintVertical_bias"][axis]), Some(v).filter(|v| *v != "0.5"));
                }
            },
            (true, false) => margin(s, lo, spot.margin[lo] + d),
            (false, true) => margin(s, hi, spot.margin[hi] - d),
            (false, false) => {
                if p == Place::Constraint { set(s, at, &format!("{}:{}", n.app, EDGES[lo][0].0), Some("parent")) } else { set(s, at, &n.a(["layout_alignParentStart", "layout_alignParentTop"][axis]), Some("true")) }
                margin(s, lo, to);
            }
        }
    }
}

/// Makes an edit. Returns the new text and the offset of the view to select.
pub fn apply(src: &str, e: &Edit) -> Result<(String, usize), String> {
    let mut s = src.to_string();
    let n = names(src);
    let d = roxmltree::Document::parse(src).map_err(|e| format!("The layout has to be valid XML first: {e}"))?;
    let node = |at: usize| d.descendants().find(|n| n.is_element() && n.range().start == at).ok_or("The layout changed in the meantime.".to_string());
    let mut at = match e {
        Edit::Set { at, name, value } => {
            node(*at)?;
            let v = value.trim();
            let mut to = *at;
            if local(name) == "id" && !v.is_empty() {
                let new = id(v).unwrap_or(v);
                if !new.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') || !new.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') { return Err("An id has only letters, digits and underscores.".into()) }
                if reserved(new) { return Err(format!("{new} is a reserved word in Java, so it cannot be an id.")) }
                let old = attrs(src, *at).iter().find(|a| a.name == *name).and_then(|a| id(&a.value).map(String::from));
                if old.as_deref() != Some(new) && ids(src, 0..src.len()).iter().any(|i| i == new) { return Err(format!("The id {new} is already used in this layout.")) }
                if let Some(old) = old { let v = refs(src, 0..0, |i| (i == old).then(|| Some(new.to_string()))); to = splice(&mut s, v, to) }
                set(&mut s, to, name, Some(&format!("@+id/{new}")));
            } else if v.is_empty() && matches!(local(name), "layout_width" | "layout_height") { return Err("Every view needs a width and a height.".into()) }
            else { set(&mut s, to, name, Some(value.as_str()).filter(|_| !v.is_empty())) }
            to
        }
        Edit::Tie { at, side, to } => {
            node(*at)?;
            for a in attrs(src, *at) { if EDGES[*side].iter().any(|(e, _)| *e == local(&a.name)) { set(&mut s, *at, &a.name, None) } }
            if let Some((name, target)) = to { set(&mut s, *at, &n.of(name), Some(target)) }
            *at
        }
        Edit::Size { at, w, h } => {
            node(*at)?;
            for (name, v) in [("layout_width", w), ("layout_height", h)] { if let Some(v) = v { set(&mut s, *at, &n.a(name), Some(&dp(v.max(4.0)))) } }
            *at
        }
        Edit::Delete { at } => {
            let v = node(*at)?;
            let Some(p) = v.parent_element() else { return Err("The outermost view cannot be deleted.".into()) };
            let gone = ids(src, v.range());
            let mut x = refs(src, v.range(), |i| gone.iter().any(|g| g == i).then_some(None));
            x.push((cut(src, &v.range()), String::new()));
            splice(&mut s, x, p.range().start)
        }
        Edit::Drop { what, parent, before, spot } => {
            let p = node(*parent)?;
            let how = place(p.tag_name().name()).ok_or("This view cannot hold others.")?;
            let (view, mut changes) = match what {
                What::New(i) => {
                    let new = PALETTE.get(*i).ok_or("Unknown view.")?;
                    let used = ids(src, 0..src.len());
                    let mut base = new.label.to_lowercase().replace(' ', "_");
                    if reserved(&base) { base += "_view" }
                    let id = (1..).map(|i| if i == 1 { base.clone() } else { format!("{base}{i}") }).find(|i| !used.contains(i)).unwrap();
                    let mut v = format!("<{}\n    {}=\"@+id/{id}\"", new.tag, n.a("id"));
                    for (k, x) in new.attrs { v += &format!("\n    {}=\"{x}\"", n.a(k)) }
                    v += " />";
                    position(&mut v, 0, how, spot, &n, true);
                    (v, vec![])
                }
                What::View(at) => {
                    let v = node(*at)?;
                    if v.range().contains(parent) { return Err("A view cannot go inside itself.".into()) }
                    let old = v.parent_element().ok_or("The outermost view cannot be moved.")?;
                    let same = old.range().start == *parent;
                    let next = v.next_siblings().skip(1).find(|n| n.is_element()).map(|n| n.range().start);
                    if same && (how != Place::Line || *before == Some(*at) || *before == next) {
                        position(&mut s, *at, how, spot, &n, false);
                        return finish(s, *at, &n);
                    }
                    let pad = indent(src, *at);
                    let mut t = src[v.range()].replace("\r\n", "\n").replace(&format!("\n{pad}"), "\n");
                    let mut x = vec![(cut(src, &v.range()), String::new())];
                    if !same {
                        // What tied it to its old neighbours means nothing in the new place.
                        let keep = how == Place::Line && place(old.tag_name().name()) == Some(Place::Line);
                        for a in attrs(&t, 0) {
                            let l = local(&a.name);
                            if matches!(l, "layout_width" | "layout_height") { if a.value.starts_with("0d") { set(&mut t, 0, &a.name, Some("wrap_content")) } }
                            else if l.starts_with("layout_") && !(keep && (l.starts_with("layout_margin") || l == "layout_gravity")) { set(&mut t, 0, &a.name, None) }
                        }
                        position(&mut t, 0, how, spot, &n, true);
                        let gone = ids(src, v.range());
                        x.extend(refs(src, v.range(), |i| gone.iter().any(|g| g == i).then_some(None)).into_iter().filter(|c| c.1.is_empty()));
                    }
                    (t, x)
                }
            };
            let (r, text, lead) = insert(src, &d, *parent, *before, &view).ok_or("There is no room for the view there.")?;
            let to = changes.iter().filter(|c| c.0.end <= r.start).fold(r.start, |a, c| a + c.1.len() - c.0.len()) + lead;
            changes.push((r, text));
            splice(&mut s, changes, 0);
            to
        }
    };
    if src.contains("\r\n") { at += s[..at].matches('\n').count() - s[..at].matches("\r\n").count(); s = s.replace("\r\n", "\n").replace('\n', "\r\n") }
    finish(s, at, &n)
}
/// Declares a namespace that has come into use, and refuses to break the file.
fn finish(mut s: String, mut at: usize, n: &Names) -> Result<(String, usize), String> {
    for (p, uri) in [(&n.app, APP), (&n.android, ANDROID)] {
        let Err(roxmltree::Error::UnknownNamespace(..)) = roxmltree::Document::parse(&s) else { break };
        if s.contains(&format!("xmlns:{p}=")) || !s.contains(&format!("{p}:")) { continue }
        let Some(root) = s.match_indices('<').map(|x| x.0).find(|i| s[i + 1..].starts_with(|c: char| c.is_alphabetic())) else { break };
        let Some(t) = tag(&s, root) else { break };
        let i = t.attrs.iter().filter(|a| a.name.starts_with("xmlns")).map(|a| a.end).next_back().unwrap_or(t.name.end);
        let sep = t.attrs.last().filter(|_| t.attrs.len() > 1).map_or(" ", |a| &s[a.from..a.start]).to_string();
        let x = format!("{sep}xmlns:{p}=\"{uri}\"");
        if i <= at { at += x.len() }
        s.insert_str(i, &x);
    }
    roxmltree::Document::parse(&s).map_err(|e| format!("That change would break the layout: {e}"))?;
    Ok((s, at))
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<!-- kept -->
<LinearLayout xmlns:android="http://schemas.android.com/apk/res/android"
    android:layout_width="match_parent"
    android:layout_height="match_parent">

    <TextView
        android:id="@+id/one"
        android:layout_width="wrap_content"
        android:layout_height="wrap_content" />

    <!-- about two -->
    <Button android:id="@+id/two" android:layout_width="0dp" android:layout_height="wrap_content" android:layout_weight="1"/>
    <FrameLayout android:layout_width="match_parent" android:layout_height="9dp"/>

</LinearLayout>
"#;
    fn at(s: &str, what: &str) -> usize { s.find(what).unwrap_or_else(|| panic!("{what} in {s}")) }
    fn go(s: &str, e: Edit) -> String {
        let (t, a) = apply(s, &e).unwrap();
        assert!(t[a..].starts_with('<'), "{}", &t[a..]);
        t
    }
    fn spot(x: f32, y: f32, dx: f32, dy: f32) -> Spot { Spot { at: [x, y], size: [100.0, 40.0], moved: [dx, dy], ..Spot::default() } }
    #[test] fn attributes_keep_their_style() {
        let s = go(A, Edit::Set { at: at(A, "<TextView"), name: "android:text".into(), value: "a \"b\" & <c>".into() });
        assert_eq!(s, A.replace("wrap_content\" />", "wrap_content\"\n        android:text=\"a &quot;b&quot; &amp; &lt;c>\" />"));
        assert_eq!(attrs(&s, at(&s, "<TextView")).pop().unwrap().value, "a \"b\" & <c>");
        assert_eq!(go(&s, Edit::Set { at: at(&s, "<TextView"), name: "android:text".into(), value: "".into() }), A);
        let s = go(A, Edit::Set { at: at(A, "<Button"), name: "android:text".into(), value: "B".into() });
        assert!(s.contains("android:layout_weight=\"1\" android:text=\"B\"/>"));
        assert!(apply(A, &Edit::Set { at: at(A, "<Button"), name: "android:layout_width".into(), value: "".into() }).is_err());
    }
    #[test] fn views_are_added_moved_and_deleted() {
        let line = at(A, "<LinearLayout");
        let s = go(A, Edit::Drop { what: What::New(2), parent: line, before: Some(at(A, "<Button")), spot: Spot::default() });
        assert!(s.contains("two -->\n    <Button\n        android:id=\"@+id/button\"\n        android:layout_width=\"wrap_content\"\n        android:layout_height=\"wrap_content\"\n        android:text=\"Button\" />\n    <Button android:id=\"@+id/two\""), "{s}");
        let i = PALETTE.iter().position(|n| n.tag == "Switch").unwrap();
        assert!(go(A, Edit::Drop { what: What::New(i), parent: line, before: None, spot: Spot::default() }).contains("@+id/switch_view"));
        assert!(apply(A, &Edit::Set { at: at(A, "<Button"), name: "android:id".into(), value: "@+id/class".into() }).is_err());
        // To the end, into an empty container, and back out again.
        let s = go(A, Edit::Drop { what: What::View(at(A, "<TextView")), parent: line, before: None, spot: Spot::default() });
        assert!(s.contains("match_parent\">\n\n    <!-- about") && s.contains("9dp\"/>\n\n    <TextView\n        android:id"), "{s}");
        let s = go(A, Edit::Drop { what: What::View(at(A, "<Button")), parent: at(A, "<FrameLayout"), before: None, spot: spot(13.0, 1.0, 0.0, 0.0) });
        assert!(s.contains("\"9dp\">\n        <Button android:id=\"@+id/two\" android:layout_width=\"wrap_content\" android:layout_height=\"wrap_content\" android:layout_marginStart=\"12dp\"/>\n    </FrameLayout>"), "{s}");
        let s = go(&s, Edit::Drop { what: What::View(at(&s, "<Button")), parent: at(&s, "<LinearLayout"), before: Some(at(&s, "<TextView")), spot: Spot::default() });
        assert!(s.contains("\n    <Button android:id=\"@+id/two\" android:layout_width=\"wrap_content\" android:layout_height=\"wrap_content\"/>\n    <TextView\n"), "{s}");
        assert!(apply(A, &Edit::Drop { what: What::View(line), parent: at(A, "<FrameLayout"), before: None, spot: Spot::default() }).is_err());
        let s = go(A, Edit::Delete { at: at(A, "<Button") });
        assert_eq!(s, A.lines().filter(|l| !l.contains("<Button")).map(|l| format!("{l}\n")).collect::<String>());
        assert!(apply(A, &Edit::Delete { at: line }).is_err());
        // Windows line ends stay as they are.
        let w = A.replace('\n', "\r\n");
        let s = go(&w, Edit::Drop { what: What::New(0), parent: at(&w, "<FrameLayout"), before: None, spot: spot(0.0, 0.0, 0.0, 0.0) });
        assert!(!s.replace("\r\n", "").contains('\n'));
    }
    #[test] fn constraints_follow_a_drag() {
        let c = r#"<C.ConstraintLayout xmlns:android="http://schemas.android.com/apk/res/android" android:layout_width="match_parent" android:layout_height="match_parent">
    <TextView android:id="@+id/a" android:layout_width="wrap_content" android:layout_height="wrap_content"/>
    <TextView android:id="@+id/b" android:layout_width="wrap_content" android:layout_height="wrap_content" />
</C.ConstraintLayout>"#;
        let drop = |s: &str, w: &str, p: Spot| go(s, Edit::Drop { what: What::View(at(s, w)), parent: at(s, "<C."), before: None, spot: p });
        let a = "<TextView android:id=\"@+id/a\"";
        let s = drop(c, a, spot(41.0, 0.0, 41.0, 5.0));
        assert!(s.starts_with("<C.ConstraintLayout xmlns:android=\"http://schemas.android.com/apk/res/android\" xmlns:app=\"http://schemas.android.com/apk/res-auto\"") || s.starts_with("<C.ConstraintLayout xmlns:android=\"http://schemas.android.com/apk/res/android\" xmlns:app"), "{s}");
        assert!(s.contains("app:layout_constraintStart_toStartOf=\"parent\" android:layout_marginStart=\"40dp\" app:layout_constraintTop_toTopOf=\"parent\"/>"), "{s}");
        // A view tied on both sides shifts its bias, and one tied to the far side its far margin.
        let s = go(&s, Edit::Tie { at: at(&s, a), side: 2, to: Some(("layout_constraintEnd_toEndOf", "parent".into())) });
        let s = drop(&s, a, Spot { span: [Some((40.0, 340.0)), None], ..spot(90.0, 0.0, 9.0, 0.0) });
        assert!(s.contains("app:layout_constraintHorizontal_bias=\"0.25\"") && s.contains("marginStart=\"40dp\""), "{s}");
        let s = go(&s, Edit::Tie { at: at(&s, a), side: 0, to: None });
        let s = drop(&s, a, Spot { margin: [40.0, 0.0, 8.0, 0.0], ..spot(0.0, 0.0, -16.0, 0.0) });
        assert!(s.contains("android:layout_marginEnd=\"24dp\""), "{s}");
        // Renaming an id keeps what points to it, and deleting the view removes that.
        let b = "<TextView android:id=\"@+id/b\"";
        let s = go(&s, Edit::Tie { at: at(&s, b), side: 1, to: Some(("layout_constraintTop_toBottomOf", "@id/a".into())) });
        let s = go(&s, Edit::Set { at: at(&s, a), name: "android:id".into(), value: "title".into() });
        assert!(s.contains("app:layout_constraintTop_toBottomOf=\"@id/title\"") && s.contains("@+id/title\""), "{s}");
        assert!(apply(&s, &Edit::Set { at: at(&s, b), name: "android:id".into(), value: "title".into() }).is_err());
        let s = go(&s, Edit::Delete { at: at(&s, "<TextView") });
        assert!(!s.contains("title") && s.contains("@+id/b"), "{s}");
    }
    #[test] fn other_containers() {
        let s = r#"<FrameLayout xmlns:android="http://schemas.android.com/apk/res/android" android:layout_width="match_parent" android:layout_height="match_parent">
    <View android:layout_width="8dp" android:layout_height="8dp" android:layout_gravity="center" android:layout_margin="4dp" />
</FrameLayout>"#;
        let t = go(s, Edit::Drop { what: What::View(at(s, "<View")), parent: 0, before: None, spot: Spot { margin: [4.0; 4], ..spot(20.0, 9.0, 10.0, 0.0) } });
        assert!(t.contains("android:layout_gravity=\"center_vertical\" android:layout_marginStart=\"20dp\" android:layout_marginTop=\"4dp\" android:layout_marginBottom=\"4dp\" />"), "{t}");
        let s = s.replace("FrameLayout", "RelativeLayout").replace("layout_gravity=\"center\"", "layout_centerInParent=\"true\"").replace(" android:layout_margin=\"4dp\"", "");
        let t = go(&s, Edit::Drop { what: What::View(at(&s, "<View")), parent: 0, before: None, spot: spot(20.0, 9.0, 10.0, 0.0) });
        assert!(t.contains("android:layout_centerVertical=\"true\" android:layout_alignParentStart=\"true\" android:layout_marginStart=\"20dp\" />"), "{t}");
        assert!(go(s.as_str(), Edit::Size { at: at(&s, "<View"), w: Some(101.0), h: None }).contains("layout_width=\"100dp\" android:layout_height=\"8dp\""));
    }
}
