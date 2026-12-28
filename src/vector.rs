//! Vector pictures: turns SVG files into Android vector drawables, and draws either for a preview.
use std::collections::HashMap;

type P = [f32; 2];
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seg { M(P), L(P), C(P, P, P), Z }
type Rgba = [f32; 4];
#[derive(Debug, Clone)]
pub struct Stroke { color: Rgba, width: f32, cap: String, join: String }
#[derive(Debug, Clone)]
pub struct Shape { path: Vec<Seg>, fill: Option<Rgba>, evenodd: bool, stroke: Option<Stroke> }
#[derive(Debug, Clone, Default)]
pub struct Vector { pub view: P, pub size: P, pub shapes: Vec<Shape> }

type Mat = [f32; 6];
const ONE: Mat = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
fn mul(a: Mat, b: Mat) -> Mat { [a[0] * b[0] + a[2] * b[1], a[1] * b[0] + a[3] * b[1], a[0] * b[2] + a[2] * b[3], a[1] * b[2] + a[3] * b[3], a[0] * b[4] + a[2] * b[5] + a[4], a[1] * b[4] + a[3] * b[5] + a[5]] }
fn on(m: Mat, p: P) -> P { [m[0] * p[0] + m[2] * p[1] + m[4], m[1] * p[0] + m[3] * p[1] + m[5]] }
fn moved(m: Mat, v: &[Seg]) -> Vec<Seg> { v.iter().map(|s| match *s { Seg::M(p) => Seg::M(on(m, p)), Seg::L(p) => Seg::L(on(m, p)), Seg::C(a, b, c) => Seg::C(on(m, a), on(m, b), on(m, c)), Seg::Z => Seg::Z }).collect() }

/// Reads numbers the way path data writes them: "1.5.5-2e1" is three of them.
struct Nums<'a> { b: &'a [u8], i: usize }
impl Nums<'_> {
    fn skip(&mut self) { while self.b.get(self.i).is_some_and(|c| c.is_ascii_whitespace() || *c == b',') { self.i += 1 } }
    fn num(&mut self) -> Option<f32> {
        self.skip();
        let (s, b) = (self.i, self.b);
        let mut j = s;
        if matches!(b.get(j), Some(b'+' | b'-')) { j += 1 }
        let digits = |mut j: usize| { while b.get(j).is_some_and(u8::is_ascii_digit) { j += 1 } j };
        j = digits(j);
        if b.get(j) == Some(&b'.') { j = digits(j + 1) }
        if matches!(b.get(j), Some(b'e' | b'E')) { let k = if matches!(b.get(j + 1), Some(b'+' | b'-')) { j + 2 } else { j + 1 }; if b.get(k).is_some_and(u8::is_ascii_digit) { j = digits(k) } }
        let v: f32 = std::str::from_utf8(&b[s..j]).ok()?.parse().ok()?;
        self.i = j;
        v.is_finite().then_some(v)
    }
    /// The flags of an arc may be written without anything between them.
    fn flag(&mut self) -> Option<bool> { self.skip(); let c = *self.b.get(self.i)?; if c == b'0' || c == b'1' { self.i += 1; Some(c == b'1') } else { None } }
}
/// Reads path data into lines and cubic curves. Like browsers, it keeps what comes before a mistake.
pub fn path(d: &str) -> Vec<Seg> {
    let mut n = Nums { b: d.as_bytes(), i: 0 };
    let (mut out, mut at, mut start, mut cmd) = (vec![], [0.0; 2], [0.0; 2], b' ');
    // The last control point, for the smooth curves, and which kind it belongs to.
    let mut ctl: (P, u8) = ([0.0; 2], 0);
    loop {
        n.skip();
        let Some(&c) = n.b.get(n.i) else { break };
        if c.is_ascii_alphabetic() { cmd = c; n.i += 1 } else if matches!(cmd, b' ' | b'z' | b'Z') { break }
        let rel = cmd.is_ascii_lowercase();
        let base = if rel { at } else { [0.0; 2] };
        let pt = |n: &mut Nums| -> Option<P> { let x = n.num()?; Some([x + base[0], n.num()? + base[1]]) };
        let mirror = |k: u8| if ctl.1 == k { [2.0 * at[0] - ctl.0[0], 2.0 * at[1] - ctl.0[1]] } else { at };
        let quad = |q: P, p: P| Seg::C([at[0] + (q[0] - at[0]) * 2.0 / 3.0, at[1] + (q[1] - at[1]) * 2.0 / 3.0], [p[0] + (q[0] - p[0]) * 2.0 / 3.0, p[1] + (q[1] - p[1]) * 2.0 / 3.0], p);
        let mut next = (at, 0);
        let step = (|| -> Option<P> { Some(match cmd.to_ascii_uppercase() {
            b'M' => { let p = pt(&mut n)?; out.push(Seg::M(p)); start = p; cmd = if rel { b'l' } else { b'L' }; p }
            b'L' => { let p = pt(&mut n)?; out.push(Seg::L(p)); p }
            b'H' => { let p = [n.num()? + base[0], at[1]]; out.push(Seg::L(p)); p }
            b'V' => { let p = [at[0], n.num()? + base[1]]; out.push(Seg::L(p)); p }
            b'C' => { let (a, b, p) = (pt(&mut n)?, pt(&mut n)?, pt(&mut n)?); out.push(Seg::C(a, b, p)); next = (b, b'C'); p }
            b'S' => { let a = mirror(b'C'); let (b, p) = (pt(&mut n)?, pt(&mut n)?); out.push(Seg::C(a, b, p)); next = (b, b'C'); p }
            b'Q' => { let (q, p) = (pt(&mut n)?, pt(&mut n)?); out.push(quad(q, p)); next = (q, b'Q'); p }
            b'T' => { let q = mirror(b'Q'); let p = pt(&mut n)?; out.push(quad(q, p)); next = (q, b'Q'); p }
            b'A' => { let (rx, ry, turn, large, sweep) = (n.num()?, n.num()?, n.num()?, n.flag()?, n.flag()?); let p = pt(&mut n)?; arc(&mut out, at, rx, ry, turn, large, sweep, p); p }
            b'Z' => { out.push(Seg::Z); start }
            _ => return None,
        }) })();
        let Some(p) = step else { break };
        (at, ctl) = (p, next);
    }
    out
}
#[allow(clippy::too_many_arguments)]
fn arc(out: &mut Vec<Seg>, a: P, rx: f32, ry: f32, turn: f32, large: bool, sweep: bool, b: P) {
    let (mut rx, mut ry) = (rx.abs() as f64, ry.abs() as f64);
    if a == b { return }
    if rx == 0.0 || ry == 0.0 { out.push(Seg::L(b)); return }
    let (s, c) = (turn as f64).to_radians().sin_cos();
    let (dx, dy) = ((a[0] - b[0]) as f64 / 2.0, (a[1] - b[1]) as f64 / 2.0);
    let (x, y) = (c * dx + s * dy, -s * dx + c * dy);
    let grow = (x / rx).powi(2) + (y / ry).powi(2);
    if grow > 1.0 { rx *= grow.sqrt(); ry *= grow.sqrt() }
    let den = (rx * y).powi(2) + (ry * x).powi(2);
    let k = (((rx * ry).powi(2) - den) / den).max(0.0).sqrt() * if large == sweep { -1.0 } else { 1.0 };
    let (cx, cy) = (k * rx * y / ry, -k * ry * x / rx);
    let mid = ((a[0] + b[0]) as f64 / 2.0 + c * cx - s * cy, (a[1] + b[1]) as f64 / 2.0 + s * cx + c * cy);
    let from = ((y - cy) / ry).atan2((x - cx) / rx);
    let mut d = ((-y - cy) / ry).atan2((-x - cx) / rx) - from;
    let full = std::f64::consts::TAU;
    if sweep && d < 0.0 { d += full } else if !sweep && d > 0.0 { d -= full }
    let n = (d.abs() / (full / 4.0) - 1e-6).ceil().max(1.0);
    let step = d / n;
    let h = 4.0 / 3.0 * (step / 4.0).tan();
    let at = |u: f64, v: f64| [(mid.0 + c * rx * u - s * ry * v) as f32, (mid.1 + s * rx * u + c * ry * v) as f32];
    for i in 0..n as usize {
        let (s0, c0) = (from + step * i as f64).sin_cos();
        let (s1, c1) = (from + step * (i + 1) as f64).sin_cos();
        let end = if i + 1 == n as usize { b } else { at(c1, s1) };
        out.push(Seg::C(at(c0 - h * s0, s0 + h * c0), at(c1 + h * s1, s1 - h * c1), end));
    }
}
fn short(v: f32) -> String { let s = format!("{v:.3}"); let s = s.trim_end_matches('0').trim_end_matches('.'); if s == "-0" { "0".into() } else { s.into() } }
fn data(v: &[Seg]) -> String {
    let p = |p: &P| format!("{},{}", short(p[0]), short(p[1]));
    v.iter().map(|s| match s { Seg::M(a) => format!("M{}", p(a)), Seg::L(a) => format!("L{}", p(a)), Seg::C(a, b, c) => format!("C{} {} {}", p(a), p(b), p(c)), Seg::Z => "Z".into() }).collect()
}

fn css(s: &str) -> Option<Rgba> {
    let s = s.trim().to_ascii_lowercase();
    if let Some(h) = s.strip_prefix('#') {
        if !h.is_ascii() { return None }
        let h: String = if h.len() <= 4 { h.chars().flat_map(|c| [c, c]).collect() } else { h.into() };
        let n = u32::from_str_radix(&h, 16).ok()?;
        let n = match h.len() { 6 => n << 8 | 255, 8 => n, _ => return None };
        return Some([24, 16, 8, 0].map(|b| (n >> b & 255) as f32 / 255.0));
    }
    if let Some(r) = s.strip_prefix("rgb") {
        let v: Vec<f32> = r.trim_start_matches('a').trim_matches(['(', ')']).split([',', ' ', '/']).filter(|x| !x.is_empty()).filter_map(|x| match x.strip_suffix('%') { Some(p) => Some(p.parse::<f32>().ok()? / 100.0), None => x.parse::<f32>().ok().map(|v| if x.contains('.') && v <= 1.0 { v } else { v / 255.0 }) }).collect();
        return match v[..] { [r, g, b] => Some([r, g, b, 1.0]), [r, g, b, a] => Some([r, g, b, if a <= 1.0 / 255.0 { a * 255.0 } else { a }]), _ => None };
    }
    let n: u32 = match s.as_str() {
        "black" | "currentcolor" => 0, "white" => 0xffffff, "red" => 0xff0000, "green" => 0x008000, "lime" => 0x00ff00, "blue" => 0x0000ff, "yellow" => 0xffff00, "cyan" | "aqua" => 0x00ffff, "magenta" | "fuchsia" => 0xff00ff,
        "gray" | "grey" => 0x808080, "silver" => 0xc0c0c0, "lightgray" | "lightgrey" => 0xd3d3d3, "darkgray" | "darkgrey" => 0xa9a9a9, "orange" => 0xffa500, "purple" => 0x800080, "pink" => 0xffc0cb, "brown" => 0xa52a2a, "navy" => 0x000080, "teal" => 0x008080, "maroon" => 0x800000, "olive" => 0x808000, "gold" => 0xffd700, "tomato" => 0xff6347,
        _ => return None,
    };
    css(&format!("#{n:06x}"))
}
fn length(s: &str) -> Option<f32> { if s.contains('%') { None } else { Nums { b: s.as_bytes(), i: 0 }.num() } }
fn matrix(s: &str) -> Mat {
    s.split(')').filter_map(|p| p.split_once('(')).fold(ONE, |m, (name, a)| {
        let mut n = Nums { b: a.as_bytes(), i: 0 };
        let v: Vec<f32> = std::iter::from_fn(|| n.num()).collect();
        let g = |i: usize| v.get(i).copied();
        let around = |r: Mat, x: f32, y: f32| mul(mul([1.0, 0.0, 0.0, 1.0, x, y], r), [1.0, 0.0, 0.0, 1.0, -x, -y]);
        mul(m, match (name.trim_matches([' ', ',', '\n', '\t', '\r']), g(0)) {
            ("translate", Some(x)) => [1.0, 0.0, 0.0, 1.0, x, g(1).unwrap_or(0.0)],
            ("scale", Some(x)) => [x, 0.0, 0.0, g(1).unwrap_or(x), 0.0, 0.0],
            ("rotate", Some(d)) => { let (s, c) = d.to_radians().sin_cos(); around([c, s, -s, c, 0.0, 0.0], g(1).unwrap_or(0.0), g(2).unwrap_or(0.0)) }
            ("skewX", Some(d)) => [1.0, 0.0, d.to_radians().tan(), 1.0, 0.0, 0.0],
            ("skewY", Some(d)) => [1.0, d.to_radians().tan(), 0.0, 1.0, 0.0, 0.0],
            ("matrix", _) if v.len() == 6 => [v[0], v[1], v[2], v[3], v[4], v[5]],
            _ => ONE,
        })
    })
}

type Style = HashMap<String, String>;
struct Svg<'a, 'i> { doc: &'a roxmltree::Document<'i>, classes: Vec<(String, Style)>, out: Vec<Shape>, left: Vec<&'static str>, steps: usize }
/// Reads an SVG file. Also says what of it could not be taken over.
pub fn svg(text: &str) -> Result<(Vector, Vec<&'static str>), String> {
    let doc = roxmltree::Document::parse_with_options(text, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() }).map_err(|e| format!("This is not a readable SVG file: {e}"))?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" { return Err("This is not an SVG file.".into()) }
    let side = |n: &str| root.attribute(n).and_then(length).filter(|v| *v > 0.0);
    let mut n = Nums { b: root.attribute("viewBox").unwrap_or("").as_bytes(), i: 0 };
    let b: Vec<f32> = std::iter::from_fn(|| n.num()).collect();
    let view = if b.len() == 4 && b[2] > 0.0 && b[3] > 0.0 { [b[0], b[1], b[2], b[3]] } else { [0.0, 0.0, side("width").ok_or("The SVG file does not say how big it is.")?, side("height").ok_or("The SVG file does not say how big it is.")?] };
    let mut s = Svg { doc: &doc, classes: vec![], out: vec![], left: vec![], steps: 0 };
    for t in doc.descendants().filter(|n| n.has_tag_name("style") || n.tag_name().name() == "style") {
        for rule in t.text().unwrap_or("").split('}') {
            let Some((sel, body)) = rule.split_once('{') else { continue };
            for c in sel.split(',') { match c.trim().strip_prefix('.') { Some(c) if c.chars().all(|c| c.is_alphanumeric() || "-_".contains(c)) => s.classes.push((c.into(), declared(body))), _ => s.skip("Style rules other than for a single class") } }
        }
    }
    s.walk(root, [1.0, 0.0, 0.0, 1.0, -view[0], -view[1]], &Style::new(), 1.0, 0);
    if s.out.is_empty() { return Err("There are no shapes in this file that a vector drawable can hold.".into()) }
    Ok((Vector { view: [view[2], view[3]], size: [side("width").unwrap_or(view[2]), side("height").unwrap_or(view[3])], shapes: s.out }, s.left))
}
fn declared(s: &str) -> Style { s.split(';').filter_map(|d| d.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().trim_end_matches("!important").trim().to_string())).collect() }
impl Svg<'_, '_> {
    fn skip(&mut self, what: &'static str) { if !self.left.contains(&what) { self.left.push(what) } }
    fn walk(&mut self, n: roxmltree::Node, m: Mat, up: &Style, alpha: f32, depth: usize) {
        // Some files contain themselves, and that must end.
        self.steps += 1;
        if !n.is_element() || depth > 40 || self.steps > 30_000 { return }
        let name = n.tag_name().name();
        match name { "defs" | "symbol" if depth == 0 || name == "defs" => return, "clipPath" | "mask" | "linearGradient" | "radialGradient" | "pattern" | "metadata" | "title" | "desc" | "style" | "filter" | "marker" | "namedview" => return, "text" => return self.skip("Text"), "image" => return self.skip("Embedded pictures"), "animate" | "animateTransform" | "animateMotion" | "set" => return self.skip("Animations"), _ => {} }
        let mut st = up.clone();
        for k in ["fill", "stroke", "stroke-width", "fill-opacity", "stroke-opacity", "fill-rule", "stroke-linecap", "stroke-linejoin", "stroke-dasharray", "color"] { if let Some(v) = n.attribute(k) { st.insert(k.into(), v.into()); } }
        let mut own = Style::new();
        for k in ["opacity", "display", "visibility", "clip-path", "mask", "filter", "transform"] { if let Some(v) = n.attribute(k) { own.insert(k.into(), v.into()); } }
        let classes: Vec<&str> = n.attribute("class").unwrap_or("").split_whitespace().collect();
        let mut extra: Vec<Style> = self.classes.iter().filter(|c| classes.contains(&c.0.as_str())).map(|c| c.1.clone()).collect();
        extra.push(declared(n.attribute("style").unwrap_or("")));
        for (k, v) in extra.into_iter().flatten() { if ["opacity", "display", "visibility", "clip-path", "mask", "filter", "transform"].contains(&k.as_str()) { own.insert(k, v); } else { st.insert(k, v); } }
        st.retain(|_, v| v != "inherit");
        let is = |k: &str, v: &str| own.get(k).is_some_and(|x| x == v);
        if is("display", "none") || is("visibility", "hidden") { return }
        for (k, what) in [("clip-path", "Clipping"), ("mask", "Masks"), ("filter", "Filters such as shadows")] { if own.get(k).is_some_and(|v| v != "none") { self.skip(what) } }
        let m = mul(m, matrix(own.get("transform").map_or("", |s| s)));
        let share = |v: Option<&String>| v.and_then(|v| match v.strip_suffix('%') { Some(p) => Some(p.parse::<f32>().ok()? / 100.0), None => v.parse().ok() }).unwrap_or(1.0f32).clamp(0.0, 1.0);
        let alpha = alpha * share(own.get("opacity"));
        let a = |k: &str| n.attribute(k).and_then(length).unwrap_or(0.0);
        let oval = |x: f32, y: f32, rx: f32, ry: f32| if rx > 0.0 && ry > 0.0 { path(&format!("M{} {y}A{rx} {ry} 0 1 1 {} {y}A{rx} {ry} 0 1 1 {} {y}Z", x - rx, x + rx, x - rx)) } else { vec![] };
        let p = match name {
            "path" => path(n.attribute("d").unwrap_or("")),
            "rect" => {
                let (x, y, w, h) = (a("x"), a("y"), a("width"), a("height"));
                let (rx, ry) = (n.attribute("rx").and_then(length), n.attribute("ry").and_then(length));
                let (rx, ry) = (rx.or(ry).unwrap_or(0.0).min(w / 2.0), ry.or(rx).unwrap_or(0.0).min(h / 2.0));
                if w <= 0.0 || h <= 0.0 { vec![] } else if rx <= 0.0 || ry <= 0.0 { path(&format!("M{x} {y}h{w}v{h}h{}z", -w)) }
                else { path(&format!("M{} {y}h{}a{rx} {ry} 0 0 1 {rx} {ry}v{}a{rx} {ry} 0 0 1 {} {ry}h{}a{rx} {ry} 0 0 1 {} {}v{}a{rx} {ry} 0 0 1 {rx} {}z", x + rx, w - 2.0 * rx, h - 2.0 * ry, -rx, 2.0 * rx - w, -rx, -ry, 2.0 * ry - h, -ry)) }
            }
            "circle" => oval(a("cx"), a("cy"), a("r"), a("r")),
            "ellipse" => oval(a("cx"), a("cy"), a("rx"), a("ry")),
            "line" => vec![Seg::M([a("x1"), a("y1")]), Seg::L([a("x2"), a("y2")])],
            "polyline" | "polygon" => { let mut v = path(&format!("M{}", n.attribute("points").unwrap_or(""))); if name == "polygon" && !v.is_empty() { v.push(Seg::Z) } v }
            "use" => {
                let id = n.attributes().find(|a| a.name() == "href").map_or("", |a| a.value()).trim_start_matches('#');
                let to = self.doc.descendants().find(|d| !id.is_empty() && d.attribute("id") == Some(id));
                if let Some(t) = to {
                    let m = mul(m, [1.0, 0.0, 0.0, 1.0, a("x"), a("y")]);
                    if t.tag_name().name() == "symbol" { for c in t.children() { self.walk(c, m, &st, alpha, depth + 1) } } else { self.walk(t, m, &st, alpha, depth + 1) }
                }
                return;
            }
            _ => { for c in n.children() { self.walk(c, m, &st, alpha, depth + 1) } return }
        };
        if p.is_empty() { return }
        let doc = self.doc;
        let mut plain = false;
        let mut paint = |k: &str, or: Option<Rgba>, dim: f32| -> Option<Rgba> {
            let v = st.get(k).map(|s| s.as_str());
            let mut c = match v {
                None => or?,
                Some("none" | "transparent") => return None,
                Some("currentColor") => st.get("color").and_then(|c| css(c)).unwrap_or([0.0, 0.0, 0.0, 1.0]),
                Some(v) if v.starts_with("url(") => {
                    plain = true;
                    // A gradient becomes its first colour.
                    let find = |id: &str| doc.descendants().find(|d| d.attribute("id") == Some(id));
                    let id = v[4..].split(')').next().unwrap_or("").trim_matches(['"', '\'', '#', ' ']);
                    let g = find(id)?;
                    let g = if g.children().any(|c| c.is_element()) { g } else { find(g.attributes().find(|a| a.name() == "href")?.value().trim_start_matches('#'))? };
                    let stop = g.children().find(|c| c.tag_name().name() == "stop")?;
                    css(declared(stop.attribute("style").unwrap_or("")).get("stop-color").map(|s| s.as_str()).or(stop.attribute("stop-color")).unwrap_or("black"))?
                }
                Some(v) => css(v)?,
            };
            c[3] *= alpha * dim;
            Some(c)
        };
        let fill = if name == "line" { None } else { paint("fill", Some([0.0, 0.0, 0.0, 1.0]), share(st.get("fill-opacity"))) };
        let edge = paint("stroke", None, share(st.get("stroke-opacity")));
        if plain { self.skip("Gradients and patterns, which became one colour") }
        let grow = (m[0] * m[3] - m[1] * m[2]).abs().sqrt();
        let stroke = edge.map(|color| Stroke { color, width: st.get("stroke-width").and_then(|w| length(w)).unwrap_or(1.0) * grow, cap: st.get("stroke-linecap").cloned().unwrap_or_default(), join: st.get("stroke-linejoin").cloned().unwrap_or_default() }).filter(|s| s.width > 0.0);
        if stroke.is_some() && st.get("stroke-dasharray").is_some_and(|d| d != "none") { self.skip("Dashed lines, which became solid") }
        if fill.is_some() || stroke.is_some() { self.out.push(Shape { path: moved(m, &p), fill, evenodd: st.get("fill-rule").is_some_and(|r| r == "evenodd"), stroke }) }
    }
}

/// Writes a vector drawable that is `size` dp big.
pub fn drawable(v: &Vector, size: P) -> String {
    let hex = |c: Rgba| format!("#{:02X}{:02X}{:02X}", (c[0] * 255.0).round() as u8, (c[1] * 255.0).round() as u8, (c[2] * 255.0).round() as u8);
    let mut s = format!("<vector xmlns:android=\"http://schemas.android.com/apk/res/android\"\n    android:width=\"{}dp\"\n    android:height=\"{}dp\"\n    android:viewportWidth=\"{}\"\n    android:viewportHeight=\"{}\">\n", short(size[0]), short(size[1]), short(v.view[0]), short(v.view[1]));
    for p in &v.shapes {
        s += &format!("    <path\n        android:pathData=\"{}\"", data(&p.path));
        if let Some(c) = p.fill {
            s += &format!("\n        android:fillColor=\"{}\"", hex(c));
            if c[3] < 0.999 { s += &format!("\n        android:fillAlpha=\"{}\"", short(c[3])) }
            if p.evenodd { s += "\n        android:fillType=\"evenOdd\"" }
        }
        if let Some(k) = &p.stroke {
            s += &format!("\n        android:strokeColor=\"{}\"\n        android:strokeWidth=\"{}\"", hex(k.color), short(k.width));
            if k.color[3] < 0.999 { s += &format!("\n        android:strokeAlpha=\"{}\"", short(k.color[3])) }
            if matches!(k.cap.as_str(), "round" | "square") { s += &format!("\n        android:strokeLineCap=\"{}\"", k.cap) }
            if matches!(k.join.as_str(), "round" | "bevel") { s += &format!("\n        android:strokeLineJoin=\"{}\"", k.join) }
        }
        s += " />\n";
    }
    s + "</vector>\n"
}
/// Reads a vector drawable. Colours of the project are looked up in `res`.
pub fn read(text: &str, res: &HashMap<String, String>) -> Option<Vector> {
    let doc = roxmltree::Document::parse(text).ok()?;
    let root = doc.root_element();
    if root.tag_name().name() != "vector" { return None }
    fn get<'a>(n: roxmltree::Node<'a, '_>, k: &str) -> Option<&'a str> { n.attributes().find(|a| a.name() == k).map(|a| a.value()) }
    let num = |n, k: &str, or: f32| get(n, k).and_then(length).unwrap_or(or);
    let color = |s: &str| {
        let mut s = s;
        for _ in 0..8 { match res.get(s) { Some(v) => s = v, None => break } }
        match s { "@android:color/white" => return css("white"), "@android:color/transparent" => return None, _ => {} }
        // Android puts the opacity first. Theme colours depend on the app, so they are drawn grey.
        let h = s.strip_prefix('#').filter(|h| h.is_ascii()).unwrap_or("808080");
        css(&match h.len() { 4 => format!("#{}{}", &h[1..], &h[..1]), 8 => format!("#{}{}", &h[2..], &h[..2]), _ => format!("#{h}") })
    };
    let mut v = Vector { view: [num(root, "viewportWidth", 24.0).max(0.01), num(root, "viewportHeight", 24.0).max(0.01)], size: [num(root, "width", 24.0), num(root, "height", 24.0)], shapes: vec![] };
    let mut todo: Vec<(roxmltree::Node, Mat)> = vec![(root, ONE)];
    while let Some((n, m)) = todo.pop() {
        if n.tag_name().name() == "path" {
            let paint = |k: &str, a: &str| get(n, k).and_then(color).map(|mut c| { c[3] *= num(n, a, 1.0); c });
            let stroke = paint("strokeColor", "strokeAlpha").map(|color| Stroke { color, width: num(n, "strokeWidth", 0.0) * (m[0] * m[3] - m[1] * m[2]).abs().sqrt(), cap: String::new(), join: String::new() }).filter(|s| s.width > 0.0);
            v.shapes.push(Shape { path: moved(m, &path(get(n, "pathData").unwrap_or(""))), fill: paint("fillColor", "fillAlpha"), evenodd: get(n, "fillType") == Some("evenOdd"), stroke });
        } else if matches!(n.tag_name().name(), "vector" | "group") {
            let (px, py) = (num(n, "pivotX", 0.0), num(n, "pivotY", 0.0));
            let (s, c) = num(n, "rotation", 0.0).to_radians().sin_cos();
            let g = if n == root { ONE } else { [[1.0, 0.0, 0.0, 1.0, num(n, "translateX", 0.0) + px, num(n, "translateY", 0.0) + py], [c, s, -s, c, 0.0, 0.0], [num(n, "scaleX", 1.0), 0.0, 0.0, num(n, "scaleY", 1.0), 0.0, 0.0], [1.0, 0.0, 0.0, 1.0, -px, -py]].into_iter().fold(ONE, mul) };
            for k in n.children().filter(|c| c.is_element()).rev() { todo.push((k, mul(m, g))) }
        }
    }
    Some(v)
}

/// Draws a picture that fits in `px` by `px`. Returns its size and plain RGBA.
pub fn draw(v: &Vector, px: usize) -> ([usize; 2], Vec<u8>) {
    let k = px as f32 / v.view[0].max(v.view[1]);
    let (w, h) = (((v.view[0] * k).round() as usize).clamp(1, px), ((v.view[1] * k).round() as usize).clamp(1, px));
    let mut img = vec![[0.0f32; 4]; w * h];
    let mut put = |i: usize, c: Rgba, cover: f32| { let a = c[3] * cover.min(1.0); let d = &mut img[i]; for j in 0..3 { d[j] = c[j] * a + d[j] * (1.0 - a) } d[3] = a + d[3] * (1.0 - a) };
    for s in &v.shapes {
        // Straight pieces, with whether each closes a figure only for the filling.
        let mut lines: Vec<(P, P, bool)> = vec![];
        let (mut at, mut start) = ([0.0; 2], [0.0; 2]);
        let end = |lines: &mut Vec<(P, P, bool)>, at: P, start: P| if at != start { lines.push((at, start, false)) };
        for seg in moved([k, 0.0, 0.0, k, 0.0, 0.0], &s.path) {
            match seg {
                Seg::M(p) => { end(&mut lines, at, start); (at, start) = (p, p) }
                Seg::L(p) => { lines.push((at, p, true)); at = p }
                Seg::Z => { lines.push((at, start, true)); at = start }
                Seg::C(a, b, c) => { let from = at; for i in 1..=16 { let t = i as f32 / 16.0; let u = 1.0 - t; let q = [0, 1].map(|j| u * u * u * from[j] + 3.0 * u * u * t * a[j] + 3.0 * u * t * t * b[j] + t * t * t * c[j]); lines.push((at, q, true)); at = q } }
            }
        }
        end(&mut lines, at, start);
        if let Some(c) = s.fill { for y in 0..h {
            const N: usize = 4;
            let mut cover = vec![0u16; w];
            for sub in 0..N {
                let yy = y as f32 + (sub as f32 + 0.5) / N as f32;
                let mut x: Vec<(f32, i32)> = lines.iter().filter(|(a, b, _)| (a[1] <= yy) != (b[1] <= yy)).map(|(a, b, _)| (a[0] + (yy - a[1]) / (b[1] - a[1]) * (b[0] - a[0]), if b[1] > a[1] { 1 } else { -1 })).collect();
                x.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut wind = 0;
                for p in x.windows(2) {
                    wind += p[0].1;
                    if if s.evenodd { wind % 2 == 0 } else { wind == 0 } { continue }
                    let cell = |v: f32| ((v * N as f32 + 0.5).floor().max(0.0) as usize).min(w * N);
                    for q in cell(p[0].0)..cell(p[1].0) { cover[q / N] += 1 }
                }
            }
            for (x, n) in cover.iter().enumerate() { if *n > 0 { put(y * w + x, c, *n as f32 / (N * N) as f32) } }
        } }
        if let Some(st) = &s.stroke {
            let r = (st.width * k / 2.0).max(0.3);
            let mut near = vec![f32::MAX; w * h];
            for (a, b, real) in &lines {
                if !real { continue }
                let span = |i: usize, max: usize| ((a[i].min(b[i]) - r - 1.0).max(0.0) as usize)..((a[i].max(b[i]) + r + 2.0).max(0.0) as usize).min(max);
                let d = [b[0] - a[0], b[1] - a[1]];
                let len = d[0] * d[0] + d[1] * d[1];
                for y in span(1, h) { for x in span(0, w) {
                    let p = [x as f32 + 0.5 - a[0], y as f32 + 0.5 - a[1]];
                    let t = if len > 0.0 { ((p[0] * d[0] + p[1] * d[1]) / len).clamp(0.0, 1.0) } else { 0.0 };
                    let q = ((p[0] - t * d[0]).powi(2) + (p[1] - t * d[1]).powi(2)).sqrt();
                    if q < near[y * w + x] { near[y * w + x] = q }
                } }
            }
            for (i, d) in near.iter().enumerate() { let c = (r - d + 0.5).clamp(0.0, 1.0).min(2.0 * r); if c > 0.0 { put(i, st.color, c) } }
        }
    }
    // Back from colours that are weighed by their opacity.
    ([w, h], img.iter().flat_map(|c| { let a = c[3].max(1e-6); [c[0] / a, c[1] / a, c[2] / a, c[3]] }).map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn px(v: &Vector, n: usize, x: usize, y: usize) -> [u8; 4] { let (s, b) = draw(v, n); b[(y * s[0] + x) * 4..][..4].try_into().unwrap() }
    #[test] fn paths() {
        assert_eq!(data(&path("m1.5.5-1 2h3v-1z l1 1")), "M1.5,0.5L0.5,2.5L3.5,2.5L3.5,1.5ZL2.5,1.5");
        assert_eq!(data(&path("M0 0C1 1 2 1 3 0s2-1 3 0")), "M0,0C1,1 2,1 3,0C4,-1 5,-1 6,0");
        assert_eq!(data(&path("M0 0Q3 3 6 0T12 0")), "M0,0C2,2 4,2 6,0C8,-2 10,-2 12,0");
        // Arc flags without spaces, and a half circle through the right point.
        let a = path("M0 0a5 5 0 0110 0");
        assert_eq!(a.len(), 3);
        assert!(matches!(a[1], Seg::C(_, _, p) if (p[0] - 5.0).abs() < 1e-3 && (p[1] + 5.0).abs() < 1e-3), "{a:?}");
        assert_eq!(data(&path("M1 1L2 x9")), "M1,1");
        assert!(path("junk").is_empty() && path("").is_empty());
    }
    #[test] fn svg_becomes_a_drawable() {
        let s = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="10 10 20 20" width="48px"><style>.a{fill:#00f}</style><defs><linearGradient id="g"><stop stop-color="#0f0"/></linearGradient><rect id="r" width="4" height="4"/></defs>
            <g transform="translate(10,10)" opacity=".5"><rect width="10" height="10" fill="red"/></g><rect class="a" x="20" y="10" width="10" height="10"/><use xlink:href="#r" x="11" y="25" fill="url(#g)"/><path d="M10 29h20" stroke="black" stroke-width="2" fill="none"/><text>x</text></svg>"##;
        let (v, left) = svg(s).unwrap();
        assert_eq!((v.view, v.size, v.shapes.len()), ([20.0, 20.0], [48.0, 20.0], 4));
        assert_eq!(left, ["Gradients and patterns, which became one colour", "Text"]);
        let x = drawable(&v, [24.0, 24.0]);
        assert!(x.contains("pathData=\"M0,0L10,0L10,10L0,10Z\"\n        android:fillColor=\"#FF0000\"\n        android:fillAlpha=\"0.5\"") && x.contains("strokeWidth=\"2\""), "{x}");
        // The written file looks like the original.
        let again = read(&x, &HashMap::new()).unwrap();
        for v in [&v, &again] {
            assert_eq!(px(v, 20, 5, 5), [255, 0, 0, 128]);
            assert_eq!(px(v, 20, 15, 5), [0, 0, 255, 255]);
            assert_eq!(px(v, 20, 3, 16), [0, 255, 0, 255]);
            assert_eq!(px(v, 20, 15, 18), [0, 0, 0, 255]);
            assert_eq!(px(v, 20, 15, 14)[3], 0);
        }
        assert!(svg("<svg/>").is_err() && svg("<html/>").is_err() && svg("nope").is_err());
        // A file that uses itself ends.
        assert!(svg(r##"<svg viewBox="0 0 1 1" xmlns="http://www.w3.org/2000/svg"><g id="a"><use href="#a"/><use href="#a"/></g></svg>"##).is_err());
    }
    #[test] fn holes_and_groups() {
        let v = |rule: &str| read(&format!("<vector xmlns:a=\"x\" a:viewportWidth=\"10\" a:viewportHeight=\"10\"><group a:rotation=\"90\" a:pivotX=\"5\" a:pivotY=\"5\"><path {rule} a:fillColor=\"@color/c\" a:pathData=\"M0 0h10v5h-10zM2 1h2v2h-2z\"/></group></vector>"), &HashMap::from([("@color/c".into(), "#80102030".into())])).unwrap();
        // Turned a quarter to the right, the upper half is on the right.
        assert_eq!((px(&v(""), 10, 8, 3), px(&v(""), 10, 2, 3)[3]), ([16, 32, 48, 128], 0));
        assert_eq!(px(&v("a:fillType=\"evenOdd\""), 10, 7, 2)[3], 0);
    }
}
