//! Each file's history as whole texts, one change after another, whoever made them.
//!
//! OpenCode records edits, Git records commits, and snapshots record moments. Following a file's
//! text from one to the next shows what each really changed, and joins several into one diff.

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;

use rune_kit::diff::{FileDiff, LineKind};

use crate::model::{Change, Status};

/// One change to one file, and the tool call that made it.
#[derive(Clone, Debug, PartialEq)]
pub struct Write {
    /// That call's ID.
    pub id: String,
    /// Empty when no agent's call explains it. It still says what the file held afterwards.
    pub session: String,
    /// When the call started.
    pub call: f64,
    /// When the file changed.
    pub at: f64,
    pub change: Change,
    /// The old text is what the file held just before. Git's is only the last commit's.
    pub exact: bool,
    /// OpenCode recorded it with the call, so there's no doubt who made it.
    pub recorded: bool,
    /// Another agent's call explains it just as well, or little speaks for this one.
    pub shared: bool,
}

/// How many unchanged lines OpenCode keeps around a recorded edit.
const CONTEXT: usize = 4;
/// Starts the stand-in for an unknown line. Unicode reserves it, so no real text has it.
const UNKNOWN: char = '\u{fdd0}';
/// Lines before an edit that a patch can leave out. Past this it isn't followed.
const MAX_LINES: usize = 200_000;

/// Part of a patch: where it starts in the old file, and its lines with their marks.
struct Hunk {
    start: usize,
    lines: Vec<(char, Rc<str>)>,
}

/// What a patch says about its file.
struct Patch {
    hunks: Vec<Hunk>,
    /// The last hunk reaches the end of the file.
    to_end: bool,
    /// It holds the whole file on both sides.
    whole: bool,
    /// The file was overwritten and nothing says what it held.
    lost: bool,
}

fn parse(c: &Change) -> Option<Patch> {
    if c.truncated && c.patch.is_empty() {
        return None;
    }
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut to_end = false;
    for line in c.patch.split_terminator('\n') {
        if let Some(head) = line.strip_prefix("@@ -") {
            let mut old = head.split(' ').next()?.split(',');
            let (start, count) = (old.next()?.parse::<usize>().ok()?, old.next().map_or(Some(1), |n| n.parse().ok())?);
            // Nothing removed: it goes after that line rather than on it.
            hunks.push(Hunk { start: if count == 0 { start } else { start.checked_sub(1)? }, lines: Vec::new() });
        } else if let Some(hunk) = hunks.last_mut() {
            if line.starts_with("\\ ") {
                let (_, text) = hunk.lines.last_mut()?;
                *text = text.trim_end_matches('\n').into();
                to_end = true;
            } else {
                let mut chars = line.chars();
                let mark = chars.next().unwrap_or(' ');
                hunk.lines.push((mark, format!("{}\n", chars.as_str()).into()));
            }
        }
    }
    let bare = hunks.is_empty();
    if bare && c.additions + c.deletions > 0 {
        return None; // Counted, but not shown.
    }
    let created = c.status == Status::Added || c.patch.contains("\n@@ -0,0 +1");
    // OpenCode's recorded edits hold a few lines around each change. Everything else is whole files.
    let recorded = c.patch.starts_with("Index: ");
    let after = hunks.last().map_or(0, |h| h.lines.iter().rev().take_while(|(mark, _)| *mark == ' ').count());
    let to_end = if bare { c.status != Status::Modified } else { to_end || created || c.status == Status::Deleted || !recorded && hunks.len() == 1 && hunks[0].start == 0 || recorded && after < CONTEXT };
    let whole = to_end && (bare || hunks.len() == 1 && hunks[0].start == 0);
    let lost = c.truncated && c.status == Status::Modified && (created || bare);
    (lost || !c.truncated).then_some(Patch { hunks, to_end: to_end || lost, whole: whole || lost, lost })
}

/// Text with Git's line endings. Under `core.autocrlf` a file has CRLF on disk and LF in Git, so
/// patches follow each other whichever they use.
fn lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Whether the two are one line, however it ends.
fn same(a: &str, b: &str) -> bool {
    a == b || lf(a) == lf(b)
}

/// Whether a Git or snapshot patch replaces lines that end one way with lines that end the other.
fn converts_endings(patch: &str) -> bool {
    let crlf = |mark| {
        let mut lines = patch.split('\n').skip(2).filter_map(|l| l.strip_prefix(mark)).peekable();
        lines.peek()?;
        Some(lines.any(|l| l.ends_with('\r')))
    };
    matches!((crlf('-'), crlf('+')), (Some(old), Some(new)) if old != new)
}

fn joined(lines: impl IntoIterator<Item = Rc<str>>) -> String {
    lines.into_iter().fold(String::new(), |all, line| all + &line)
}

/// A line of a file as it is now: one it had at first, or a newer one.
#[derive(Clone)]
enum Line {
    First(usize),
    New(Rc<str>),
}

/// A file's lines from its first change to its last. A patch shows only some of them, so the rest
/// stay unknown until another patch shows them too.
#[derive(Clone)]
struct Track {
    first: Vec<Option<Rc<str>>>,
    now: Vec<Line>,
    /// More lines may follow, the same at first and now.
    open: bool,
    existed: bool,
    exists: bool,
    /// What it held at first was overwritten without a record.
    lost: bool,
}

impl Track {
    fn new(c: &Change) -> Option<Self> {
        let patch = parse(c)?;
        let mut track = Self { first: Vec::new(), now: Vec::new(), open: true, existed: c.status != Status::Added, exists: true, lost: patch.lost };
        if patch.lost {
            track.open = false;
        }
        track.follow(&patch, c.status).then_some(track)
    }

    /// Goes on with the next change. False, and unchanged, if it doesn't follow from this text.
    fn apply(&mut self, c: &Change) -> bool {
        let Some(patch) = parse(c) else { return false };
        let mut next = self.clone();
        if patch.lost {
            if self.open {
                return false;
            }
            next.now.clear();
        } else if self.exists == (c.status == Status::Added) {
            return false;
        }
        if c.status == Status::Added {
            next.now.clear();
        }
        let ok = next.follow(&patch, c.status);
        if ok {
            *self = next;
        }
        ok
    }

    fn follow(&mut self, patch: &Patch, status: Status) -> bool {
        // From the end, so earlier hunks keep their place.
        for (i, hunk) in patch.hunks.iter().enumerate().rev() {
            let end = hunk.start + hunk.lines.iter().filter(|(mark, _)| *mark != '+').count();
            while self.open && self.now.len() < end {
                if self.first.len() >= MAX_LINES {
                    return false;
                }
                self.now.push(Line::First(self.first.len()));
                self.first.push(None);
            }
            let last = i + 1 == patch.hunks.len();
            if self.now.len() < end || (last && patch.to_end && self.now.len() != end) {
                return false;
            }
            let mut at = hunk.start;
            let mut lines = Vec::with_capacity(hunk.lines.len());
            for (mark, text) in &hunk.lines {
                if *mark == '+' {
                    lines.push(Line::New(text.clone()));
                    continue;
                }
                let known = match &self.now[at] {
                    Line::New(known) => known,
                    Line::First(i) => self.first[*i].get_or_insert_with(|| text.clone()),
                };
                if !same(known, text) {
                    return false;
                }
                if *mark == ' ' {
                    lines.push(self.now[at].clone());
                }
                at += 1;
            }
            self.now.splice(hunk.start..end, lines);
        }
        self.open &= !patch.to_end;
        self.exists = status != Status::Deleted;
        true
    }

    fn text(&self, line: &Line) -> Option<Rc<str>> {
        match line {
            Line::New(text) => Some(text.clone()),
            Line::First(i) => self.first[*i].clone(),
        }
    }

    /// The whole text now, when all of it is known. The inner `None` is no file.
    fn now(&self) -> Option<Option<String>> {
        if !self.exists {
            return Some(None);
        }
        if self.open { None } else { self.now.iter().map(|line| self.text(line)).collect::<Option<Vec<_>>>().map(|lines| Some(joined(lines))) }
    }

    /// Whether the file is already as `c`, a whole patch, leaves it. A line nobody showed before
    /// matches only if `c` didn't change it either.
    fn holds(&self, c: &Change) -> bool {
        let Some(patch) = parse(c).filter(|p| p.whole) else { return false };
        if c.status == Status::Deleted || !self.exists {
            return (c.status == Status::Deleted) != self.exists;
        }
        let converts = converts_endings(&c.patch);
        let new: Vec<_> = patch.hunks.iter().flat_map(|h| &h.lines).filter(|(mark, _)| *mark != '-').collect();
        (new.len() == self.now.len() || self.open && new.len() > self.now.len())
            && self.now.iter().zip(&new).all(|(line, (mark, text))| self.text(line).map_or(*mark == ' ', |known| {
                if converts { known == *text } else { same(&known, text) }
            }))
            && new[self.now.len()..].iter().all(|(mark, _)| *mark == ' ')
    }

    /// From the first text to the last. `None` if that can't be told, and an empty patch if they match.
    fn change(&self, file: &str) -> Option<Option<Change>> {
        if self.lost {
            return Some(match self.now()? {
                Some(text) => Some(written(file, &text, false)),
                None => Some(Change { file: file.to_owned(), patch: "".into(), additions: 0, deletions: 0, status: Status::Deleted, truncated: true }),
            });
        }
        // A line that isn't known is the same on both sides.
        let unknown = |i: usize| -> Rc<str> { format!("{UNKNOWN}{i}\n").into() };
        let first = self.existed.then(|| joined(self.first.iter().enumerate().map(|(i, l)| l.clone().unwrap_or_else(|| unknown(i)))));
        let now = self.exists.then(|| joined(self.now.iter().map(|l| match l {
            Line::First(i) => self.first[*i].clone().unwrap_or_else(|| unknown(*i)),
            Line::New(text) => text.clone(),
        })));
        let Some(whole) = change(file, first.as_deref(), now.as_deref()) else { return Some(None) };
        if self.first.iter().all(Option::is_some) { Some(Some(whole)) } else { without_unknown(whole).map(Some) }
    }
}

/// Cuts the stand-ins for unknown lines out of a whole patch, leaving a hunk for each part with a
/// change. `None` if one was taken for a change.
fn without_unknown(c: Change) -> Option<Change> {
    let mut patch = String::new();
    let (mut old, mut new) = (1, 1);
    let mut part: Vec<&str> = Vec::new();
    let mut flush = |part: &mut Vec<&str>, old: usize, new: usize| {
        let count = |mark: char| part.iter().filter(|l| l.starts_with([' ', mark])).count();
        let (olds, news) = (count('-'), count('+'));
        if part.iter().any(|l| l.starts_with(['-', '+'])) {
            let start = |next: usize, count: usize| if count == 0 { next - 1 } else { next - count };
            patch.push_str(&format!("@@ -{},{olds} +{},{news} @@\n", start(old, olds), start(new, news)));
            part.iter().for_each(|l| { patch.push_str(l); patch.push('\n'); });
        }
        part.clear();
    };
    for line in c.patch.split_terminator('\n').skip(3) {
        if line[1..].starts_with(UNKNOWN) {
            if !line.starts_with(' ') {
                return None;
            }
            flush(&mut part, old, new);
        } else {
            part.push(line);
        }
        old += usize::from(line.starts_with([' ', '-']));
        new += usize::from(line.starts_with([' ', '+']));
    }
    flush(&mut part, old, new);
    let head: String = c.patch.split_terminator('\n').take(2).map(|l| format!("{l}\n")).collect();
    Some(Change { patch: (head + &patch).into(), ..c })
}

/// The change from one text to another, with the whole file in its patch. `None` if they match.
pub fn change(file: &str, before: Option<&str>, after: Option<&str>) -> Option<Change> {
    if before == after {
        return None;
    }
    let name = |text: Option<&str>| text.map(|_| file.to_owned());
    // Rune skips one trailing CR per line; add one so the diff compares and keeps the original.
    fn keep_cr(text: &str) -> Cow<'_, str> {
        if !text.contains("\r\n") && !text.ends_with('\r') {
            return Cow::Borrowed(text);
        }
        let mut text = text.replace("\r\n", "\r\r\n");
        if text.ends_with('\r') {
            text.push('\r');
        }
        Cow::Owned(text)
    }
    let diff = FileDiff::between_with_context(
        name(before),
        name(after),
        &keep_cr(before.unwrap_or("")),
        &keep_cr(after.unwrap_or("")),
        1_000_000,
    );
    if diff.binary {
        return None;
    }
    let path = |side: &str, text: Option<&str>| if text.is_some() { format!("{side}/{file}") } else { "/dev/null".to_owned() };
    let mut patch = format!("--- {}\n+++ {}\n", path("a", before), path("b", after));
    for hunk in &diff.hunks {
        patch.push_str(&format!("@@ -{},{} +{},{} @@\n", hunk.old_start, hunk.old_count, hunk.new_start, hunk.new_count));
        for line in &hunk.lines {
            patch.push(match line.kind {
                LineKind::Added => '+',
                LineKind::Removed => '-',
                _ => ' ',
            });
            patch.push_str(&line.text);
            patch.push_str(if line.no_newline { "\n\\ No newline at end of file\n" } else { "\n" });
        }
    }
    Some(Change {
        file: file.to_owned(),
        patch: patch.into(),
        additions: diff.additions() as u32,
        deletions: diff.deletions() as u32,
        status: match (before, after) {
            (None, _) => Status::Added,
            (_, None) => Status::Deleted,
            _ => Status::Modified,
        },
        truncated: false,
    })
}

/// Whether each replacement preserves the text of its lines and only changes LF vs. CRLF.
pub fn line_endings_only(patch: &str) -> bool {
    if !patch.contains("\r\n") || patch.lines().collect::<Vec<_>>().windows(2).any(|lines| {
        lines[1].starts_with("\\ No newline") && lines[0].starts_with(['+', '-'])
    }) {
        return false;
    }
    let mut changed = false;
    // Context lines separate replacements; don't mistake moving a line for changing its ending.
    for block in patch.split("\n@@ ").skip(1).flat_map(|hunk| hunk.split("\n ")) {
        let lines = || block.split('\n').skip(1);
        let mut old = lines().filter_map(|line| line.strip_prefix('-'));
        let mut new = lines().filter_map(|line| line.strip_prefix('+'));
        loop {
            match (old.next(), new.next()) {
                (None, None) => break,
                (Some(a), Some(b)) if a.trim_end_matches('\r') == b.trim_end_matches('\r') => changed |= a != b,
                _ => return false,
            }
        }
    }
    changed
}

/// Puts every write to every file in order and leaves each with only what it changed: one that
/// brings nothing new (a commit of recorded edits, a snapshot of someone else's) goes away.
pub fn settle(mut writes: Vec<Write>) -> Vec<Write> {
    // What OpenCode recorded comes first, so it explains whatever else saw the same moment.
    writes.sort_by(|a, b| a.at.total_cmp(&b.at).then(b.recorded.cmp(&a.recorded)));
    let mut held: HashMap<String, Track> = HashMap::new();
    writes.retain_mut(|w| {
        let file = w.change.file.clone();
        let raw = w.change.clone();
        let mut keep = true;
        let track = held.remove(&file).and_then(|mut track| {
            if !w.recorded && track.holds(&raw) {
                keep = false;
            } else if !w.exact || parse(&raw).is_some_and(|p| p.lost) {
                // It says only what the file holds now. Compare that with what we know it held.
                if let (Some(before), Some(Some(after))) = (track.now(), Track::new(&raw).map(|t| t.now().flatten())) {
                    // Git's text may have other line endings than the disk, unless it shows a change of them.
                    let git = !w.exact && !w.recorded && !converts_endings(&raw.patch);
                    let text = |text: String| if git { lf(&text) } else { text };
                    match change(&file, before.map(text).as_deref(), Some(&text(after))) {
                        Some(change) => w.change = change,
                        None => keep = w.recorded,
                    }
                }
            }
            // Git and snapshots show whole files, which beats what we pieced together.
            (w.recorded && track.apply(&w.change)).then_some(track)
        });
        if let Some(track) = track.or_else(|| Track::new(&raw)) {
            held.insert(file, track);
        }
        keep
    });
    writes
}

/// One change per file: from what it held before the first to what it held after the last. Each
/// keeps whether any of its writes is flagged. Files come in the order they were first changed.
/// A change that doesn't follow from the ones before gets a row of its own.
pub fn net<'a>(changes: impl IntoIterator<Item = (&'a Change, bool)>) -> Vec<(Change, bool)> {
    struct Row<'a> {
        changes: Vec<&'a Change>,
        track: Option<Track>,
        flag: bool,
    }
    let mut rows: Vec<Row> = Vec::new();
    let mut open: HashMap<&str, usize> = HashMap::new();
    for (c, flag) in changes {
        if let Some(row) = open.get(c.file.as_str()).map(|&i| &mut rows[i]) && let Some(track) = &mut row.track && track.apply(c) {
            row.changes.push(c);
            row.flag |= flag;
            continue;
        }
        open.insert(&c.file, rows.len());
        rows.push(Row { changes: vec![c], track: Track::new(c), flag });
    }
    rows.into_iter().flat_map(|row| {
        let joined = row.track.filter(|_| row.changes.len() > 1).and_then(|track| track.change(&row.changes[0].file));
        let out: Vec<Change> = match joined {
            Some(change) => change.into_iter().collect(),
            None => row.changes.into_iter().cloned().collect(),
        };
        out.into_iter().map(move |c| (c, row.flag))
    }).collect()
}

/// The change a `write` made. What an overwritten file held before isn't recorded, so that one
/// shows its new text and is marked incomplete.
pub fn written(file: &str, text: &str, created: bool) -> Change {
    let new = change(file, None, Some(text)).unwrap_or_else(|| Change {
        file: file.to_owned(), patch: "".into(), additions: 0, deletions: 0, status: Status::Added, truncated: false,
    });
    if created { new } else { Change { status: Status::Modified, truncated: true, ..new } }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(before: Option<&str>, after: Option<&str>) -> Change {
        change("a.rs", before, after).unwrap()
    }

    fn write(at: f64, change: Change, recorded: bool, exact: bool) -> Write {
        Write { session: "ses_1".into(), id: String::new(), call: at, at, change, exact, recorded, shared: false }
    }

    /// The way OpenCode records an edit: four lines around each change.
    fn recorded(before: &str, after: &str) -> Change {
        let diff = FileDiff::between_with_context(Some("a.rs".into()), Some("a.rs".into()), before, after, CONTEXT as u32);
        let mut patch = "Index: a.rs\n===\n--- a.rs\n+++ a.rs\n".to_owned();
        for h in &diff.hunks {
            patch.push_str(&format!("@@ -{},{} +{},{} @@\n", h.old_start, h.old_count, h.new_start, h.new_count));
            for l in &h.lines {
                patch.push_str(&format!("{}{}\n", match l.kind { LineKind::Added => '+', LineKind::Removed => '-', _ => ' ' }, l.text));
            }
        }
        Change { patch: patch.into(), ..step(Some(before), Some(after)) }
    }

    fn numbered(edits: &[(usize, &str)]) -> String {
        (1..=40).map(|i| edits.iter().find(|(at, _)| *at == i).map_or(format!("{i}\n"), |(_, text)| (*text).to_owned())).collect()
    }

    #[test]
    fn patches_round_trip_through_their_texts() {
        for (before, after) in [(Some("a\nb\n"), Some("a\nc\n")), (None, Some("x\n")), (Some("x"), None), (Some("x"), Some("x\ny")), (None, Some("")), (Some(""), Some("z\n"))] {
            let c = step(before, after);
            let track = Track::new(&c).unwrap();
            assert_eq!(track.now().unwrap().as_deref(), after, "{}", c.patch);
            assert_eq!(track.change("a.rs").unwrap().unwrap(), c);
        }
        assert!(change("a.rs", Some("x"), Some("x")).is_none());
    }

    #[test]
    fn partial_edits_join_and_ones_that_dont_follow_stay_apart() {
        let texts = [numbered(&[]), numbered(&[(20, "x\ny\n")]), numbered(&[(20, "x\nz\n"), (5, "")]), numbered(&[(20, "20\n"), (5, ""), (39, "end\n")])];
        let edits: Vec<Change> = texts.windows(2).map(|t| recorded(&t[0], &t[1])).collect();
        let joined = net(edits.iter().map(|c| (c, false)));
        assert_eq!(joined.len(), 1);
        let c = &joined[0].0;
        assert_eq!((c.additions, c.deletions, c.patch.matches("@@ -").count()), (1, 2, 2), "20 was put back: {}", c.patch);
        // Applied to the first text, it gives the last.
        let mut track = Track::new(&step(Some("0\n"), Some(&texts[0]))).unwrap();
        assert!(track.apply(c));
        assert_eq!(track.now().unwrap().unwrap(), texts[3]);
        // A change near the top doesn't mean that's the whole file.
        let top = recorded(&texts[0], &numbered(&[(1, "one\n")]));
        assert!(Track::new(&top).unwrap().now().is_none());
        // Someone else's edit in between moved the lines.
        let apart = [&edits[0], &recorded(&numbered(&[(2, "")]), &numbered(&[(2, ""), (19, "!\n")]))];
        assert_eq!(net(apart.map(|c| (c, false))).len(), 2);
        // All undone.
        let (one, back) = (recorded(&texts[0], &texts[1]), recorded(&texts[1], &texts[0]));
        assert!(net([(&one, false), (&back, false)]).is_empty());
    }

    #[test]
    fn a_commit_of_partial_edits_brings_only_what_they_dont_show() {
        let (first, last) = (numbered(&[]), numbered(&[(20, "x\n")]));
        let edit = write(1.0, recorded(&first, &last), true, true);
        let commit = |after: &str| write(2.0, step(Some(&first), Some(after)), false, false);
        assert_eq!(settle(vec![edit.clone(), commit(&last)]).len(), 1);
        assert_eq!(settle(vec![edit.clone(), commit(&numbered(&[(20, "x\n"), (30, "y\n")]))]).len(), 2, "line 30 is news");
        assert_eq!(settle(vec![edit, commit(&numbered(&[(20, "x\n"), (40, "40\nmore\n")]))]).len(), 2, "so is a longer file");
    }

    #[test]
    fn a_commit_of_known_edits_brings_nothing_new() {
        let edit = write(1.0, step(Some("a\n"), Some("b\n")), true, true);
        let commit = write(2.0, step(Some("a\n"), Some("b\n")), false, false);
        assert_eq!(settle(vec![commit.clone(), edit.clone()]), std::slice::from_ref(&edit));
        // With something formatted in between, the commit shows just that.
        let formatted = Write { change: step(Some("a\n"), Some("B\n")), ..commit };
        let left = settle(vec![edit, formatted]);
        assert_eq!(left[1].change, step(Some("b\n"), Some("B\n")));
    }

    #[test]
    fn an_overwrite_learns_what_it_replaced() {
        let left = settle(vec![write(1.0, step(None, Some("a\n")), true, true), write(2.0, written("a.rs", "b\n", false), true, true)]);
        assert_eq!(left[1].change, step(Some("a\n"), Some("b\n")));
        let alone = settle(vec![write(2.0, written("a.rs", "b\n", false), true, true)]);
        assert!(alone[0].change.truncated);
    }

    #[test]
    fn joining_git_changes_preserves_line_endings() {
        let git = Change {
            file: "a.rs".into(),
            patch: "--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-old\r\n+middle\n".into(),
            additions: 1,
            deletions: 1,
            status: Status::Modified,
            truncated: false,
        };
        let last = step(Some("middle\n"), Some("old\n"));
        let joined = net([(&git, false), (&last, false)]);
        assert_eq!(joined.len(), 1);
        assert!(joined[0].0.patch.ends_with("-old\r\n+old\n"));
        assert!(line_endings_only(&joined[0].0.patch));
        assert!(!line_endings_only(&git.patch));
        assert!(!line_endings_only(&step(Some("a\r\nb\r\n"), Some("b\na\n")).patch));
        assert!(line_endings_only(&step(Some("a\r\nlast"), Some("a\nlast")).patch));
        assert!(!line_endings_only(&step(Some("a\r\nlast"), Some("a\nlast\n")).patch));
        let mixed = step(Some("old\r\nsecond\nend\r"), Some("old\nchanged\nend\r"));
        assert_eq!(
            Track::new(&mixed).unwrap().now().unwrap().as_deref(),
            Some("old\nchanged\nend\r")
        );
        assert!(mixed.patch.contains("-old\r\n"));
    }

    #[test]
    fn git_text_follows_crlf_edits_and_a_change_of_endings_stays() {
        let (crlf, clean) = ("one\r\nold\r\n", "one\nold\n");
        let edit = step(Some("one\r\nfirst\r\n"), Some(crlf));
        let edit = Change { patch: format!("Index: a.rs\n===\n{}", edit.patch).into(), ..edit };
        let edit = write(1.0, edit, true, true);
        // Committed with `core.autocrlf`: nothing new.
        let commit = write(2.0, step(Some("one\nfirst\n"), Some(clean)), false, false);
        assert_eq!(settle(vec![edit.clone(), commit]).len(), 1);
        // Converted by a command: the endings changed.
        for exact in [false, true] {
            let converted = write(2.0, step(Some(crlf), Some(clean)), false, exact);
            let left = settle(vec![edit.clone(), converted]);
            assert_eq!(left.len(), 2);
            assert!(line_endings_only(&left[1].change.patch));
        }
        // Changed again by a command, as the recorder (exact) or Git sees it: still one row.
        for (before, exact) in [("one\nold\n", true), ("one\nfirst\n", false)] {
            let again = write(2.0, step(Some(before), Some("one\nthree\n")), false, exact);
            let left = settle(vec![edit.clone(), again]);
            assert_eq!(left.len(), 2);
            assert_eq!(net(left.iter().map(|w| (&w.change, false))).len(), 1, "exact: {exact}");
        }
    }

    #[test]
    fn several_changes_to_a_file_make_one() {
        let (one, two) = (step(Some("a\n"), Some("b\n")), step(Some("b\n"), Some("c\n")));
        assert_eq!(net([(&one, false), (&two, true)]), [(step(Some("a\n"), Some("c\n")), true)]);
        let back = step(Some("b\n"), Some("a\n"));
        assert!(net([(&one, false), (&back, false)]).is_empty(), "undone");
    }
}
