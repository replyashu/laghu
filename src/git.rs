//! Branches, history and merge conflicts, through the `git` command.
use crate::proc::Cmd;
use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Default, Clone)]
pub struct Git { pub branch: String, pub files: Vec<(String, String)>, /** The folder of the repository. */ pub top: PathBuf, pub branches: Vec<Branch>, /** An unfinished merge, rebase, cherry-pick or revert. */ pub doing: Option<&'static str> }
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Commit { pub hash: String, pub short: String, pub subject: String, pub who: String, pub when: String, pub refs: String }
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Branch { pub name: String, pub remote: bool, pub current: bool, pub track: String }

/// Whether a status stands for a file with an unsolved conflict.
pub fn conflicted(st: &str) -> bool { matches!(st, "UU" | "AA" | "DD" | "AU" | "UA" | "DU" | "UD") }
/// A command that never waits for a password or an editor.
pub fn cmd(dir: &Path, args: &[&str]) -> Cmd { Cmd::new("git", args).cwd(dir).env("GIT_TERMINAL_PROMPT", 0).env("GIT_EDITOR", "true") }

pub fn read(root: &Path) -> Option<Git> {
    let g = |a: &[&str]| cmd(root, a).output();
    let files = g(&["status", "--porcelain", "-z", "--untracked-files=all", "--no-renames", "--", "."]).ok()?;
    let dir = root.join(g(&["rev-parse", "--git-dir"]).unwrap_or_default().trim());
    let doing = [("rebase-merge", "rebase"), ("rebase-apply", "rebase"), ("MERGE_HEAD", "merge"), ("CHERRY_PICK_HEAD", "cherry-pick"), ("REVERT_HEAD", "revert")].into_iter().find(|(f, _)| dir.join(f).exists()).map(|x| x.1);
    Some(Git {
        branch: g(&["branch", "--show-current"]).unwrap_or_default().trim().into(),
        files: files.split('\0').filter(|l| l.len() > 3).map(|l| (l[..2].to_string(), l[3..].to_string())).collect(),
        top: top(root),
        branches: branches(&g(&["for-each-ref", "--format=%(refname)%1f%(HEAD)%1f%(upstream:track,nobracket)", "refs/heads", "refs/remotes"]).unwrap_or_default()),
        doing,
    })
}
/// The last commits, of one file if it is given.
pub fn log(root: &Path, file: Option<&Path>) -> Vec<Commit> {
    let mut c = cmd(root, &["log", "-500", "--format=%H%x1f%h%x1f%s%x1f%an%x1f%ar%x1f%D"]);
    if let Some(f) = file { c.args.extend(["--follow".into(), "--".into(), f.display().to_string()]) }
    c.output().unwrap_or_default().lines().filter_map(|l| {
        let mut f = l.split('\x1f').map(String::from);
        Some(Commit { hash: f.next()?, short: f.next()?, subject: f.next()?, who: f.next()?, when: f.next()?, refs: f.next()? })
    }).collect()
}
fn branches(s: &str) -> Vec<Branch> {
    s.lines().filter_map(|l| {
        let mut f = l.split('\x1f');
        let (name, head, track) = (f.next()?, f.next()?, f.next()?);
        let (name, remote) = match name.strip_prefix("refs/heads/") { Some(n) => (n, false), None => (name.strip_prefix("refs/remotes/")?, true) };
        // origin/HEAD only points to another branch.
        if remote && name.ends_with("/HEAD") { return None }
        Some(Branch { name: name.into(), remote, current: head == "*", track: track.into() })
    }).collect()
}
/// The top folder of the repository, which can sit above the project.
pub fn top(root: &Path) -> PathBuf { cmd(root, &["rev-parse", "--show-toplevel"]).output().map(|s| PathBuf::from(s.trim())).unwrap_or(root.into()) }

#[derive(Debug, Clone, PartialEq)]
pub struct Conflict { pub all: Range<usize>, mine: Range<usize>, theirs: Range<usize>, /** What the other side is called. */ pub name: String }
#[derive(Clone, Copy, PartialEq)]
pub enum Keep { Mine, Theirs, Both }
/// Finds the conflicts that a merge left in a text.
pub fn conflicts(s: &str) -> Vec<Conflict> {
    if !s.contains("<<<<<<< ") { return vec![] }
    let (mut out, mut at) = (vec![], 0);
    let (mut start, mut mine, mut base, mut theirs) = (None, 0, None, None);
    for l in s.split_inclusive('\n') {
        let end = at + l.len();
        let t = l.trim_end();
        if l.starts_with("<<<<<<< ") { (start, mine, base, theirs) = (Some(at), end, None, None) }
        else if let Some(from) = start {
            if l.starts_with("||||||| ") && theirs.is_none() { base = Some(at) }
            else if t == "=======" && theirs.is_none() { theirs = Some((at, end)) }
            else if let (true, Some((mid, after))) = (l.starts_with(">>>>>>> "), theirs) {
                out.push(Conflict { all: from..end, mine: mine..base.unwrap_or(mid), theirs: after..at, name: t[8..].into() });
                start = None;
            }
        }
        at = end;
    }
    out
}
pub fn resolve(s: &str, c: &Conflict, k: Keep) -> String {
    let (m, t) = (&s[c.mine.clone()], &s[c.theirs.clone()]);
    let mid = match k { Keep::Mine => m.to_string(), Keep::Theirs => t.into(), Keep::Both => format!("{m}{t}") };
    format!("{}{mid}{}", &s[..c.all.start], &s[c.all.end..])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn conflicts_are_found_and_solved() {
        let s = "a\n<<<<<<< HEAD\nmine\n||||||| base\nold\n=======\ntheirs\n>>>>>>> topic x\nb\n<<<<<<< HEAD\n=======\nnew\n>>>>>>> t";
        let c = conflicts(s);
        assert_eq!((c.len(), c[0].name.as_str()), (2, "topic x"));
        assert!(resolve(s, &c[0], Keep::Mine).starts_with("a\nmine\nb\n<<<"));
        assert!(resolve(s, &c[0], Keep::Both).starts_with("a\nmine\ntheirs\nb\n"));
        assert!(resolve(s, &c[1], Keep::Theirs).ends_with("b\nnew\n"));
        assert!(resolve(s, &c[1], Keep::Mine).ends_with("topic x\nb\n"));
        assert!(conflicts("x\n<<<<<<< a\n=======\n").is_empty() && conflicts("=======\n>>>>>>> b\n").is_empty());
    }
    #[test] fn branch_lists() {
        let b = branches("refs/heads/a/b\x1f*\x1fahead 1, behind 2\nrefs/remotes/origin/HEAD\x1f \x1f\nrefs/remotes/origin/c\x1f \x1f\n");
        assert_eq!(b, [Branch { name: "a/b".into(), remote: false, current: true, track: "ahead 1, behind 2".into() }, Branch { name: "origin/c".into(), remote: true, current: false, track: String::new() }]);
    }
}
