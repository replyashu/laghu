//! Editing at several places at once. Positions are counted in characters, as egui does.
use crate::syntax::Lang;

/// Where a selection starts and where its cursor is. The first caret in a list is the one egui knows about.
pub type Caret = (usize, usize);
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Dir { Left, Right, Up, Down, Home, End }
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Span { Char, Word, Line }
#[derive(Clone, PartialEq, Debug)]
pub enum Op { Insert(String), Paste(String), Enter, Remove(Dir, Span), Move(Dir, Span, bool) }

/// What Enter inserts between two byte offsets, and how many characters of it stay behind the cursor.
pub fn enter(text: &str, from: usize, to: usize, lang: Lang) -> (String, usize) {
    let line = text[..from].rsplit('\n').next().unwrap_or("");
    let indent: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let t = line.trim_end();
    let opens = t.ends_with(['{', '(', '[']) || (lang == Lang::Kotlin && t.ends_with("->"))
        || (lang == Lang::Xml && t.ends_with('>') && t.rfind('<').is_some_and(|i| !t[i..].starts_with("</") && !t.ends_with("/>") && !t.ends_with("-->") && !t.ends_with("?>")));
    let closes = text[to..].starts_with(['}', ')', ']']) || text[to..].starts_with("</");
    let mut s = format!("\n{indent}{}", if opens { "    " } else { "" });
    let mut back = 0;
    if opens && closes { s += &format!("\n{indent}"); back = indent.chars().count() + 1 }
    (s, back)
}

fn word(c: char) -> bool { c.is_alphanumeric() || c == '_' }
struct Chars { c: Vec<char>, lines: Vec<usize> }
impl Chars {
    fn new(t: &str) -> Chars { let c: Vec<char> = t.chars().collect(); let lines = std::iter::once(0).chain(c.iter().enumerate().filter(|x| *x.1 == '\n').map(|x| x.0 + 1)).collect(); Chars { c, lines } }
    fn line(&self, at: usize) -> usize { self.lines.partition_point(|s| *s <= at) - 1 }
    fn end(&self, line: usize) -> usize { self.lines.get(line + 1).map_or(self.c.len(), |s| s - 1) }
    fn step(&self, at: usize, d: Dir, s: Span) -> usize {
        let l = self.line(at);
        match (d, s) {
            (Dir::Left, Span::Char) => at.saturating_sub(1),
            (Dir::Right, Span::Char) => (at + 1).min(self.c.len()),
            (Dir::Left, Span::Word) => { let mut i = at; while i > 0 && !word(self.c[i - 1]) { i -= 1 } while i > 0 && word(self.c[i - 1]) { i -= 1 } i }
            (Dir::Right, Span::Word) => { let mut i = at; let n = self.c.len(); while i < n && !word(self.c[i]) { i += 1 } while i < n && word(self.c[i]) { i += 1 } i }
            (Dir::Left | Dir::Home, _) => self.lines[l],
            (Dir::Right | Dir::End, _) => self.end(l),
            (Dir::Up, _) => if l == 0 { 0 } else { (self.lines[l - 1] + at - self.lines[l]).min(self.end(l - 1)) },
            (Dir::Down, _) => if l + 1 == self.lines.len() { self.c.len() } else { (self.lines[l + 1] + at - self.lines[l]).min(self.end(l + 1)) },
        }
    }
}

/// Joins carets that touch the same text. The first one of the list stays first.
fn tidy(v: &mut Vec<Caret>) {
    let mut order: Vec<(usize, Caret)> = v.iter().copied().enumerate().collect();
    order.sort_by_key(|(_, c)| (c.0.min(c.1), c.0.max(c.1)));
    let mut out: Vec<(usize, Caret)> = vec![];
    for (i, c) in order {
        if let Some((j, p)) = out.last_mut() {
            let (pb, a, b) = (p.0.max(p.1), c.0.min(c.1), c.0.max(c.1));
            if a < pb || (a == pb && (a == b || p.0 == p.1)) {
                let (lo, hi) = (p.0.min(p.1), pb.max(b));
                *p = if p.0 > p.1 || (p.0 == p.1 && c.0 > c.1) { (hi, lo) } else { (lo, hi) };
                *j = (*j).min(i);
                continue;
            }
        }
        out.push((i, c));
    }
    out.sort_by_key(|x| x.0);
    *v = out.into_iter().map(|x| x.1).collect();
}

/// Applies one key press to every caret. Returns true if the text changed.
pub fn apply(text: &mut String, carets: &mut Vec<Caret>, op: &Op, lang: Lang) -> bool {
    let t = Chars::new(text);
    for c in carets.iter_mut() { *c = (c.0.min(t.c.len()), c.1.min(t.c.len())) }
    tidy(carets);
    if let Op::Move(d, s, keep) = op {
        for c in carets.iter_mut() {
            let to = match d { Dir::Left if !keep && c.0 != c.1 && *s == Span::Char => c.0.min(c.1), Dir::Right if !keep && c.0 != c.1 && *s == Span::Char => c.0.max(c.1), _ => t.step(c.1, *d, *s) };
            *c = (if *keep { c.0 } else { to }, to);
        }
        tidy(carets);
        return false;
    }
    let mut order: Vec<usize> = (0..carets.len()).collect();
    order.sort_by_key(|i| carets[*i].0.min(carets[*i].1));
    // A paste with one line for each caret gives each its own line.
    let parts: Option<Vec<&str>> = match op { Op::Paste(s) => Some(s.lines().collect::<Vec<_>>()).filter(|p| p.len() == carets.len() && p.len() > 1), _ => None };
    let bytes: Vec<usize> = text.char_indices().map(|x| x.0).chain([text.len()]).collect();
    let (mut out, mut done, mut len) = (String::with_capacity(text.len() + 64), 0usize, 0usize);
    for (n, i) in order.into_iter().enumerate() {
        let c = carets[i];
        let (mut a, mut b) = (c.0.min(c.1), c.0.max(c.1));
        if let (Op::Remove(d, s), true) = (op, a == b) { let to = t.step(a, *d, *s); (a, b) = (a.min(to), b.max(to)) }
        let a = a.max(done);
        let b = b.max(a);
        let (s, back) = match op {
            Op::Insert(s) => (s.clone(), 0),
            Op::Paste(s) => (parts.as_ref().map_or(s.clone(), |p| p[n].to_string()), 0),
            Op::Enter => enter(text, bytes[a], bytes[b], lang),
            _ => (String::new(), 0),
        };
        out += &text[bytes[done]..bytes[a]];
        out += &s;
        len += a - done + s.chars().count();
        carets[i] = (len - back, len - back);
        done = b;
    }
    out += &text[bytes[done]..];
    tidy(carets);
    let changed = out != *text;
    *text = out;
    changed
}
/// The selected texts from top to bottom, one per line.
pub fn copy(text: &str, carets: &[Caret]) -> String {
    let t = Chars::new(text);
    let mut v = carets.to_vec();
    v.sort_by_key(|c| c.0.min(c.1));
    v.iter().filter(|c| c.0 != c.1).map(|c| t.c[c.0.min(c.1)..c.0.max(c.1)].iter().collect::<String>()).collect::<Vec<_>>().join("\n")
}
/// Another caret on the line above the topmost or below the lowest one.
pub fn stack(text: &str, carets: &[Caret], down: bool) -> Option<Caret> {
    let t = Chars::new(text);
    let at = if down { carets.iter().map(|c| c.1).max()? } else { carets.iter().map(|c| c.1).min()? };
    let l = t.line(at);
    if if down { l + 1 == t.lines.len() } else { l == 0 } { return None }
    // Short lines in between do not pull the column in: the widest caret decides.
    let col = carets.iter().map(|c| c.1 - t.lines[t.line(c.1)]).max()?;
    let to = if down { l + 1 } else { l - 1 };
    let c = (t.lines[to] + col).min(t.end(to));
    Some((c, c))
}
/// The word around a position.
pub fn word_around(text: &str, at: usize) -> Caret {
    let c: Vec<char> = text.chars().collect();
    let (mut a, mut b) = (at.min(c.len()), at.min(c.len()));
    while a > 0 && word(c[a - 1]) { a -= 1 }
    while b < c.len() && word(c[b]) { b += 1 }
    (a, b)
}
/// All places with the same text as a selection. If that is a whole word, only whole words count.
pub fn same(text: &str, sel: Caret) -> Vec<Caret> {
    let c: Vec<char> = text.chars().collect();
    let (a, b) = (sel.0.min(sel.1), sel.0.max(sel.1).min(c.len()));
    if a >= b { return vec![] }
    let want = &c[a..b];
    let free = |a: usize, b: usize| (a == 0 || !word(c[a - 1])) && (b == c.len() || !word(c[b]));
    let whole = want.iter().all(|x| word(*x)) && free(a, b);
    let (mut out, mut i) = (vec![], 0);
    while i + want.len() <= c.len() { if c[i..i + want.len()] == *want && (!whole || free(i, i + want.len())) { out.push((i, i + want.len())); i += want.len() } else { i += 1 } }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(t: &str, v: &[Caret], ops: &[Op]) -> (String, Vec<Caret>) { let (mut t, mut v) = (t.to_string(), v.to_vec()); for o in ops { apply(&mut t, &mut v, o, Lang::Kotlin); } (t, v) }
    fn ins(s: &str) -> Op { Op::Insert(s.into()) }
    #[test] fn typing_in_several_places() {
        assert_eq!(run("é a\né a", &[(7, 7), (3, 3)], &[ins("x"), ins("y")]), ("é axy\né axy".into(), vec![(11, 11), (5, 5)]));
        assert_eq!(run("one one", &[(0, 3), (4, 7)], &[ins("ab")]).0, "ab ab");
        assert_eq!(run("a() b()", &[(1, 1), (5, 5)], &[Op::Remove(Dir::Left, Span::Char)]).0, "() ()");
        assert_eq!(run("ab", &[(1, 1), (2, 2)], &[Op::Remove(Dir::Left, Span::Char)]), ("".into(), vec![(0, 0)]));
        assert_eq!(run("foo bar\nfoo bar", &[(7, 7), (15, 15)], &[Op::Remove(Dir::Left, Span::Word)]).0, "foo \nfoo ");
        assert_eq!(run("ab\ncd", &[(1, 1), (4, 4)], &[Op::Remove(Dir::Left, Span::Line)]).0, "b\nd");
        assert_eq!(run("ab", &[(2, 2), (0, 0)], &[Op::Remove(Dir::Right, Span::Char)]).0, "b");
    }
    #[test] fn lines_and_pasting() {
        assert_eq!(run("{}\n  {}", &[(1, 1), (6, 6)], &[Op::Enter]), ("{\n    \n}\n  {\n      \n  }".into(), vec![(6, 6), (19, 19)]));
        assert_eq!(run("a\nb", &[(3, 3), (1, 1)], &[Op::Paste("1\n2".into())]).0, "a1\nb2");
        assert_eq!(run("a\nb", &[(3, 3), (1, 1)], &[Op::Paste("1\n2\n3".into())]).0, "a1\n2\n3\nb1\n2\n3");
        assert_eq!(copy("one two", &[(7, 4), (0, 3), (3, 3)]), "one\ntwo");
    }
    #[test] fn moving_joins_carets_that_meet() {
        assert_eq!(run("abc", &[(1, 1), (2, 2)], &[Op::Move(Dir::Home, Span::Char, false)]).1, [(0, 0)]);
        assert_eq!(run("abc", &[(3, 3), (1, 1)], &[Op::Move(Dir::Left, Span::Word, true)]).1, [(3, 0)]);
        assert_eq!(run("abcd\nx\nabcd", &[(3, 3)], &[Op::Move(Dir::Down, Span::Char, false)]).1, [(6, 6)]);
        assert_eq!(stack("abcd\nx\nabcd", &[(6, 6), (3, 3)], true), Some((10, 10)));
        assert_eq!((stack("ab", &[(1, 1)], true), stack("ab", &[(1, 1)], false)), (None, None));
    }
    #[test] fn finding_the_same_text() {
        assert_eq!(same("max x xx x", (4, 5)), [(4, 5), (9, 10)]);
        assert_eq!(same("ababa.", (0, 2)), [(0, 2), (2, 4)]);
        assert_eq!(word_around("a fooBar_1 b", 5), (2, 10));
        assert_eq!(same("abc", (1, 1)), []);
    }
}
