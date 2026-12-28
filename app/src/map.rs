//! The Map (`m`): which changed symbols use which, across the changed files.
//!
//! What changed comes from [`crate::symbols`], the same list the outline shows. This adds the
//! links. Most patches carry the whole file, so both versions are here without another request:
//! Rune's lexer marks comments and strings, and a small scanner finds each declaration's body and
//! the names it uses. Saved edits hold only the changed parts, so there the lines in the patch
//! speak for themselves. Links are matched by name, and an unclear
//! match is left out: a missing link costs less than a wrong one.
//!
//! A whole file also shows its unchanged functions and its tests, so those that use a changed
//! symbol are kept too, as [`User`]s for the symbol details. Checkout matches stay separate:
//! their lines belong to today's files, never to a historical diff.

mod checkout;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use rune_kit::syntax::{Highlighter, Paint, Syntax, lang_for_path};

use crate::model::{Change, Status};
use crate::symbols::{Delta, Kind, SymbolChange};

/// A changed symbol, and the patch (an index into the changes) to open for it.
#[derive(Clone, Debug)]
pub struct Item {
    pub patch: usize,
    pub change: SymbolChange,
    /// Its doc comment's first paragraph, when the patch holds the whole file.
    pub doc: Option<String>,
    /// Some code mentions its name but may mean something else, or it couldn't be read: links may
    /// be missing.
    pub unclear: bool,
}

/// One changed file. Saved edits can hold several patches for a file; they share its card.
#[derive(Clone, Debug)]
pub struct Card {
    /// The file's latest patch.
    pub patch: usize,
    /// Its first one, where dropped uses are.
    first: usize,
    pub path: String,
    pub status: Status,
    pub additions: u32,
    pub deletions: u32,
    pub items: Vec<Item>,
    /// Changed test functions, counted instead of listed.
    pub tests: usize,
}

impl Card {
    pub fn risks(&self) -> usize {
        self.items.iter().filter(|i| i.change.breaking()).count()
    }
}

/// A changed file, on a card or not (docs, config, binaries), its patches added up.
#[derive(Clone, Debug, PartialEq)]
pub struct FileChange {
    /// Its latest patch.
    pub patch: usize,
    pub path: String,
    pub status: Status,
    pub additions: u32,
    pub deletions: u32,
    pub card: Option<usize>,
    /// OpenCode sent only part of it.
    pub partial: bool,
}

impl FileChange {
    pub fn lines(&self) -> u32 {
        self.additions.saturating_add(self.deletions)
    }
}

/// A folder's own changed files: a range of [`Map::files`].
#[derive(Clone, Debug, PartialEq)]
pub struct Folder {
    pub dir: String,
    pub files: Range<usize>,
    pub additions: u32,
    pub deletions: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Link {
    /// Used before and after.
    Same,
    Added,
    Removed,
}

/// `(card, item)`.
pub type At = (usize, usize);

/// `from` uses `to`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edge {
    pub from: At,
    pub to: At,
    pub link: Link,
    /// The line of `from`'s first use, on the old side of a dropped link. `None` from a partial patch.
    pub line: Option<u32>,
}

/// Something that isn't on a card but uses `to`: a test, or an unchanged function in a changed file.
#[derive(Clone, Debug, PartialEq)]
pub struct User {
    pub patch: usize,
    pub path: String,
    pub name: String,
    pub test: bool,
    pub to: At,
    /// The line of its first use on the new side, or of its declaration from a partial patch.
    pub line: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Map {
    pub cards: Vec<Card>,
    /// Every changed file, by folder: the most changed folder first, then its most changed file.
    pub files: Vec<FileChange>,
    pub folders: Vec<Folder>,
    pub edges: Vec<Edge>,
    pub users: Vec<User>,
    pub(crate) checkout: HashMap<At, About>,
    /// For each risky signature change, the parts of the old and new signature that differ.
    pub words: HashMap<At, [Vec<Range<usize>>; 2]>,
    /// Changed files with no symbols to show: docs, config, other languages.
    pub other: Vec<String>,
}

impl Map {
    /// The other cards `card` uses or is used by.
    pub fn neighbours(&self, card: usize) -> BTreeSet<usize> {
        self.edges.iter().filter(|e| e.from.0 != e.to.0).filter_map(|e| match (e.from.0 == card, e.to.0 == card) {
            (true, _) => Some(e.to.0),
            (_, true) => Some(e.from.0),
            _ => None,
        }).collect()
    }
}

/// A symbol at the other end of a link, and where to go to see the use.
#[derive(Clone, Debug, PartialEq)]
pub struct Ref {
    pub name: String,
    pub path: String,
    /// `None` for code that didn't change.
    pub link: Option<Link>,
    /// Its row on the Map, when it has one.
    pub at: Option<At>,
    pub target: Target,
    pub line: u32,
    pub old_side: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Patch(usize),
    Checkout(String),
}

/// What a symbol connects to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct About {
    pub used_by: Vec<Ref>,
    pub uses: Vec<Ref>,
    pub tests: Vec<Ref>,
    pub uncertain_uses: bool,
}

impl Map {
    pub fn item(&self, (card, item): At) -> Option<&Item> {
        self.cards.get(card)?.items.get(item)
    }

    /// The item a jump to `line` of `patch` lands on.
    pub fn item_at(&self, patch: usize, line: u32, old_side: bool) -> Option<At> {
        self.cards.iter().enumerate().find_map(|(c, card)| {
            let i = card.items.iter().position(|i| i.patch == patch && i.change.line == line && i.change.old_side == old_side)?;
            Some((c, i))
        })
    }

    /// Where `end` uses the other side of a link: patch, line, and whether that's the old side.
    pub fn use_at(&self, end: At, link: Link, line: Option<u32>) -> Option<(usize, u32, bool)> {
        let item = self.item(end)?;
        // Without the line of the use, its declaration is the closest place.
        let (line, old_side) = line.map_or((item.change.line, item.change.old_side), |l| (l, link == Link::Removed));
        // A use's line is in the file as its last patch leaves it, or as its first found it.
        let card = &self.cards[end.0];
        let patch = if (line, old_side) == (item.change.line, item.change.old_side) { item.patch } else if old_side { card.first } else { card.patch };
        Some((patch, line, old_side))
    }

    /// Everything known about `at`: changed code first (new uses, then dropped, then kept).
    pub fn about(&self, at: At) -> About {
        let link_of = |end: At, link: Link, line: Option<u32>| {
            let (item, (patch, line, old_side)) = (self.item(end)?, self.use_at(end, link, line)?);
            Some(Ref { name: item.change.name.clone(), path: self.cards[end.0].path.clone(), link: Some(link), at: Some(end), target: Target::Patch(patch), line, old_side })
        };
        let mut used_by: Vec<Ref> = self.edges.iter().filter(|e| e.to == at).filter_map(|e| link_of(e.from, e.link, e.line)).collect();
        let mut uses: Vec<Ref> = self.edges.iter().filter(|e| e.from == at).filter_map(|e| link_of(e.to, e.link, None)).collect();
        let rank = |r: &Ref| match r.link { Some(Link::Added) => 0, Some(Link::Removed) => 1, _ => 2 };
        used_by.sort_by_key(rank);
        uses.sort_by_key(rank);
        let (tests, others): (Vec<&User>, Vec<&User>) = self.users.iter().filter(|u| u.to == at).partition(|u| u.test);
        let user = |u: &User| Ref { name: u.name.clone(), path: u.path.clone(), link: None, at: None, target: Target::Patch(u.patch), line: u.line, old_side: false };
        used_by.extend(others.into_iter().map(user));
        let mut about = About { used_by, uses, tests: tests.into_iter().map(user).collect(), ..About::default() };
        if let Some(extra) = self.checkout.get(&at) {
            about.used_by.extend_from_slice(&extra.used_by);
            about.tests.extend_from_slice(&extra.tests);
            about.uses.extend_from_slice(&extra.uses);
            about.uncertain_uses = extra.uncertain_uses;
        }
        about
    }
}

/// Groups `files` by folder, the most changed first, so the bulk of a large change is on top.
fn by_folder(files: Vec<FileChange>) -> (Vec<FileChange>, Vec<Folder>) {
    let mut groups: BTreeMap<String, Vec<FileChange>> = BTreeMap::new();
    for f in files {
        let dir = f.path.rfind(['/', '\\']).map_or("", |i| &f.path[..=i]);
        groups.entry(dir.to_owned()).or_default().push(f);
    }
    let sum = |files: &[FileChange], f: fn(&FileChange) -> u32| files.iter().map(f).fold(0, u32::saturating_add);
    let mut groups: Vec<_> = groups.into_iter().collect();
    // Stable, so equal ones stay in path order.
    groups.sort_by_key(|(_, files)| std::cmp::Reverse(sum(files, FileChange::lines)));
    let (mut out, mut folders) = (Vec::new(), Vec::new());
    for (dir, mut files) in groups {
        files.sort_by(|a, b| b.lines().cmp(&a.lines()).then_with(|| a.path.cmp(&b.path)));
        let (additions, deletions) = (sum(&files, |f| f.additions), sum(&files, |f| f.deletions));
        folders.push(Folder { dir, files: out.len()..out.len() + files.len(), additions, deletions });
        out.append(&mut files);
    }
    (out, folders)
}

/// Several patches' changes to one symbol, oldest first, as one change. Points at the latest.
fn merge(first: &SymbolChange, last: &SymbolChange) -> Option<SymbolChange> {
    let delta = match (first.delta, last.delta) {
        (Delta::Added, Delta::Removed) => return None,
        (Delta::Added, _) => Delta::Added,
        (_, Delta::Removed) => Delta::Removed,
        // Removed, then written again.
        (Delta::Removed, _) if first.old != last.new => Delta::Signature,
        (Delta::Removed, _) => Delta::Body,
        _ if first.old.is_some() && last.new.is_some() && first.old != last.new => Delta::Signature,
        _ => Delta::Body,
    };
    // Keep the label that says which one it is, if either needed it.
    let name = if first.name.len() > last.name.len() { &first.name } else { &last.name }.clone();
    Some(SymbolChange { name, delta, old: first.old.clone(), public: first.public || last.public, ..last.clone() })
}

/// A file as it was before its first patch and after its last.
struct Source {
    lang: Lang,
    old: Side,
    new: Side,
    was: Vec<Symbol>,
    now: Vec<Symbol>,
}

fn source(first: &Change, last: &Change) -> Option<Source> {
    let (lang, name) = supported(&last.file)?;
    if first.truncated || last.truncated {
        return None;
    }
    let (old, new, whole) = sides(&first.patch);
    let (new, whole) = if std::ptr::eq(first, last) { (new, whole) } else { let (_, new, also) = sides(&last.patch); (new, whole && also) };
    if !whole {
        return None;
    }
    let (old, new) = side(name, old).zip(side(name, new))?;
    let (was, now) = (symbols(&old, lang), symbols(&new, lang));
    Some(Source { lang, old, new, was, now })
}

/// The last line of the symbol declared on `line`, when the patch holds the whole file.
pub fn last_line(change: &Change, line: u32, old_side: bool) -> Option<u32> {
    let (lang, name) = supported(&change.file)?;
    let (old, new, whole) = sides(&change.patch);
    if !whole || change.truncated {
        return None;
    }
    let side = side(name, if old_side { old } else { new })?;
    let symbol = symbols(&side, lang).into_iter().find(|s| s.line == line)?;
    let above = side.text.get(..symbol.text.end)?.trim_end().bytes().filter(|b| *b == b'\n').count();
    Some(line.max(u32::try_from(above).ok()? + 1))
}

/// A name without what tells its repeats apart: `E::from` for `E::from (2)`.
fn bare(name: &str) -> &str {
    name.split_once(" (").map_or(name, |(name, _)| name)
}

/// What linking needs to know about an item.
struct Node {
    lang: Lang,
    /// Its full name, `Owner::name` in every language.
    name: String,
    /// What the scan of the whole file calls it.
    scanned: String,
    /// Before and after: whether other files can use it (Rust's `pub`), `None` when it isn't there.
    open: [Option<bool>; 2],
    uses: [Uses; 2],
    test: bool,
    doc: Option<String>,
}

impl Node {
    /// Whether it belongs to a type. Rust's `size::WIDE` belongs to a module.
    fn method(&self) -> bool {
        self.name.rsplit("::").nth(1).is_some_and(|owner| self.lang != Lang::Rust || owner.starts_with(|c: char| c.is_ascii_uppercase()))
    }
}

/// The names a symbol uses, before or after, each with the line of its first use (0 when a
/// partial patch can't say).
type Uses = HashMap<String, u32>;

/// The names `x` uses, by line of its file.
fn uses_of(x: &Symbol, side: &Side, lang: Lang) -> Uses {
    let start = side.code[..x.text.start].iter().filter(|b| **b == b'\n').count() as u32 + 1;
    let code = &side.code[x.text.clone()];
    let mut ends = code.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i).peekable();
    let mut line = start;
    let mut found: Vec<(String, usize)> = refs(code, lang).into_iter().collect();
    found.sort_unstable_by_key(|x| x.1);
    found.into_iter().map(|(name, at)| {
        while ends.next_if(|end| *end < at).is_some() {
            line += 1;
        }
        (name, line)
    }).collect()
}

/// `item` as its whole file shows it.
fn node(s: &Source, item: &Item, last: usize) -> Option<Node> {
    let c = &item.change;
    let full = c.name.replace('.', "::");
    // Without what tells namesakes apart, which the outline and this scan may do differently.
    let wanted = bare(&full).to_owned();
    let named = |list: &[Symbol]| list.iter().position(|x| x.name == full).or_else(|| list.iter().position(|x| x.name == wanted));
    // By line where the lines agree, else by name.
    let now = if c.old_side { None } else {
        s.now.iter().position(|x| item.patch == last && x.line == c.line).or_else(|| named(&s.now))
    }.map(|i| &s.now[i]);
    let was = if c.delta == Delta::Added { None } else {
        now.and_then(|n| {
            // A namesake added above shifts the numbers, so the same header counts first.
            s.was.iter().position(|x| bare(&x.name) == bare(&n.name) && x.sig == n.sig)
                .or_else(|| s.was.iter().position(|x| x.name == n.name))
        }).or_else(|| named(&s.was))
    }.map(|i| &s.was[i]);
    let known = now.or(was)?;
    let open = |x: Option<&Symbol>| x.map(|x| x.sig.starts_with("pub"));
    let uses = |x: Option<&Symbol>, side: &Side| x.map(|x| uses_of(x, side, s.lang)).unwrap_or_default();
    let doc = doc(known, if now.is_some() { &s.new } else { &s.old }, s.lang);
    // The outline names a Rust symbol's module too, and the scan a Go method's receiver.
    let name = if wanted.ends_with(&format!("::{}", known.name)) { wanted } else { known.name.clone() };
    Some(Node { lang: s.lang, name, scanned: known.name.clone(), open: [open(was), open(now)], uses: [uses(was, &s.old), uses(now, &s.new)], test: known.test, doc })
}

/// The first paragraph of the comment above `x`, or of a Python docstring.
fn doc(x: &Symbol, side: &Side, lang: Lang) -> Option<String> {
    const LIMIT: usize = 400;
    let mut words: Vec<&str> = Vec::new();
    if lang == Lang::Python {
        let body = side.text.get(x.head..x.text.end)?.trim_start_matches(':').trim_start();
        let quote = ["\"\"\"", "\'\'\'"].into_iter().find(|q| body.starts_with(q))?;
        let body = body[quote.len()..].split(quote).next()?;
        words.extend(body.trim().lines().map(str::trim).take_while(|l| !l.is_empty()));
    } else {
        let above = side.text.lines().take((x.line as usize).saturating_sub(1)).collect::<Vec<_>>();
        let notes = above.iter().rev().map(|l| l.trim())
            .skip_while(|l| l.starts_with("#[") || l.starts_with('@'))
            // Banners (`// ---- keys ----`) and other tools' notes aren't about the code below.
            .take_while(|l| (l.starts_with("//") || l.starts_with("/*") || l.starts_with('*') || l.ends_with("*/")) && !l.contains("---") && !l.contains("==="));
        let mut lines: Vec<&str> = notes.collect();
        lines.reverse();
        words.extend(lines.into_iter().map(|l| l.trim_end_matches("*/").trim_start_matches(['/', '*', '!']).trim())
            .skip_while(|l| l.is_empty()).take_while(|l| !l.is_empty() && !l.starts_with(['@', '#'])));
    }
    let text = words.join(" ");
    if text.chars().count() > LIMIT {
        return Some(text.chars().take(LIMIT).chain(['…']).collect());
    }
    (!text.is_empty()).then_some(text)
}

/// The same from patches that hold only the changed parts, as saved edits do: the names on each
/// symbol's own lines. A name counts as used before if the first patch that shows it had it
/// before, and after if the last one has it after.
fn nodes_from_parts<'a>(patches: impl Iterator<Item = &'a Change>, items: &[Item]) -> Option<Vec<Option<Node>>> {
    let mut lang = None;
    let mut uses: HashMap<String, HashMap<String, [bool; 2]>> = HashMap::new();
    let mut tests = HashSet::new();
    for patch in patches {
        let (l, name) = supported(&patch.file)?;
        lang = Some(l);
        let (code, found) = crate::symbols::patch_code(&patch.file, &patch.patch);
        tests.extend(found);
        for (symbol, sides) in code {
            let [before, after] = sides.map(|text| side(name, text).map(|s| refs(&s.code, l)).unwrap_or_default());
            let seen = uses.entry(symbol).or_default();
            for r in before.keys().chain(after.keys()) {
                let now = after.contains_key(r);
                seen.entry(r.clone()).and_modify(|x| x[1] = now).or_insert([before.contains_key(r), now]);
            }
        }
    }
    let lang = lang?;
    Some(items.iter().map(|item| {
        let c = &item.change;
        let key = crate::symbols::code_key(bare(&c.name), &c.of);
        let used = uses.get(&key);
        let names = |i: usize| used.into_iter().flatten().filter(|(_, x)| x[i]).map(|(r, _)| (r.clone(), 0)).collect();
        let open = |there: bool, sig: &Option<String>| there.then(|| sig.as_ref().map_or(c.public, |s| s.starts_with("pub")));
        Some(Node {
            lang,
            name: bare(&c.name).replace('.', "::"),
            scanned: String::new(),
            open: [open(c.delta != Delta::Added, &c.old), open(c.delta != Delta::Removed, &c.new)],
            uses: [names(0), names(1)],
            test: tests.contains(&key),
            doc: None,
        })
    }).collect())
}

#[cfg(test)]
pub fn build(changes: &[Change], symbols: &[Vec<SymbolChange>]) -> Map {
    build_in(changes, symbols, None)
}

/// Everything the Map shows. `symbols` runs parallel to `changes`. Runs on a worker.
pub fn build_in(changes: &[Change], symbols: &[Vec<SymbolChange>], root: Option<&std::path::Path>) -> Map {
    let mut order: Vec<&str> = Vec::new();
    let mut patches: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, c) in changes.iter().enumerate() {
        patches.entry(&c.file).or_insert_with(|| { order.push(&c.file); Vec::new() }).push(i);
    }
    let mut map = Map::default();
    let mut files = Vec::new();
    let mut nodes: Vec<Vec<Option<Node>>> = Vec::new();
    let mut others: Vec<Other> = Vec::new();
    let mut imported: HashMap<&str, HashSet<String>> = HashMap::new();
    let mut passed: HashMap<&str, HashSet<String>> = HashMap::new();
    for path in order {
        let at = &patches[path];
        let (first, last) = (at[0], at[at.len() - 1]);
        let status = match (changes[first].status, changes[last].status) {
            (Status::Added, x) if x != Status::Deleted => Status::Added,
            (_, x) => x,
        };
        let sum = |f: fn(&Change) -> u32| at.iter().map(|&i| f(&changes[i])).fold(0, u32::saturating_add);
        let (additions, deletions) = (sum(|c| c.additions), sum(|c| c.deletions));
        files.push(FileChange { patch: last, path: path.to_owned(), status, additions, deletions, card: None, partial: at.iter().any(|&i| changes[i].truncated) });
        // Name, trait, and for an overload its signature.
        let mut names: Vec<(&str, &str, &str)> = Vec::new();
        let mut seen: HashMap<(&str, &str, &str), (&SymbolChange, Item)> = HashMap::new();
        for (patch, c) in at.iter().flat_map(|&i| symbols.get(i).into_iter().flatten().map(move |c| (i, c))) {
            if c.kind == Kind::Module && matches!(c.name.as_str(), "tests" | "test") {
                continue; // Its functions are counted as tests.
            }
            let item = Item { patch, change: c.clone(), doc: None, unclear: false };
            let mut key = (c.plain_name(), c.of.as_str(), "");
            // Removing a signature other than the one just added is another overload going, not
            // the addition taken back.
            if c.delta == Delta::Removed
                && let Some(old) = c.old.as_deref()
                && seen.get(&key).is_some_and(|(first, last)| first.delta == Delta::Added && last.change.new.as_deref().is_some_and(|new| new != old))
            {
                key.2 = old;
            }
            seen.entry(key).and_modify(|x| x.1 = item.clone()).or_insert_with(|| { names.push(key); (c, item) });
        }
        let mut items: Vec<Item> = names.into_iter().filter_map(|n| {
            let (first, item) = seen.remove(&n)?;
            // One patch says it best: its delta sees more than the two signatures do.
            let change = if at.len() == 1 { item.change } else { merge(first, &item.change)? };
            Some(Item { patch: item.patch, change, doc: None, unclear: false })
        }).collect();
        // Patches that each showed only their own trait's method gave both the plain name.
        let mut shown: HashMap<String, usize> = HashMap::new();
        for item in &items {
            *shown.entry(item.change.plain_name().to_owned()).or_default() += 1;
        }
        let mut taken: HashSet<String> = HashSet::new();
        for c in items.iter_mut().map(|item| &mut item.change) {
            if shown[c.plain_name()] > 1 && !c.of.is_empty() && c.plain_name() == c.name {
                c.name = crate::symbols::code_key(&c.name, &c.of);
            }
            // Every row has its own name.
            let plain = c.name.clone();
            let mut n = 1;
            while !taken.insert(c.name.clone()) {
                n += 1;
                c.name = format!("{plain} ({n})");
            }
        }
        let whole = source(&changes[first], &changes[last]);
        let mut found: Vec<Option<Node>> = match &whole {
            Some(s) => items.iter().map(|item| node(s, item, last)).collect(),
            None => nodes_from_parts(at.iter().map(|&i| &changes[i]), &items).unwrap_or_default(),
        };
        found.resize_with(items.len(), || None);
        match &whole {
            // Everything else in the file as it is now, and its tests.
            Some(s) => {
                if s.lang == Lang::Script {
                    imported.insert(path, &imports(&s.old.code) | &imports(&s.new.code));
                    passed.insert(path, passed_on(path, &s.old).chain(passed_on(path, &s.new)).collect());
                }
                let on_cards: HashSet<&str> = items.iter().zip(&found).filter(|(_, n)| !n.as_ref().is_some_and(|n| n.test))
                    .map(|(item, n)| n.as_ref().map_or(item.change.name.as_str(), |n| &n.scanned)).collect();
                others.extend(s.now.iter().filter(|x| !on_cards.contains(x.name.as_str())).map(|x| Other {
                    patch: last, lang: s.lang, name: x.name.clone(), uses: uses_of(x, &s.new, s.lang), test: x.test, line: x.line,
                }));
            }
            None => others.extend(items.iter().zip(&found).filter_map(|(item, n)| {
                let n = n.as_ref().filter(|n| n.test && !item.change.old_side)?;
                Some(Other { patch: item.patch, lang: n.lang, name: n.name.clone(), uses: n.uses[1].clone(), test: true, line: item.change.line })
            })),
        }
        if items.is_empty() {
            map.other.push(path.to_owned());
            continue;
        }
        let total = items.len();
        let mut keep = found.iter().map(|n| !n.as_ref().is_some_and(|n| n.test)).collect::<Vec<_>>().into_iter();
        items.retain(|_| keep.next().unwrap_or(true));
        found.retain(|n| !n.as_ref().is_some_and(|n| n.test));
        let tests = total - items.len();
        for (item, n) in items.iter_mut().zip(&mut found) {
            item.doc = n.as_mut().and_then(|n| n.doc.take());
        }
        if let Some(f) = files.last_mut() {
            f.card = Some(map.cards.len());
        }
        map.cards.push(Card { patch: last, first, path: path.to_owned(), status, additions, deletions, items, tests });
        nodes.push(found);
    }
    (map.files, map.folders) = by_folder(files);
    let unclear;
    (map.edges, map.users, unclear) = links(changes, &map.cards, &nodes, &others, &imported, &passed);
    for (c, i) in unclear {
        map.cards[c].items[i].unclear = true;
    }
    for (c, card) in map.cards.iter().enumerate() {
        for (i, item) in card.items.iter().enumerate() {
            let change = &item.change;
            if change.breaking() && change.delta != Delta::Removed && let (Some(old), Some(new)) = (&change.old, &change.new) {
                map.words.insert((c, i), changed_words(old, new));
            }
        }
    }
    if let Some(root) = root {
        checkout::extend(&mut map, root, changes, &nodes, &passed);
    }
    map
}

/// Names and numbers whole, everything else a character at a time.
fn tokens(sig: &str) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut in_word = false;
    for (i, c) in sig.char_indices() {
        let word = c.is_alphanumeric() || c == '_';
        match out.last_mut() {
            Some(last) if word && in_word => last.end = i + c.len_utf8(),
            _ => out.push(i..i + c.len_utf8()),
        }
        in_word = word;
    }
    out
}

/// The parts of each signature the other doesn't have.
fn changed_words(old: &str, new: &str) -> [Vec<Range<usize>>; 2] {
    let (a, b) = (tokens(old), tokens(new));
    if a.len() * b.len() > 250_000 {
        let (a, b) = rune_kit::diff::word_diff(old, new);
        return [a.into_iter().collect(), b.into_iter().collect()];
    }
    // Longest common subsequence, from the end so the walk below goes forward.
    let mut best = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            best[i][j] = if old[a[i].clone()] == new[b[j].clone()] { best[i + 1][j + 1] + 1 } else { best[i + 1][j].max(best[i][j + 1]) };
        }
    }
    let mut out = [Vec::new(), Vec::new()];
    let mark = |ranges: &mut Vec<Range<usize>>, at: &Range<usize>| match ranges.last_mut() {
        Some(last) if last.end == at.start => last.end = at.end,
        _ => ranges.push(at.clone()),
    };
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && old[a[i].clone()] == new[b[j].clone()] {
            (i, j) = (i + 1, j + 1);
        } else if j == b.len() || (i < a.len() && best[i + 1][j] >= best[i][j + 1]) {
            mark(&mut out[0], &a[i]);
            i += 1;
        } else {
            mark(&mut out[1], &b[j]);
            j += 1;
        }
    }
    out
}

/// A symbol that isn't on a card, and what it uses now.
struct Other {
    patch: usize,
    lang: Lang,
    name: String,
    uses: Uses,
    test: bool,
    line: u32,
}

/// `design` for `src/design.py`.
fn stem(path: &str) -> &str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.split_once('.').map_or(name, |(stem, _)| stem)
}

/// `crates/a` for `crates/a/src/b.rs`: the crate a Rust file is in. Empty for other languages.
fn package(path: &str) -> &str {
    if !path.ends_with(".rs") {
        return "";
    }
    ["src", "benches", "tests", "examples"].iter()
        .filter_map(|dir| path.rfind(&format!("/{dir}/")))
        .min().map_or("", |at| &path[..at])
}

/// Methods strings, collections, iterators, files and processes already have.
const STD_METHODS: &[&str] = &[
    "all", "any", "append", "arg", "args", "as_bytes", "as_mut", "as_ref", "as_slice", "as_str", "chain", "clear", "close",
    "contains", "copy", "count", "drain", "end", "entry", "error", "extend", "fill", "filter", "find", "finish", "first", "flush",
    "fold", "insert", "is_empty", "iter", "join", "keys", "last", "lines", "load", "lock", "map", "max", "min", "open",
    "output", "path", "position", "read", "recv", "remove", "replace", "resize", "retain", "reverse",
    "send", "skip", "sort", "spawn", "split", "start", "status", "store", "sum", "swap", "take", "then", "to_owned", "to_string",
    "trim", "values", "wait", "write", "zip",
];

/// Names so common that a mention says little about which one is meant.
const COMMON: &[&str] = &["new", "default", "from", "into", "get", "set", "key", "run", "main", "len", "next", "push", "build", "parse", "clone", "name"];

/// The code a name is used in.
struct Place<'a> {
    path: &'a str,
    lang: Lang,
    /// The symbol it's in, for `Self::name`.
    name: &'a str,
    /// What its file imports, when that's known. A script without any shares its globals.
    imports: Option<&'a HashSet<String>>,
    /// The namespaces each file only passes on.
    passed: &'a HashMap<&'a str, HashSet<String>>,
}

/// Which changed symbol a name means.
enum Found {
    One(At),
    /// It could be any of these: the file's own, and the ones every file sees.
    Unclear(Vec<At>, Option<Rc<Pool>>),
    None,
}

/// The changed symbols other files see that one way of writing a name could mean.
struct Pool {
    /// Indexes into [`Named::list`].
    items: Vec<usize>,
    /// Already marked unclear, so a common name costs its namesakes once, not once per use.
    marked: Cell<bool>,
}

/// The changed symbols sharing one short name, grouped by what a use of it can tell apart, so a
/// name such as `new` in every file isn't compared with each of them at each use.
#[derive(Default)]
struct Named<'a> {
    list: Vec<(At, &'a Node)>,
    by_file: HashMap<String, Vec<usize>>,
    /// Methods, and the rest.
    methods: Vec<usize>,
    free: Vec<usize>,
    by_owner: HashMap<&'a str, Vec<usize>>,
    /// Those no type or module in their name owns, also by their file's module.
    loose: Vec<usize>,
    loose_by_module: HashMap<String, Vec<usize>>,
    /// The non-methods by their file's module, and by its letters and digits alone.
    free_by_module: HashMap<String, Vec<usize>>,
    free_by_plain: HashMap<String, Vec<usize>>,
    /// By side, the name as written, and the type `Self` stands for.
    pools: RefCell<HashMap<(usize, String, String), Rc<Pool>>>,
}

fn plain(name: &str) -> String {
    name.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect()
}

/// Whether other files see it at all.
fn exported(n: &Node, side: usize) -> bool {
    n.open[side].is_some_and(|open| open || n.lang != Lang::Rust)
}

/// Whether `r`, written in `owner`'s code, can mean `n` of the file at `home`.
fn answers(n: &Node, r: &str, owner: &str, home: &str, passed: &HashMap<&str, HashSet<String>>) -> bool {
    let method = n.method();
    if let Some((head, _)) = r.rsplit_once("::") {
        let wanted = if head == "Self" { owner } else { head };
        n.name.rsplit("::").nth(1).map_or_else(|| matches!(head, "crate" | "super" | "self") || module(home) == head, |o| o == wanted)
    } else if let Some((head, _)) = r.split_once('.') {
        // `x.name()` is a method. `design.name()` is the one in design.py, and `SessionBlob.name()`
        // the one in session/blob.ts.
        if head.is_empty() { method } else { !method && in_module(home, head, n.lang) && !passed.get(home).is_some_and(|p| p.contains(head)) }
    } else {
        n.lang == Lang::Go || !method
    }
}

impl<'a> Named<'a> {
    fn add(&mut self, at: At, n: &'a Node, home: &str) {
        let i = self.list.len();
        self.list.push((at, n));
        self.by_file.entry(home.to_owned()).or_default().push(i);
        match n.name.rsplit("::").nth(1) {
            Some(owner) => self.by_owner.entry(owner).or_default().push(i),
            None => {
                self.loose.push(i);
                self.loose_by_module.entry(module(home).to_owned()).or_default().push(i);
            }
        }
        if n.method() {
            self.methods.push(i);
        } else {
            self.free.push(i);
            self.free_by_module.entry(module(home).to_owned()).or_default().push(i);
            self.free_by_plain.entry(plain(module(home))).or_default().push(i);
        }
    }

    fn has_file(&self, path: &str) -> bool {
        self.by_file.contains_key(path)
    }

    fn pool(&self, r: &str, owner: &str, place: &Place, cards: &[Card], side: usize) -> Rc<Pool> {
        let owner = if r.starts_with("Self::") { owner } else { "" };
        let key = (side, r.to_owned(), owner.to_owned());
        if let Some(pool) = self.pools.borrow().get(&key) {
            return pool.clone();
        }
        let group = |map: &HashMap<String, Vec<usize>>, name: &str| map.get(name).cloned().unwrap_or_default();
        let mut maybe = if let Some((head, _)) = r.rsplit_once("::") {
            let mut out = self.by_owner.get(if head == "Self" { owner } else { head }).cloned().unwrap_or_default();
            out.extend(if matches!(head, "crate" | "super" | "self") { self.loose.clone() } else { group(&self.loose_by_module, head) });
            out
        } else if let Some((head, _)) = r.split_once('.') {
            if head.is_empty() {
                self.methods.clone()
            } else {
                let mut out = group(&self.free_by_module, head);
                if head.starts_with(|c: char| c.is_ascii_uppercase()) {
                    let head = plain(head);
                    for i in 0..=head.len() {
                        out.extend(group(&self.free_by_plain, &head[i..]));
                    }
                }
                out
            }
        } else if place.lang == Lang::Go {
            (0..self.list.len()).collect()
        } else {
            self.free.clone()
        };
        maybe.sort_unstable();
        maybe.dedup();
        maybe.retain(|&i| {
            let (at, n) = self.list[i];
            exported(n, side) && answers(n, r, owner, &cards[at.0].path, place.passed)
        });
        let pool = Rc::new(Pool { items: maybe, marked: Cell::new(false) });
        self.pools.borrow_mut().insert(key, pool.clone());
        pool
    }

    /// Every candidate in an unclear match, leaving out a pool already marked.
    fn unclear(&self, local: Vec<At>, pool: Option<Rc<Pool>>) -> impl Iterator<Item = At> {
        let shared = pool.filter(|p| !p.marked.replace(true)).map(|p| p.items.iter().map(|&i| self.list[i].0).collect::<Vec<_>>());
        local.into_iter().chain(shared.into_iter().flatten())
    }
}

/// Finds what `r`, a name from `uses`, means at `place`. `named` are the changed symbols with that
/// short name.
fn find(r: &str, uses: &Uses, place: &Place, named: &Named, cards: &[Card], side: usize) -> Found {
    let home = |at: At| cards[at.0].path.as_str();
    let (path, short) = (place.path, short_name(r));
    let owner = r.rsplit_once("::").map_or("", |(head, _)| place.name.rsplit("::").nth(1).unwrap_or(head));
    // The file's own, private ones too.
    let local: Vec<usize> = named.by_file.get(path).into_iter().flatten().copied().filter(|&i| {
        let n = named.list[i].1;
        n.open[side].is_some() && answers(n, r, owner, path, place.passed)
    }).collect();
    // The file's own comes before another file's.
    let own_first = !r.contains(['.', ':']) && place.lang != Lang::Go;
    let pool = if own_first && !local.is_empty() {
        None
    } else if own_first && place.imports.is_some_and(|i| !i.is_empty() && !i.contains(short)) {
        return Found::None;
    } else {
        Some(named.pool(r, owner, place, cards, side))
    };
    let count = local.len() + pool.as_ref().map_or(0, |p| p.items.len() - local.iter().filter(|&&i| exported(named.list[i].1, side)).count());
    let locals = || local.iter().map(|&i| named.list[i].0).collect();
    let only = match count {
        0 => return Found::None,
        1 => local.first().or_else(|| pool.as_ref()?.items.first()).map(|&i| named.list[i]),
        _ => None,
    };
    let Some((at, n)) = only else { return Found::Unclear(locals(), pool) };
    if r.starts_with('.') || place.lang == Lang::Go {
        // `text.as_str()` is far more often the standard one than a changed `Unit::as_str`, and
        // another crate's method is a coincidence, unless the caller also names the type.
        let method = r.starts_with('.');
        let everyday = COMMON.contains(&short) || method && (STD_METHODS.contains(&short) || package(path) != package(home(at)));
        let owner = n.name.rsplit("::").nth(1);
        if everyday && (COMMON.contains(&short) || !uses.keys().any(|r| Some(short_name(r)) == owner)) {
            return Found::Unclear(vec![at], None);
        }
    } else if !r.contains(['.', ':']) && COMMON.contains(&short) && home(at) != path {
        return Found::Unclear(vec![at], None);
    }
    Found::One(at)
}

/// The last part of `Type::name`, `module.name` or `name`.
fn short_name(name: &str) -> &str {
    name.rsplit(['.', ':']).next().unwrap_or(name)
}

/// The module a file is: `blob` for `session/blob.ts`, `session` for `session/index.ts`.
fn module(path: &str) -> &str {
    let name = stem(path);
    if !matches!(name, "mod" | "index" | "__init__") {
        return name;
    }
    path.rsplit(['/', '\\']).nth(1).unwrap_or(name)
}

/// Whether `head` is how code refers to the module at `path`.
fn in_module(path: &str, head: &str, lang: Lang) -> bool {
    let name = module(path);
    if head == name {
        return true;
    }
    // TypeScript namespaces go by a longer name: `SessionBlob` for `session/blob.ts`.
    lang == Lang::Script && head.starts_with(|c: char| c.is_ascii_uppercase()) && plain(head).ends_with(&plain(name))
}

/// The namespaces a script passes on from other modules: `Schema` in `export * as Schema from "pkg"`.
/// `export * as Blob from "./blob"` in blob.ts names the file itself.
fn passed_on(path: &str, side: &Side) -> impl Iterator<Item = String> {
    let own = module(path).to_owned();
    side.text.lines().filter_map(move |l| {
        let (name, from) = l.trim().strip_prefix("export * as ")?.split_once(" from ")?;
        let from = from.trim().trim_end_matches(';').trim_matches(['"', '\'']);
        (!from.starts_with('.') || module(from.trim_start_matches(['.', '/'])) != own).then(|| name.trim().to_owned())
    })
}

/// Who uses whom among the changed symbols, before and after, who else uses them now, and which
/// ones are mentioned by a name that can't settle it. `imported` holds each file's imports, and
/// `passed` the namespaces it only passes on.
fn links(changes: &[Change], cards: &[Card], nodes: &[Vec<Option<Node>>], others: &[Other], imported: &HashMap<&str, HashSet<String>>, passed: &HashMap<&str, HashSet<String>>) -> (Vec<Edge>, Vec<User>, BTreeSet<At>) {
    let all = || nodes.iter().enumerate().flat_map(|(c, items)| items.iter().enumerate().filter_map(move |(i, n)| Some(((c, i), n.as_ref()?))));
    let mut by_name: HashMap<(Lang, &str), Named> = HashMap::new();
    for (at, n) in all() {
        by_name.entry((n.lang, short_name(&n.name))).or_default().add(at, n, &cards[at.0].path);
    }
    // A symbol that couldn't be read has no known links.
    let mut unclear: BTreeSet<At> = nodes.iter().enumerate()
        .flat_map(|(c, items)| items.iter().enumerate().filter(|(_, n)| n.is_none()).map(move |(i, _)| (c, i))).collect();
    // What the code at a place uses, with the line of the first mention.
    let mut used = |path: &str, lang: Lang, name: &str, uses: &Uses, side: usize| -> BTreeMap<At, u32> {
        let place = Place { path, lang, name, imports: imported.get(path), passed };
        let mut out = BTreeMap::new();
        for (r, &line) in uses {
            let Some(named) = by_name.get(&(lang, short_name(r))) else { continue };
            match find(r, uses, &place, named, cards, side) {
                Found::One(to) => { out.entry(to).and_modify(|x: &mut u32| *x = line.min(*x)).or_insert(line); }
                Found::Unclear(local, pool) => unclear.extend(named.unclear(local, pool)),
                Found::None => {}
            }
        }
        out
    };
    let mut edges = Vec::new();
    for (from, n) in all() {
        let path = &cards[from.0].path;
        let [before, after] = [0, 1].map(|side| used(path, n.lang, &n.name, &n.uses[side], side));
        for &to in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
            if to == from {
                continue;
            }
            let (link, line) = match (before.get(&to), after.get(&to)) {
                (Some(_), Some(&at)) => (Link::Same, at),
                (None, Some(&at)) => (Link::Added, at),
                (Some(&at), None) => (Link::Removed, at),
                (None, None) => continue,
            };
            edges.push(Edge { from, to, link, line: (line > 0).then_some(line) });
        }
    }
    let users = others.iter().flat_map(|o| {
        used(&changes[o.patch].file, o.lang, &o.name, &o.uses, 1).into_iter()
            .map(|(to, line)| User { patch: o.patch, path: changes[o.patch].file.clone(), name: o.name.clone(), test: o.test, to, line: if line > 0 { line } else { o.line } })
    }).collect();
    (edges, users, unclear)
}

// ---------- reading declarations ----------

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Lang {
    Rust,
    Script,
    Python,
    Go,
}

struct Symbol {
    name: String,
    sig: String,
    line: u32,
    text: Range<usize>,
    /// Where its header ends and its body starts.
    head: usize,
    test: bool,
}

struct Side {
    text: String,
    code: Vec<u8>,
}

/// Both versions of a file, rebuilt from its patch, and whether the patch held all of it.
pub(crate) fn sides(patch: &str) -> (String, String, bool) {
    let (mut old, mut new) = (String::with_capacity(patch.len()), String::with_capacity(patch.len()));
    let mut hunks = 0;
    let mut previous = "";
    for line in patch.lines() {
        if line.starts_with("@@") {
            hunks += 1;
            let mut fields = line.split_whitespace().skip(1);
            for sign in ['-', '+'] {
                let start = fields.next().and_then(|v| v.strip_prefix(sign)).unwrap_or("");
                if hunks > 1 || !(start == "0,0" || start.split(',').next() == Some("1")) {
                    return (old, new, false);
                }
            }
            continue;
        }
        if hunks == 0 {
            continue;
        }
        if line.starts_with("\\ ") {
            if matches!(previous, "-" | " ") { old.pop(); }
            if matches!(previous, "+" | " ") { new.pop(); }
            previous = "";
            continue;
        }
        let (mark, rest) = line.split_at_checked(1).unwrap_or((" ", ""));
        previous = mark;
        if mark == " " || mark == "-" {
            old.push_str(rest);
            old.push('\n');
        }
        if mark == " " || mark == "+" {
            new.push_str(rest);
            new.push('\n');
        }
    }
    // OpenCode's recorded edits keep four lines after a change, so with that many the file may go on.
    let after = patch.lines().rev().take_while(|line| line.starts_with(' ')).count();
    (old, new, hunks == 1 && !(patch.starts_with("Index: ") && after >= 4))
}

/// `text` with comments and strings blanked, so braces and names in them don't count.
fn side(lang: &str, text: String) -> Option<Side> {
    // Rune caps both bytes and tokens. Comparing prefixes can invent removals.
    if text.len() > 128 * 1024 { return None; }
    let spans = Highlighter::builtin().highlight(Some(lang), &text);
    if spans.len() >= 32768 { return None; }
    let mut code = text.as_bytes().to_vec();
    for (range, paint) in spans.iter() {
        if matches!(paint, Paint::Kind(Syntax::Comment | Syntax::String | Syntax::Regex)) {
            for b in &mut code[range.clone()] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
            if !matches!(paint, Paint::Kind(Syntax::Comment)) && !range.is_empty() && code[range.start] != b'\n' {
                code[range.start] = b'~'; // A literal still ends a JS statement.
            }
        }
    }
    Some(Side { text, code })
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

fn word(code: &[u8], at: usize) -> &str {
    let end = code[at..].iter().position(|b| !is_word(*b)).map_or(code.len(), |n| at + n);
    std::str::from_utf8(&code[at..end]).unwrap_or("")
}

fn skip_space(code: &[u8], mut at: usize) -> usize {
    while at < code.len() && code[at].is_ascii_whitespace() {
        at += 1;
    }
    at
}

/// The index just past the bracket that closes the one at `open`.
fn close(code: &[u8], open: usize) -> usize {
    let mut depth = 0i32;
    for (i, b) in code.iter().enumerate().skip(open) {
        match b {
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => {
                depth -= 1;
                if depth <= 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
    }
    code.len()
}

fn last_byte(code: &[u8]) -> Option<u8> {
    code.iter().rev().find(|b| !b.is_ascii_whitespace()).copied()
}

fn ends_in_word(code: &[u8], words: &[&str]) -> bool {
    let code = code.trim_ascii_end();
    let start = code.iter().rposition(|b| !is_word(*b)).map_or(0, |i| i + 1);
    words.iter().any(|w| &code[start..] == w.as_bytes())
}

/// Where a declaration's header stops: at its body, its `;`, or the end of the line it completes.
/// `func` says it's a Go function's header, where `interface{}` and `struct{}` are only types.
fn header_end(code: &[u8], from: usize, lang: Lang, func: bool) -> (usize, bool) {
    let mut i = from;
    while i < code.len() {
        match code[i] {
            b'(' | b'[' => i = close(code, i),
            // `f(): { a: number } {` returns an object type.
            b'{' if lang == Lang::Script && last_byte(&code[..i]).is_some_and(|b| b":|&<,".contains(&b)) => i = close(code, i),
            b'{' if func && ends_in_word(&code[..i], &["interface", "struct"]) => i = close(code, i),
            b'{' => return (i, true),
            b';' => return (i, false),
            b'\n' | b')' if lang == Lang::Go => return (i, false),
            b':' if lang == Lang::Python => return (i, true),
            b'}' => return (i, false),
            _ => i += 1,
        }
    }
    (code.len(), false)
}

fn after_generics(code: &[u8], at: usize) -> usize {
    if code.get(at) != Some(&b'<') { return at; }
    let mut depth = 0;
    for i in at..code.len() {
        match code[i] {
            b'<' => depth += 1,
            b'>' if !matches!(code[i-1], b'-' | b'=') => {
                depth -= 1;
                if depth == 0 { return skip_space(code, i + 1); }
            }
            _ => {}
        }
    }
    at
}

// Ignore arrows in parameter types, callbacks and object methods.
fn statement(code: &[u8], start: usize) -> (usize, usize) {
    let mut i = start;
    let mut assign = None;
    let mut arrow = None;
    while i < code.len() {
        match code[i] {
            b'{' | b'(' | b'[' => { i = close(code, i); continue; }
            b';' | b'}' => break,
            b'\n' => {
                // An operator at either side of the line break carries the statement on. `=>` ends in
                // `>`, as types do.
                let prev = code[..i].iter().rposition(|b| !b.is_ascii_whitespace()).unwrap_or(0);
                let on = b"=,|&?:+-*<".contains(&code[prev]) || code[..=prev].ends_with(b"=>");
                let next = code.get(skip_space(code, i)).is_some_and(|b| b".?:|&+*=>".contains(b));
                if !on && !next { break; }
            }
            b'=' if code.get(i + 1) == Some(&b'>') => {
                if assign.is_some() && arrow.is_none() { arrow = Some(i); }
            }
            b'=' if assign.is_none() => assign = Some(i),
            _ => {}
        }
        i += 1;
    }
    (arrow.or(assign).unwrap_or(i), i)
}

fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn python_end(code: &[u8], start: usize, colon: usize) -> usize {
    let line_start = code[..start].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let indent = code[line_start..].iter().take_while(|b| **b == b' ' || **b == b'\t').count();
    let mut at = code[colon..].iter().position(|b| *b == b'\n').map_or(code.len(), |n| colon + n + 1);
    while at < code.len() {
        let end = code[at..].iter().position(|b| *b == b'\n').map_or(code.len(), |n| at + n + 1);
        let line = &code[at..end];
        let lead = line.iter().take_while(|b| **b == b' ' || **b == b'\t').count();
        if line.iter().any(|b| !b.is_ascii_whitespace()) && lead <= indent {
            return at;
        }
        at = end;
    }
    code.len()
}

/// The names `code` uses, and where each comes first.
fn refs(code: &[u8], lang: Lang) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    let bound = if lang == Lang::Script { bound_names(code) } else { HashSet::new() };
    let mut i = 0;
    while i < code.len() {
        if !is_word(code[i]) {
            i += 1;
            continue;
        }
        let w = word(code, i);
        let at = i;
        i += w.len().max(1);
        if w.is_empty() || w.as_bytes()[0].is_ascii_digit() {
            continue;
        }
        let tail = &code[skip_space(code, i)..];
        let head = |end: usize| {
            let start = code[..end].iter().rposition(|b| !is_word(*b)).map_or(0, |n| n + 1);
            std::str::from_utf8(&code[start..end]).ok().filter(|h| !h.is_empty())
        };
        // `Type::name` and `module::name`, called or passed along.
        if at > 1 && &code[at - 2..at] == b"::" {
            if let Some(head) = head(at - 2) {
                out.entry(format!("{head}::{w}")).or_insert(at);
            }
            continue;
        }
        let before = code[..at].iter().rposition(|b| !b.is_ascii_whitespace());
        let last = before.map(|b| code[b]);
        let callable = tail.starts_with(b"(") || tail.starts_with(b"::<");
        // `s` and `T` are variables and type parameters, unless they're called.
        if !callable && w.len() < 3 && !(w.len() == 2 && w.as_bytes()[0].is_ascii_uppercase()) {
            continue;
        }
        if lang == Lang::Rust && w.as_bytes()[0].is_ascii_lowercase() && !callable {
            // `map(parse_msg)` passes a function; plainer words there are nearly always variables.
            let passed = matches!(last, Some(b'(' | b',')) && matches!(tail.first(), Some(b')' | b','));
            if !passed || !w.contains('_') {
                continue;
            }
        }
        let spread = before.is_some_and(|b| code[..=b].ends_with(b"..."));
        if let Some(dot) = before.filter(|&b| code[b] == b'.' && lang != Lang::Go && !spread) {
            out.entry(format!(".{w}")).or_insert(at);
            if let Some(head) = head(dot).filter(|_| lang != Lang::Rust) {
                out.entry(format!("{head}.{w}")).or_insert(at); // `module.function`
            }
            continue;
        }
        // `{ text: … }` names a field.
        let key = lang == Lang::Script && (tail.starts_with(b"?:") || tail.starts_with(b":")) && last != Some(b'?');
        if !key && !bound.contains(w) {
            out.entry(w.to_owned()).or_insert(at);
        }
    }
    out
}

/// The variables and parameters a piece of JavaScript or TypeScript makes for itself.
fn bound_names(code: &[u8]) -> HashSet<&str> {
    let mut out = HashSet::new();
    let bind_all = |out: &mut HashSet<_>, open: usize, end: usize| {
        let mut i = open;
        while i < end {
            if !is_word(code[i]) {
                i += 1;
                continue;
            }
            let w = word(code, i);
            let last = code[..i].iter().rposition(|b| !b.is_ascii_whitespace()).map(|b| code[b]);
            if matches!(last, Some(b'(' | b',' | b'{' | b'[' | b'.')) {
                out.insert(w);
            }
            i += w.len().max(1);
        }
    };
    let mut i = 0;
    while i < code.len() {
        if code[i] == b'(' {
            let end = close(code, i).min(code.len());
            let after = &code[skip_space(code, end)..];
            // `function name(`, `function* (` or `function name<T>(`.
            let line = code[..i].iter().rposition(|b| matches!(b, b'\n' | b'(' | b'{' | b'}' | b';' | b'=' | b',')).map_or(0, |n| n + 1);
            let function = code[line..i].windows(8).any(|w| w == b"function");
            // `(a, b) =>` or `(a: A): B =>`
            let typed = after.starts_with(b":") && after.iter().take_while(|b| !matches!(b, b'\n' | b';')).collect::<Vec<_>>().windows(2).any(|w| *w[0] == b'=' && *w[1] == b'>');
            if function || typed || after.starts_with(b"=>") {
                bind_all(&mut out, i, end);
            }
            i += 1;
            continue;
        }
        if !is_word(code[i]) {
            i += 1;
            continue;
        }
        let w = word(code, i);
        let next = skip_space(code, i + w.len().max(1));
        if matches!(w, "const" | "let" | "var") {
            if matches!(code.get(next), Some(b'{' | b'[')) {
                bind_all(&mut out, next, close(code, next).min(code.len()));
            } else if code.get(next).is_some_and(|b| is_word(*b)) {
                out.insert(word(code, next));
            }
        } else if code[next.min(code.len())..].starts_with(b"=>") {
            out.insert(w);
        }
        i += w.len().max(1);
    }
    out
}

/// The names a JavaScript or TypeScript file imports.
fn imports(code: &[u8]) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut i = 0;
    while i < code.len() {
        if !is_word(code[i]) {
            i += 1;
            continue;
        }
        let w = word(code, i);
        i += w.len().max(1);
        if w != "import" {
            continue;
        }
        while i < code.len() && !matches!(code[i], b';' | b'(' | b'"' | b'\'') {
            if !is_word(code[i]) {
                i += 1;
                continue;
            }
            let w = word(code, i);
            i += w.len().max(1);
            if w == "from" {
                break;
            }
            out.insert(w.to_owned());
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn scan(s: &Side, lang: Lang, range: Range<usize>, owner: &str, test: bool, starts: &[usize], out: &mut Vec<Symbol>, depth: usize) {
    if depth > 32 { return; }
    let code = &s.code[..range.end];
    let mut i = range.start;
    // Attributes seen since the last declaration, for `#[test]` and `#[cfg(test)]`.
    let mut marked_test = false;
    while i < range.end {
        if code[i] == b'@' && matches!(lang, Lang::Script | Lang::Python) {
            while i < range.end && code[i] != b'\n' {
                i = if code[i] == b'(' { close(code, i) } else { i + 1 };
            }
            continue;
        }
        if code[i] == b'#' && lang == Lang::Rust {
            let open = skip_space(code, i + 1);
            if code.get(open) == Some(&b'[') {
                let end = close(code, open);
                marked_test |= s.text.get(i..end).is_some_and(|a| a.contains("test"));
                i = end;
                continue;
            }
        }
        if matches!(code[i], b'{' | b'(' | b'[') {
            i = close(code, i);
            continue;
        }
        if !is_word(code[i]) {
            i += 1;
            continue;
        }
        let w = word(code, i);
        let start = i;
        let after = i + w.len().max(1);
        let mut name_at = skip_space(code, after);
        if lang == Lang::Rust && w == "static" && word(code, name_at) == "mut" {
            name_at = skip_space(code, name_at + 3);
        }
        if lang == Lang::Go && w == "type" && code.get(name_at) == Some(&b'(') {
            let stop = close(code, name_at);
            i = skip_space(code, name_at + 1);
            while i < stop && is_word(code[i]) {
                let base = word(code, i);
                let (end, body) = header_end(code, i, lang, false);
                let last = if body { close(code, end) } else { end };
                push(s, owner, base, i, end, last, test, starts, out);
                i = skip_space(code, last + usize::from(code.get(last) == Some(&b';')));
            }
            i = stop;
            continue;
        }
        if lang == Lang::Script && w == "import" && word(code, name_at) == "type" {
            i = name_at + 4;
            continue;
        }
        let container = match lang {
            Lang::Rust => matches!(w, "impl" | "trait" | "mod"),
            Lang::Script => matches!(w, "class" | "namespace"),
            Lang::Python => w == "class",
            Lang::Go => false,
        };
        let field = lang == Lang::Script && !owner.is_empty() && matches!(code.get(name_at), Some(b'=' | b':'));
        let value = field || (lang == Lang::Script && matches!(w, "const" | "let") && owner.is_empty());
        let leaf = value
            || match lang {
                Lang::Rust => matches!(w, "fn" | "struct" | "enum" | "type" | "const" | "static") && word(code, name_at) != "fn",
                Lang::Script => matches!(w, "function" | "interface" | "type" | "enum"),
                Lang::Python => w == "def",
                Lang::Go => matches!(w, "func" | "type"),
            };
        // A class method has no keyword: `name(...) {` directly in the class body.
        let method = lang == Lang::Script && !owner.is_empty() && !leaf
            && code.get(after_generics(code, name_at)) == Some(&b'(');
        if !(container || leaf || method) {
            i = after;
            continue;
        }
        if value || (lang == Lang::Script && w == "type") {
            let base = if field { w } else { word(code, name_at) };
            let (cut, stop) = statement(code, name_at);
            if !base.is_empty() {
                push(s, owner, base, start, if value { cut } else { stop }, stop, test, starts, out);
            }
            i = stop;
            continue;
        }
        let (end, body) = header_end(code, after, lang, lang == Lang::Go && w == "func");
        let base = match (lang, w) {
            (Lang::Rust, "impl") => {
                let at = after_generics(&code[..end], name_at.min(end));
                let header = squeeze(std::str::from_utf8(&code[at..end]).unwrap_or(""));
                let target = header.split(" where ").next().unwrap_or("").rsplit(" for ").next().unwrap_or("");
                target.split(['<', ' ']).next().unwrap_or("").to_owned()
            }
            (Lang::Go, "func") if code.get(name_at) == Some(&b'(') => {
                let recv_end = close(code, name_at);
                let recv = std::str::from_utf8(&code[name_at..recv_end]).unwrap_or("");
                let recv = recv.split('[').next().unwrap_or("").trim_matches(['(', ')']).rsplit([' ', '*']).next().unwrap_or("");
                format!("{recv}::{}", word(code, skip_space(code, recv_end)))
            }
            _ if method => w.to_owned(),
            _ => word(code, if code.get(name_at) == Some(&b'*') { skip_space(code, name_at + 1) } else { name_at }).to_owned(),
        };
        if base.is_empty() || (lang == Lang::Script && w == "class" && base == "extends") {
            i = after;
            continue;
        }
        let stop = match (body, lang) {
            (true, Lang::Python) => python_end(code, start, end),
            (true, _) => close(code, end),
            _ => end,
        };
        // Go's tests take a `*testing.T`; `TestConnection()` is an ordinary function.
        let go_test = || base.starts_with("Test") && s.text.get(start..end).is_some_and(|sig| sig.contains("testing."));
        let is_test = test || marked_test || (lang == Lang::Python && base.starts_with("test_")) || (lang == Lang::Go && go_test());
        if container && body {
            let inner = if owner.is_empty() || (lang == Lang::Rust && w == "impl") { base } else { format!("{owner}::{base}") };
            let from = end + 1;
            let before = out.len();
            let until = if lang != Lang::Python && code[stop - 1] == b'}' { stop - 1 } else { stop };
            scan(s, lang, from..until, if w == "mod" { "" } else { &inner }, is_test, starts, out, depth + 1);
            // A class with no methods (or a trait) still shows as itself.
            if w != "impl" && w != "mod" && (out.len() == before || matches!(w, "class" | "trait")) {
                push(s, "", &inner, start, end, end, is_test, starts, out);
            }
        } else if leaf || method {
            let sig = if lang == Lang::Rust && matches!(w, "static" | "const") {
                code[start..end].iter().position(|b| *b == b'=').map_or(end, |n| start + n)
            } else { end };
            push(s, owner, &base, start, sig, stop, is_test, starts, out);
        }
        marked_test = false;
        i = stop.max(after);
    }
}

#[allow(clippy::too_many_arguments)]
fn push(s: &Side, owner: &str, base: &str, start: usize, sig_end: usize, stop: usize, test: bool, starts: &[usize], out: &mut Vec<Symbol>) {
    // Modifiers (`pub`, `export async`) sit before the keyword on the same line.
    let line_start = s.code[..start].iter().rposition(|b| matches!(b, b'\n' | b'{' | b'}' | b';')).map_or(0, |i| i + 1);
    let from = skip_space(&s.code, line_start).min(start);
    let line = starts.partition_point(|x| *x <= from);
    out.push(Symbol {
        name: if owner.is_empty() { base.to_owned() } else { format!("{owner}::{base}") },
        sig: squeeze(s.text.get(from..sig_end).unwrap_or("")),
        line: line as u32,
        text: start..stop,
        head: sig_end,
        test,
    });
}

fn symbols(s: &Side, lang: Lang) -> Vec<Symbol> {
    let starts: Vec<usize> = std::iter::once(0).chain(s.code.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i + 1)).collect();
    let mut out = Vec::new();
    scan(s, lang, 0..s.code.len(), "", false, &starts, &mut out, 0);
    // `#[cfg]` twins and overloads share a name; number them so each compares with its own.
    let mut seen: HashMap<String, u32> = HashMap::new();
    for x in &mut out {
        let n = seen.entry(x.name.clone()).or_default();
        *n += 1;
        if *n > 1 {
            x.name = format!("{} ({n})", x.name);
        }
    }
    out
}

fn supported(path: &str) -> Option<(Lang, &'static str)> {
    let name = lang_for_path(path)?;
    let lang = match path.rsplit('.').next()? {
        "rs" => Lang::Rust,
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts" => Lang::Script,
        "py" | "pyi" => Lang::Python,
        "go" => Lang::Go,
        _ => return None,
    };
    Some((lang, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(file: &str, patch: &str) -> Change {
        Change { file: file.into(), patch: patch.into(), additions: 0, deletions: 0, status: Status::Modified, truncated: false }
    }

    fn mapped(changes: &[Change]) -> Map {
        let symbols: Vec<_> = changes.iter().map(|c| crate::symbols::changed_symbols(&c.file, &c.patch)).collect();
        build(changes, &symbols)
    }

    /// `(user, used, link)` by name.
    fn uses(map: &Map) -> Vec<(&str, &str, Link)> {
        let name = |(c, i): (usize, usize)| map.cards[c].items[i].change.name.as_str();
        map.edges.iter().map(|e| (name(e.from), name(e.to), e.link)).collect()
    }

    fn declarations(file: &str, text: &str) -> Vec<(String, u32)> {
        let (lang, name) = supported(file).unwrap();
        symbols(&side(name, text.into()).unwrap(), lang).into_iter().map(|x| (x.name, x.line)).collect()
    }

    #[test]
    fn only_the_words_that_differ_are_marked() {
        let (old, new) = ("pub fn next(&mut self) -> Duration", "pub fn next(&mut self, roll: f32) -> Option<Duration>");
        let [a, b] = changed_words(old, new);
        assert!(a.is_empty(), "{a:?}");
        assert_eq!(b.iter().map(|r| &new[r.clone()]).collect::<String>(), ", roll: f32Option<>");
        let [a, b] = changed_words("fn load(id: u32)", "fn load(id: u64)");
        assert_eq!([a, b].concat(), [12..15, 12..15], "a type's whole name, not its digits");
        changed_words("fn é(ü: u8)", "fn è(ü: u16)"); // cuts between characters
    }

    #[test]
    fn a_symbol_ends_where_its_body_does() {
        let patch = "@@ -1,4 +1,7 @@\n pub fn a() {\n-    old(\"}\");\n+    // }\n+    if x {\n+        new();\n+    }\n }\n fn b() {}\n";
        let c = change("a.rs", patch);
        assert_eq!((last_line(&c, 1, false), last_line(&c, 1, true), last_line(&c, 7, false)), (Some(6), Some(3), Some(7)));
        assert_eq!(last_line(&c, 3, false), None, "nothing is declared there");
        assert_eq!(last_line(&change("a.rs", &patch.replace("-1,4 +1,7", "-9,4 +9,7")), 9, false), None, "part of a file");
        let py = change("a.py", "@@ -0,0 +1,5 @@\n+def a():\n+    pass\n+\n+def b():\n+    pass\n");
        assert_eq!(last_line(&py, 1, false), Some(2), "without the blank line after it");
    }

    #[test]
    fn script_imports_and_strings() {
        let got = declarations("a.ts", "import type Foo from './foo'\nexport const hello = 'hi'\nexport function next() {}");
        assert_eq!(got, [("hello".into(), 2), ("next".into(), 3)]);
    }

    #[test]
    fn patch_endings() {
        let (a,b,whole) = sides("@@ -1 +1 @@\r\n-old\r\n\\ No newline at end of file\r\n+new\r\n");
        assert_eq!((a.as_str(), b.as_str(), whole), ("old", "new\n", true));
    }

    #[test]
    fn rust_headers_and_literals() {
        let got = declarations("a.rs", "macro_rules! m { () => { fn fake() {} } }\n\
            impl<'a, T: Into<Vec<u8>> + Send> Trait for Boxed<'a, T> where T: for<'b> Fn(&'b str) {\n\
            fn café(&self) { let x = '{'; }\n}\ntrait Read { fn read(&self); }\nstatic mut COUNT: usize = 1;");
        assert_eq!(got, [("Boxed::café".into(), 3), ("Read::read".into(), 5), ("Read".into(), 5), ("COUNT".into(), 6)]);
        assert_eq!(declarations("a.rs", "impl<T: Into<Vec<u8>> + Send> Holder<T> { fn run() {} }"), [("Holder::run".into(), 1)]);
    }

    #[test]
    fn script_headers() {
        let got = declarations("a.tsx", "import type { A } from './a'\nexport type Alias = string\n\
            export default class Foo {\n @log()\n send<T>(x = {}) { return /}/.test(x) }\n\
            run = (a = {}) => <div>{a}</div>\n café() {}\n}\nfunction pick(a: string): string;\nfunction pick(a: any) {return a}");
        assert_eq!(got, [("Alias".into(), 2), ("Foo::send".into(), 5), ("Foo::run".into(), 6),
            ("Foo::café".into(), 7), ("Foo".into(), 3), ("pick".into(), 9), ("pick (2)".into(), 10)]);
    }

    #[test]
    fn go_types() {
        let got = declarations("a.go", "type (\n Node[T any] struct { next *Node[T] }\n Key string\n)\nfunc (n *Node[T]) Get() T { panic(0) }\ntype ID int\nfunc Last() {}");
        assert_eq!(got, [("Node".into(),2), ("Key".into(),3), ("Node::Get".into(),5), ("ID".into(),6), ("Last".into(),7)]);
    }

    #[test]
    fn callbacks_and_unrelated_private_methods_do_not_link() {
        let map = mapped(&[change("a.rs", "@@ -0,0 +1,2 @@\n+impl State { pub fn on_event(&self) {} fn insert(&self) {} }\n+fn lines() {}\n"),
            change("b.rs", "@@ -0,0 +1 @@\n+fn reader(on_event: impl Fn()) { on_event(); seen.insert(1); text.lines(); }\n")]);
        assert!(map.edges.is_empty());
    }

    #[test]
    fn anonymous_class_and_deep_nesting() {
        assert!(declarations("a.ts", "export default class extends Base { method() {} }").is_empty());
        let deep = format!("{}fn inner() {{}}{}", "mod x {".repeat(100), "}".repeat(100));
        assert!(declarations("a.rs", &deep).is_empty());
    }

    #[test]
    fn fields_and_removed_targets_are_not_calls() {
        let map = mapped(&[change("a.rs", "@@ -1 +1,3 @@\n-fn now_ms() {}\n+struct State { session: String }\n+fn session() {}\n+fn caller() { now_ms(); }\n")]);
        assert!(map.edges.is_empty());
    }

    #[test]
    fn class_overloads_and_typed_fields() {
        let got = declarations("a.ts", "class Foo {\n send(x: string): number;\n send(x: any) {return 1}\n run: (x: string) => void = x => {send(x)}\n}");
        assert_eq!(got, [("Foo::send".into(),2), ("Foo::send (2)".into(),3), ("Foo::run".into(),4), ("Foo".into(),1)]);
    }

    #[test]
    fn no_invented_type_import_or_anonymous_function() {
        assert!(declarations("a.ts", "export default function () { const fake = 123; }").is_empty());
        assert!(declarations("a.ts", "export type { Foo } from './foo'").is_empty());
    }

    #[test]
    fn ambiguous_names_and_wrong_receivers_do_not_link() {
        let map = mapped(&[change("a.rs", "@@ -0,0 +1,3 @@\n+fn helper() {}\n+impl Other { fn pause() {} }\n+fn caller() { Thing::pause(); helper(); }\n"),
            change("b.rs", "@@ -0,0 +1 @@\n+fn helper() {}\n"),
            change("c.rs", "@@ -0,0 +1 @@\n+fn far() { helper(); }\n")]);
        assert_eq!(uses(&map), [("caller", "helper", Link::Added)], "the one in its own file");
        assert_eq!(map.edges[0].to.0, 0);
    }

    #[test]
    fn a_repeated_name_links_from_the_declaration_that_changed() {
        let was = " impl From<X> for E {\n     fn from(v: X) -> E { E }\n }\n";
        let map = mapped(&[change("a.rs", &format!("@@ -1,3 +1,7 @@\n+fn wrap() {{}}\n+impl From<Y> for E {{\n+    fn from(v: Y) -> E {{ wrap() }}\n+}}\n{was}"))]);
        assert_eq!(uses(&map), [("E::from (From<Y>)", "wrap", Link::Added)]);
    }

    #[test]
    fn patches_that_each_show_one_trait_keep_both_methods() {
        let added = change("a.rs", "@@ -20,0 +21,3 @@\n+impl From<Y> for E {\n+    fn from(v: Y) -> E { E }\n+}\n");
        let removed = change("a.rs", "@@ -1,3 +0,0 @@\n-impl From<X> for E {\n-    fn from(v: X) -> E { E }\n-}\n");
        let map = mapped(&[added, removed]);
        // `E` is the outline's row for the `impl` lines themselves.
        let got: Vec<_> = map.cards[0].items.iter().filter(|i| i.change.name != "E").map(|i| (i.change.name.as_str(), i.change.delta)).collect();
        assert_eq!(got, [("E::from (From<Y>)", Delta::Added), ("E::from (From<X>)", Delta::Removed)]);
    }

    #[test]
    fn removing_one_overload_does_not_take_back_another() {
        let added = change("a.ts", "@@ -20,0 +21 @@\n+export function parse(x: boolean): void;\n");
        let removed = change("a.ts", "@@ -1 +0,0 @@\n-export function parse(x: string): void;\n");
        let map = mapped(&[added.clone(), removed]);
        let got: Vec<_> = map.cards[0].items.iter().map(|i| (i.change.name.as_str(), i.change.delta)).collect();
        assert_eq!(got, [("parse", Delta::Added), ("parse (2)", Delta::Removed)]);
        let undone = change("a.ts", "@@ -21 +20,0 @@\n-export function parse(x: boolean): void;\n");
        assert!(mapped(&[added, undone]).cards.is_empty());
    }

    #[test]
    fn links_say_which_uses_are_new_dropped_or_kept() {
        let map = mapped(&[
            change("a.rs", "--- a/a.rs\n+++ b/a.rs\n@@ -1,9 +1,10 @@\n pub struct Wait {\n     base: u32,\n+    jitter: f32,\n }\n impl Wait {\n-    pub fn pause(&self) -> u32 { self.base }\n+    pub fn pause(&self, roll: f32) -> u32 { self.base }\n     // fn ghost() {}\n     pub fn same(&self) -> &str { \"fn fake() {\" }\n }\n-pub fn gone() {}\n"),
            change("b.rs", "--- a/b.rs\n+++ b/b.rs\n@@ -1,3 +1,3 @@\n fn send(w: &Wait) {\n-    gone();\n+    w.pause(0.5);\n }\n"),
        ]);
        let mut got: Vec<_> = uses(&map).into_iter().filter(|u| u.0 == "send").collect();
        got.sort_by_key(|u| u.1);
        assert_eq!(got, [("send", "Wait", Link::Same), ("send", "Wait::pause", Link::Added), ("send", "gone", Link::Removed)]);
        assert_eq!(map.neighbours(0), BTreeSet::from([1]));
    }

    #[test]
    fn links_join_the_outline_in_every_language_the_scanner_reads() {
        let map = mapped(&[
            change("a.ts", "@@ -1,5 +1,5 @@\n export class Client {\n   send(url: string) {\n-    return 1\n+    return wait(3)\n   }\n }\n"),
            change("b.ts", "@@ -1 +1 @@\n-export const wait = (ms: number) => ms\n+export const wait = (ms: number) => ms * 2\n"),
            change("a.py", "@@ -1,5 +1,5 @@\n class A:\n     def one(self):\n-        return 1\n+        return helper()\n def helper():\n-    return 2\n+    return 3\n"),
            change("a.go", "@@ -1,6 +1,6 @@\n func (c *Conn) Dial(url string) error {\n-\treturn nil\n+\treturn open(url)\n }\n func open(url string) error {\n-\treturn nil\n+\treturn errBad\n }\n"),
        ]);
        assert_eq!(uses(&map), [("Client.send", "wait", Link::Added), ("A.one", "helper", Link::Added), ("Conn.Dial", "open", Link::Added)]);
    }

    #[test]
    fn saved_edits_link_from_the_lines_they_show() {
        let target = change("b.rs", "@@ -80 +80 @@ impl Gate {\n-pub fn open_gate() {}\n+pub fn open_gate(x: u8) {}\n");
        let map = mapped(&[
            change("a.rs", "@@ -40,3 +40,3 @@\n fn caller() {\n-    wait();\n+    open_gate(1); // not old_gate()\n }\n"),
            target.clone(),
            change("c.rs", "@@ -9,2 +9,2 @@\n fn keeper() {\n-    open_gate();\n+    open_gate(2);\n@@ -30,2 +30 @@\n fn leaver() {\n-    open_gate();\n"),
            // Added in one edit and taken back in the next: no use left.
            change("d.rs", "@@ -5,2 +5,3 @@\n fn brief() {\n+    open_gate(3);\n     x();\n"),
            change("d.rs", "@@ -5,3 +5,2 @@\n fn brief() {\n-    open_gate(3);\n     x();\n"),
        ]);
        assert_eq!(uses(&map), [("caller", "open_gate", Link::Added), ("keeper", "open_gate", Link::Same), ("leaver", "open_gate", Link::Removed)]);
        let cut = Change { truncated: true, ..change("a.rs", "@@ -0,0 +1 @@\n+fn caller() { open_gate(); }\n") };
        assert_eq!(uses(&mapped(&[cut, target])), [("caller", "open_gate", Link::Added)]);
    }

    #[test]
    fn links_stay_in_one_language_and_dots_mean_something() {
        let map = mapped(&[
            change("design.py", "@@ -0,0 +1,2 @@\n+def label(x): pass\n+def write_out(x): pass\n"),
            change("ui.rs", "@@ -0,0 +1 @@\n+fn button() { label(1); }\n"),
            change("save.py", "@@ -0,0 +1,6 @@\n+def wrong(f):\n+    f.write_out(1)\n+def right(x):\n+    design.write_out(x)\n+def plain(x):\n+    label(x)\n"),
        ]);
        assert_eq!(uses(&map), [("right", "write_out", Link::Added), ("plain", "label", Link::Added)]);
    }

    #[test]
    fn everyday_methods_and_other_crates_need_the_type_named() {
        let map = mapped(&[
            change("a/src/unit.rs", "@@ -0,0 +1,5 @@\n+pub struct Unit;\n+impl Unit {\n+    pub fn as_str(&self) {}\n+    pub fn tally(&self) {}\n+}\n"),
            change("a/src/near.rs", "@@ -0,0 +1,3 @@\n+fn plain(s: String) { s.as_str(); }\n+fn typed(u: Unit) { u.as_str(); }\n+fn close_by(x: X) { x.unit.tally(); }\n"),
            change("b/src/far.rs", "@@ -0,0 +1,2 @@\n+fn stranger(x: X) { x.tally(); }\n+fn friend(u: &a::Unit) { u.tally(); }\n"),
        ]);
        let mut got: Vec<_> = uses(&map).into_iter().filter(|u| u.1.contains("::")).map(|u| (u.0, u.1)).collect();
        got.sort();
        assert_eq!(got, [("close_by", "Unit::tally"), ("friend", "Unit::tally"), ("typed", "Unit::as_str")]);
    }

    #[test]
    fn saved_edits_count_tests_too() {
        let map = mapped(&[change("a.rs", "@@ -40,0 +40,7 @@\n+pub fn shipped() {}\n+mod tests {\n+    #[test]\n+    fn it_ships() {\n+        shipped();\n+    }\n"),
            change("b.py", "@@ -9,0 +9,2 @@\n+def test_it():\n+    pass\n")]);
        let names: Vec<_> = map.cards[0].items.iter().map(|i| i.change.name.as_str()).collect();
        assert_eq!((names, map.cards[0].tests, map.cards[1].tests), (vec!["shipped"], 1, 1));
    }

    #[test]
    fn unchanged_functions_and_tests_that_use_a_change_are_kept_with_their_line() {
        let map = mapped(&[
            change("a.rs", "@@ -1,12 +1,12 @@\n /// Waits, then\n /// tries again.\n ///\n /// More.\n #[inline]\n-pub fn retry() {}\n+pub fn retry(n: u8) {}\n fn near() {\n     let x = 1;\n     retry(x);\n }\n #[test]\n fn it_retries() { retry(2); }\n"),
            // Only an import changed, so this file has no card.
            change("b.rs", "@@ -1,3 +1,3 @@\n-use a::old;\n+use a::retry;\n \n fn far() { retry(3); }\n"),
        ]);
        assert_eq!(map.cards[0].items[0].doc.as_deref(), Some("Waits, then tries again."));
        let got: Vec<_> = map.users.iter().map(|u| (u.patch, u.name.as_str(), u.test, u.line, u.to)).collect();
        assert_eq!(got, [(0, "near", false, 9, (0, 0)), (0, "it_retries", true, 12, (0, 0)), (1, "far", false, 3, (0, 0))]);
        assert_eq!((map.cards.len(), map.other.len()), (1, 1));
    }

    #[test]
    fn go_types_with_braces_are_not_a_function_body() {
        let map = mapped(&[change("a.go", "@@ -0,0 +1,14 @@\n+func helper() {}\n+func a(x int) map[string]interface{} {\n+\thelper()\n+}\n+func b() <-chan struct{} {\n+\thelper()\n+}\n+func c() (x []interface {\n+}, y struct{ n int }) {\n+\thelper()\n+}\n+type T struct {\n+\tn int\n+}\n")]);
        let mut got = uses(&map);
        got.sort();
        assert_eq!(got, [("a", "helper", Link::Added), ("b", "helper", Link::Added), ("c", "helper", Link::Added)]);
        assert!(map.cards[0].items.iter().any(|i| i.change.name == "T"));
    }

    #[test]
    fn test_names_are_read_to_their_closing_quote() {
        let s = side("typescript", "it('adds a, b', () => {})\ntest(\n  \"say \\\"a, b\\\"\", run)\nit(name, run)\n".to_owned()).expect("a script");
        let mut defs = Vec::new();
        checkout::script_tests(&s, &mut defs);
        assert_eq!(defs.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["adds a, b", "say \\\"a, b\\\"", "name"]);
    }

    #[test]
    fn checkout_finds_callers_from_a_folder_inside_the_repo() -> std::io::Result<()> {
        use std::{fs, process::Command};
        let root = std::env::current_dir()?.join("target").join(format!("map-monorepo-test-{}", std::process::id()));
        fs::create_dir_all(root.join("pkg"))?;
        fs::create_dir_all(root.join("web"))?;
        let git = |args: &[&str]| Command::new("git").current_dir(&root).args(args).status();
        assert!(git(&["init", "-q"])?.success());
        fs::write(root.join("pkg/gate.go"), "package pkg\nfunc Gate() {}\nfunc near() { Gate() }\n")?;
        fs::write(root.join("pkg/user.go"), "package pkg\nfunc caller() {\n\tGate()\n}\n")?;
        fs::write(root.join("pkg/billing.ts"), "export function charge() {}\n")?;
        fs::write(root.join("web/pay.ts"), "import { charge } from '../pkg/billing';\nexport function pay() {\n  charge();\n}\n")?;
        assert!(git(&["add", "."])?.success());
        // Card paths are from the session folder, possibly by way of its parent, or absolute.
        let absolute = root.join("pkg/").to_string_lossy().into_owned();
        let maps: Vec<_> = ["", "../pkg/", &absolute].into_iter().map(|dir| {
            let changes = [
                change(&format!("{dir}gate.go"), "@@ -1,3 +1,3 @@\n package pkg\n-func Gate(n int) {}\n+func Gate() {}\n func near() { Gate() }\n"),
                change(&format!("{dir}billing.ts"), "@@ -0,0 +1 @@\n+export function charge() {}\n"),
            ];
            let symbols: Vec<_> = changes.iter().map(|c| crate::symbols::changed_symbols(&c.file, &c.patch)).collect();
            build_in(&changes, &symbols, Some(&root.join("pkg")))
        }).collect();
        fs::remove_dir_all(root)?;
        for map in maps {
            let used = |c| map.about((c, 0)).used_by.iter().map(|r| (r.name.clone(), r.path.rsplit('/').next().unwrap_or("").to_owned())).collect::<Vec<_>>();
            assert_eq!(used(0), [("near".into(), "gate.go".into()), ("caller".into(), "user.go".into())]);
            assert_eq!(map.about((0, 0)).used_by[1].path, "user.go");
            assert_eq!(map.about((1, 0)).used_by[0].path, "../web/pay.ts");
        }
        Ok(())
    }

    #[test]
    fn checkout_places_a_changed_file_outside_the_session_folder() -> std::io::Result<()> {
        use std::{fs, process::Command};
        let root = std::env::current_dir()?.join("target").join(format!("map-sibling-test-{}", std::process::id()));
        fs::create_dir_all(root.join("pkg"))?;
        fs::create_dir_all(root.join("web"))?;
        let git = |args: &[&str]| Command::new("git").current_dir(&root).args(args).status();
        assert!(git(&["init", "-q"])?.success());
        fs::write(root.join("web/billing.ts"), "export function charge() {}\n")?;
        fs::write(root.join("web/pay.ts"), "import { charge } from './billing';\nexport function pay() {\n  charge();\n}\n")?;
        assert!(git(&["add", "."])?.success());
        // A diff names a file outside the session folder in full.
        let billing = root.join("web/billing.ts").to_string_lossy().into_owned();
        let changes = [change(&billing, "@@ -0,0 +1 @@\n+export function charge() {}\n")];
        let symbols: Vec<_> = changes.iter().map(|c| crate::symbols::changed_symbols(&c.file, &c.patch)).collect();
        let map = build_in(&changes, &symbols, Some(&root.join("pkg")));
        fs::remove_dir_all(root)?;
        assert_eq!(map.about((0, 0)).used_by[0].path, "../web/pay.ts");
        assert_eq!(map.cards[0].path, billing);
        Ok(())
    }

    #[test]
    fn checkout_supplements_the_patch_without_redirecting_diff_jumps() -> std::io::Result<()> {
        use std::{fs, process::Command};
        let root = std::env::current_dir()?.join("target").join(format!("map-test-{}", std::process::id()));
        fs::create_dir_all(&root)?;
        let git = |args: &[&str]| Command::new("git").current_dir(&root).args(args).status();
        assert!(git(&["init", "-q"])?.success());
        fs::write(root.join("api.rs"), "pub fn retry() { util::delay(); }\nfn near() { retry(); }\n")?;
        fs::write(root.join("util.rs"), "pub fn delay() {}\n")?;
        fs::write(root.join("user.rs"), "use crate::api::retry;\nfn far() {\n    retry();\n}\n#[test] fn works() { retry(); }\n")?;
        fs::write(root.join("other.rs"), "fn retry() {}\nfn local() { retry(); }\nfn noise() { \"api::retry()\"; /* api::retry() */ }\n")?;
        fs::write(root.join("uncertain.rs"), "fn maybe() { retry(); }\n")?;
        fs::write(root.join("extra.rs"), "pub fn delay() {}\n")?;
        fs::create_dir(root.join("other"))?;
        fs::write(root.join("other/extra.rs"), "pub fn delay() {}\n")?;
        fs::write(root.join("partial.rs"), "fn unchanged() { private_fn(); }\nfn private_fn() {}\n")?;
        fs::write(root.join("billing.test.ts"), "import { charge } from './billing';\ntest('cost', () => {\n  charge();\n});\n")?;
        assert!(git(&["add", "."])?.success());
        fs::write(root.join("untracked.rs"), "fn another() { api::retry(); }\n")?;
        let changes = [
            change("api.rs", "@@ -1,2 +1,2 @@\n-pub fn retry() {}\n+pub fn retry() { util::delay(); }\n fn near() { retry(); }\n"),
            change("billing.ts", "@@ -0,0 +1 @@\n+export function charge() {}\n"),
            change("partial.rs", "@@ -50 +50 @@\n-fn private_fn() {}\n+fn private_fn() { extra::delay(); }\n"),
        ];
        let symbols: Vec<_> = changes.iter().map(|c| crate::symbols::changed_symbols(&c.file, &c.patch)).collect();
        let map = build_in(&changes, &symbols, Some(&root));
        fs::remove_dir_all(root)?;
        let about = map.about((0, 0));
        assert_eq!(about.used_by.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["near", "far"]);
        assert_eq!(about.used_by[0].target, Target::Patch(0));
        assert_eq!(about.used_by[1].target, Target::Checkout("retry();".into()));
        assert_eq!(about.used_by[1].line, 3);
        assert_eq!(about.tests[0].name, "works");
        assert_eq!(about.uses[0].name, "delay");
        assert!(map.cards[0].items[0].unclear);
        assert_eq!(map.about((1, 0)).tests[0].line, 3);
        let partial = map.about((2, 0));
        assert_eq!(partial.used_by[0].name, "unchanged");
        assert!(partial.uncertain_uses && partial.uses.is_empty());
        assert_eq!(map.cards.len(), 3);
        assert!(map.edges.is_empty());
        Ok(())
    }

    #[test]
    fn details_say_who_uses_it_what_it_uses_and_where() {
        let map = mapped(&[
            change("a.rs", "@@ -1,3 +1,3 @@\n-pub fn wait() {}\n+pub fn wait(n: u8) { spread(n) }\n-fn spread() {}\n+fn spread(n: u8) {}\n #[test] fn it_waits() { wait(1); }\n"),
            change("b.rs", "@@ -1,3 +1,3 @@\n fn leaver() {\n-    wait();\n+    let x = 1;\n }\n"),
            change("c.rs", "@@ -1,2 +1,3 @@\n fn idle() { wait(9); }\n fn joiner() {\n+    wait(2);\n"),
        ]);
        let at = map.item_at(0, 1, false).expect("wait");
        let about = map.about(at);
        let ends = |refs: &[Ref]| refs.iter().map(|r| {
            let Target::Patch(patch) = r.target else { panic!("expected a diff jump") };
            (r.name.clone(), r.link, patch, r.line, r.old_side)
        }).collect::<Vec<_>>();
        assert_eq!(ends(&about.used_by), [("joiner".into(), Some(Link::Added), 2, 3, false), ("leaver".into(), Some(Link::Removed), 1, 2, true), ("idle".into(), None, 2, 1, false)]);
        assert_eq!(ends(&about.uses), [("spread".into(), Some(Link::Added), 0, 2, false)]);
        assert_eq!(ends(&about.tests), [("it_waits".into(), None, 0, 3, false)]);
    }

    #[test]
    fn names_that_cannot_settle_who_uses_them_say_so() {
        let map = mapped(&[
            change("a.rs", "@@ -0,0 +1,6 @@\n+pub fn retry() {}\n+pub fn build() {}\n+pub fn same() {}\n+impl Text {\n+    pub fn lines(&self) {}\n+}\n"),
            change("b.rs", "@@ -0,0 +1 @@\n+pub fn same() {}\n"),
            change("c.rs", "@@ -0,0 +1 @@\n+fn caller(x: &str) { build(); same(); x.lines(); }\n"),
        ]);
        let got: Vec<_> = map.cards.iter().flat_map(|c| &c.items).filter(|i| i.unclear).map(|i| i.change.name.as_str()).collect();
        // `Text`, the outline's row for the impl, can't be read on its own.
        assert_eq!(got, ["build", "same", "Text::lines", "Text", "same"]);
        assert!(map.edges.is_empty());
    }

    #[test]
    fn modules_settle_shared_and_common_names() {
        let map = mapped(&[
            change("src/theme.rs", "@@ -0,0 +1,5 @@\n+pub fn build() {}\n+pub mod size {\n+    pub const WIDE: f32 = 1.0;\n+}\n+pub fn pick_one() {}\n"),
            change("src/model.rs", "@@ -0,0 +1,2 @@\n+pub fn build() {}\n+pub fn local() { build(); }\n"),
            change("src/ui.rs", "@@ -0,0 +1,6 @@\n+fn a() { theme::build(); x(size::WIDE); }\n+fn b() { rows.map(crate::theme::pick_one) }\n+impl S {\n+    fn c() { Self::d() }\n+    fn d() {}\n+}\n"),
        ]);
        let mut got = uses(&map);
        got.sort();
        assert_eq!(got, [("S::c", "S::d", Link::Added), ("a", "build", Link::Added), ("a", "size::WIDE", Link::Added), ("b", "pick_one", Link::Added), ("local", "build", Link::Added)]);
        assert!(map.edges.iter().all(|e| map.item(e.from).unwrap().change.name != "a" || e.to.0 == 0), "theme's build");
    }

    #[test]
    fn a_namespace_passed_on_from_elsewhere_is_not_this_file() {
        let links = |from: &str| {
            let map = mapped(&[
                change("session/blob.ts", &format!("@@ -0,0 +1,2 @@\n+export * as SessionBlob from \"{from}\"\n+export const ID = 1\n")),
                change("session/user.ts", "@@ -0,0 +1,2 @@\n+import { SessionBlob } from './blob'\n+export const right = () => SessionBlob.ID\n"),
            ]);
            map.edges.len()
        };
        assert_eq!([links("./blob"), links("./blob.js"), links("@opencode/schema/session")], [1, 1, 0]);
    }

    #[test]
    fn scripts_are_read_to_their_end() {
        let map = mapped(&[change("a.ts", "@@ -0,0 +1,14 @@\n+const one = () => 1\n+const two = () => 2\n+const three = () => 3\n+export function typed(x: string): {\n+  readonly a: number\n+} {\n+  return one()\n+}\n+const sum = (x) =>\n+  x.a +\n+  two()\n+const pick = (x) => x\n+  ? three()\n+  : 0\n")]);
        let mut got = uses(&map);
        got.sort();
        assert_eq!(got, [("pick", "three", Link::Added), ("sum", "two", Link::Added), ("typed", "one", Link::Added)]);
    }

    #[test]
    fn scripts_follow_namespaces_and_skip_locals_and_fields() {
        let map = mapped(&[
            change("session/blob.ts", "@@ -0,0 +1,4 @@\n+export const hydrate = () => 1\n+export const text = () => 1\n+const pinned = {}\n+export const own = () => ({ ...pinned })\n"),
            change("session/user.ts", "@@ -0,0 +1,9 @@\n+import { SessionBlob } from './blob'\n+import { text } from './blob'\n+export const right = () => SessionBlob.hydrate()\n+export const also = () => text()\n+export const field = () => ({ text: 1 })\n+export const typed = (text: string) => text.trim()\n+export function local() { const { text } = x; return text }\n+export const each = () => xs.map((text) => text.a)\n+export const other = () => Thing.hydrate()\n"),
            change("session/none.ts", "@@ -0,0 +1,2 @@\n+import { x } from './x'\n+export const stranger = () => text()\n"),
        ]);
        let mut got = uses(&map);
        got.sort();
        assert_eq!(got, [("also", "text", Link::Added), ("own", "pinned", Link::Added), ("right", "hydrate", Link::Added)]);
    }

    #[test]
    fn docs_come_from_each_languages_own_comments() {
        let doc = |file: &str, text: &str| mapped(&[change(file, &format!("@@ -0,0 +1,9 @@\n{}", text.lines().map(|l| format!("+{l}\n")).collect::<String>()))]).cards[0].items[0].doc.clone();
        assert_eq!(doc("a.ts", "/**\n * Sends it.\n * @param x the body\n */\nexport function send(x) {}").as_deref(), Some("Sends it."));
        assert_eq!(doc("a.ts", "/** One line. */\nexport const wait = () => 1").as_deref(), Some("One line."));
        assert_eq!(doc("a.go", "// Open dials the server.\nfunc Open() {}").as_deref(), Some("Open dials the server."));
        assert_eq!(doc("a.py", "def save(x: int) -> None:\n    \"\"\"Writes the file.\n\n    Slowly.\n    \"\"\"\n    pass").as_deref(), Some("Writes the file."));
        assert_eq!(doc("a.rs", "// ---- keys ----\nfn press() {}"), None, "a banner is about the section");
        assert_eq!(doc("a.rs", "let x = 1;\nfn bare() {}"), None);
    }

    #[test]
    fn links_know_the_line_of_the_use() {
        let map = mapped(&[
            change("a.rs", "@@ -1 +1 @@\n-pub fn old_one() {}\n+pub fn new_one() {}\n"),
            change("b.rs", "@@ -1,4 +1,5 @@\n fn caller() {\n+    let x = 1;\n     // new_one()\n-    old_one();\n+    new_one();\n }\n"),
        ]);
        let mut got: Vec<_> = map.edges.iter().map(|e| (e.link, e.line)).collect();
        got.sort();
        assert_eq!(got, [(Link::Added, Some(4)), (Link::Removed, Some(3))]);
    }

    #[test]
    fn repeated_edits_to_a_file_share_one_card() {
        let map = mapped(&[
            change("a.rs", "@@ -1 +1,2 @@\n pub fn kept() {}\n+pub fn fresh() {}\n"),
            change("b.rs", "@@ -1 +1 @@\n-fn user() {}\n+fn user() { fresh(1); }\n"),
            change("a.rs", "@@ -1,2 +1,3 @@\n-pub fn kept() {}\n+pub fn kept(x: u8) {}\n-pub fn fresh() {}\n+pub fn fresh(x: u8) {}\n+fn brief() {}\n"),
            change("a.rs", "@@ -1,3 +1,2 @@\n pub fn kept(x: u8) {}\n pub fn fresh(x: u8) {}\n-fn brief() {}\n"),
        ]);
        assert_eq!(map.cards.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), ["a.rs", "b.rs"]);
        let got: Vec<_> = map.cards[0].items.iter().map(|i| (i.change.name.as_str(), i.change.delta, i.patch)).collect();
        assert_eq!(got, [("fresh", Delta::Added, 2), ("kept", Delta::Signature, 2)], "added then removed is nothing; a row opens its latest patch");
        assert_eq!(map.cards[0].patch, 3);
        assert_eq!(uses(&map), [("user", "fresh", Link::Added)]);
    }

    #[test]
    fn files_add_up_their_edits_and_go_by_folder_most_changed_first() {
        let edit = |file: &str, additions, deletions, truncated| Change { additions, deletions, truncated, ..change(file, "") };
        let map = mapped(&[edit("docs/a.md", 3, 0, false), edit("src/b.rs", 1, 1, false), edit("src/c.rs", 9, 0, false), edit("src/b.rs", 8, 2, true)]);
        let files: Vec<_> = map.files.iter().map(|f| (f.path.as_str(), f.patch, f.additions, f.deletions, f.partial)).collect();
        assert_eq!(files, [("src/b.rs", 3, 9, 3, true), ("src/c.rs", 2, 9, 0, false), ("docs/a.md", 0, 3, 0, false)]);
        assert_eq!(map.folders, [
            Folder { dir: "src/".into(), files: 0..2, additions: 18, deletions: 3 },
            Folder { dir: "docs/".into(), files: 2..3, additions: 3, deletions: 0 },
        ]);
    }

    #[test]
    fn tests_are_counted_and_other_files_listed() {
        let map = mapped(&[
            change("a.rs", "@@ -0,0 +1,5 @@\n+pub fn run_it() {}\n+#[cfg(test)]\n+mod tests {\n+    #[test]\n+    fn it_runs() { run_it(); }\n+}\n"),
            change("README.md", "@@ -0,0 +1 @@\n+Hello\n"),
        ]);
        let names: Vec<_> = map.cards[0].items.iter().map(|i| i.change.name.as_str()).collect();
        assert_eq!((names, map.cards[0].tests > 0, &map.other), (vec!["run_it"], true, &vec!["README.md".to_owned()]));
        assert_eq!(map.files.iter().map(|f| (f.path.as_str(), f.card)).collect::<Vec<_>>(), [("README.md", None), ("a.rs", Some(0))]);
    }

    /// Changes from `git diff -U1000000` output: `MAP_PATCH=x.patch cargo test --release -- --ignored --nocapture map_timing`.
    #[test]
    #[ignore]
    fn map_timing() {
        let raw = std::fs::read_to_string(std::env::var("MAP_PATCH").unwrap()).unwrap();
        let changes: Vec<Change> = raw.split("\ndiff --git ").filter_map(|f| {
            let file = f.lines().next()?.rsplit_once(" b/")?.1;
            Some(change(file, &f[f.find("\n@@")? + 1..]))
        }).collect();
        let symbols: Vec<_> = changes.iter().map(|c| crate::symbols::changed_symbols(&c.file, &c.patch)).collect();
        let mut times: Vec<f64> = (0..50).map(|_| {
            let start = std::time::Instant::now();
            std::hint::black_box(build(&changes, &symbols));
            start.elapsed().as_secs_f64() * 1000.0
        }).collect();
        times.sort_by(f64::total_cmp);
        let map = build(&changes, &symbols);
        for e in map.edges.iter().filter(|e| e.from.0 != e.to.0) {
            let at = |(c, i): (usize, usize)| format!("{} {}", map.cards[c].path, map.cards[c].items[i].change.name);
            println!("{:?}: {} -> {}", e.link, at(e.from), at(e.to));
        }
        println!("{} files, {} cards, {} symbols, {} links; median {:.1} ms, worst {:.1} ms", changes.len(), map.cards.len(),
            map.cards.iter().map(|c| c.items.len()).sum::<usize>(), map.edges.len(), times[25], times[49]);
    }

    /// The same short names in every file: each use picks out only what it can mean.
    #[test]
    fn many_namesakes_link_only_where_the_use_can_tell() {
        let rust = |name: &str, uses: &str| {
            let body = format!("pub struct {name};\nimpl {name} {{\n    pub fn new() {{}}\n}}\nfn run() {{}}\npub fn go_{name}() {{\n{uses}}}\n");
            let n = body.lines().count() as u32;
            let patch = format!("@@ -0,0 +1,{n} @@\n{}", body.lines().map(|l| format!("+{l}\n")).collect::<String>());
            Change { file: format!("src/{}.rs", name.to_lowercase()), patch: patch.into(), additions: n, deletions: 0, status: Status::Added, truncated: false }
        };
        let changes = [rust("Aa", "    Bb::new();\n    run();\n    Self::new();\n"), rust("Bb", "    x.new();\n"), rust("Cc", "    Bb::new();\n")];
        let symbols: Vec<_> = changes.iter().map(|c| crate::symbols::changed_symbols(&c.file, &c.patch)).collect();
        let map = build(&changes, &symbols);
        let name = |(c, i): At| format!("{} {}", map.cards[c].path, map.cards[c].items[i].change.name);
        let mut links: Vec<_> = map.edges.iter().filter(|e| e.to.0 != e.from.0 || name(e.from).contains("go_Aa")).map(|e| format!("{} > {}", name(e.from), name(e.to))).collect();
        links.sort();
        // Another file's private `run` is out of reach, and `x.new()` can't tell which `new`.
        assert_eq!(links, [
            "src/aa.rs go_Aa > src/aa.rs run",
            "src/aa.rs go_Aa > src/bb.rs Bb",
            "src/aa.rs go_Aa > src/bb.rs Bb::new",
            "src/cc.rs go_Cc > src/bb.rs Bb",
            "src/cc.rs go_Cc > src/bb.rs Bb::new",
        ]);
        let unclear: Vec<_> = map.cards.iter().enumerate().flat_map(|(c, card)| (0..card.items.len()).map(move |i| (c, i)))
            .filter(|&at| map.item(at).is_some_and(|i| i.unclear)).map(name).collect();
        assert_eq!(unclear, ["src/aa.rs Aa::new", "src/bb.rs Bb::new", "src/cc.rs Cc::new"]);
    }
}
