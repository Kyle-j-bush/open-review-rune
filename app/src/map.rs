//! The Map (`m`): which changed symbols use which, across the changed files.
//!
//! What changed comes from [`crate::symbols`], the same list the outline shows. This adds the
//! links. Most patches carry the whole file, so both versions are here without another request:
//! Rune's lexer marks comments and strings, and a small scanner finds each declaration's body and
//! the names it uses. Saved edits hold only the changed parts, so there the lines in the patch
//! speak for themselves. Links are matched by name inside the changed files only, and an unclear
//! match is left out: a missing link costs less than a wrong one.
//!
//! A whole file also shows its unchanged functions and its tests, so those that use a changed
//! symbol are kept too, as [`User`]s for the symbol details.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;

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
    pub edges: Vec<Edge>,
    pub users: Vec<User>,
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
    pub patch: usize,
    pub line: u32,
    pub old_side: bool,
}

/// What a symbol connects to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct About {
    pub used_by: Vec<Ref>,
    pub uses: Vec<Ref>,
    pub tests: Vec<Ref>,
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

    /// Everything known about `at`: changed code first (new uses, then dropped, then kept).
    pub fn about(&self, at: At) -> About {
        let link_of = |end: At, link: Link, line: Option<u32>| {
            let item = self.item(end)?;
            // Without the line of the use, its declaration is the closest place.
            let (line, old_side) = line.map_or((item.change.line, item.change.old_side), |l| (l, link == Link::Removed));
            // A use's line is in the file as its last patch leaves it, or as its first found it.
            let card = &self.cards[end.0];
            let patch = if (line, old_side) == (item.change.line, item.change.old_side) { item.patch } else if old_side { card.first } else { card.patch };
            Some(Ref { name: item.change.name.clone(), path: card.path.clone(), link: Some(link), at: Some(end), patch, line, old_side })
        };
        let mut used_by: Vec<Ref> = self.edges.iter().filter(|e| e.to == at).filter_map(|e| link_of(e.from, e.link, e.line)).collect();
        let mut uses: Vec<Ref> = self.edges.iter().filter(|e| e.from == at).filter_map(|e| link_of(e.to, e.link, None)).collect();
        let rank = |r: &Ref| match r.link { Some(Link::Added) => 0, Some(Link::Removed) => 1, _ => 2 };
        used_by.sort_by_key(rank);
        uses.sort_by_key(rank);
        let (tests, others): (Vec<&User>, Vec<&User>) = self.users.iter().filter(|u| u.to == at).partition(|u| u.test);
        let user = |u: &User| Ref { name: u.name.clone(), path: u.path.clone(), link: None, at: None, patch: u.patch, line: u.line, old_side: false };
        used_by.extend(others.into_iter().map(user));
        About { used_by, uses, tests: tests.into_iter().map(user).collect() }
    }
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
    Some(SymbolChange { delta, old: first.old.clone(), public: first.public || last.public, ..last.clone() })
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

/// What linking needs to know about an item.
struct Node {
    lang: Lang,
    /// Its full name, `Owner::name` in every language.
    name: String,
    /// Before and after: whether other files can use it (Rust's `pub`), `None` when it isn't there.
    open: [Option<bool>; 2],
    uses: [Uses; 2],
    test: bool,
    doc: Option<String>,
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
    let wanted = c.name.replace('.', "::");
    let named = |list: &[Symbol]| {
        list.iter().position(|x| x.name == wanted).or_else(|| {
            // Go methods: the outline leaves the receiver out.
            let mut ends = list.iter().enumerate().filter(|(_, x)| s.lang == Lang::Go && x.name.rsplit("::").next() == Some(&wanted));
            ends.next().filter(|_| ends.next().is_none()).map(|(i, _)| i)
        })
    };
    // By line where the lines agree, else by name.
    let now = if c.old_side { None } else {
        s.now.iter().position(|x| item.patch == last && x.line == c.line).or_else(|| named(&s.now))
    }.map(|i| &s.now[i]);
    let was = if c.delta == Delta::Added { None } else {
        now.and_then(|n| s.was.iter().position(|x| x.name == n.name)).or_else(|| named(&s.was))
    }.map(|i| &s.was[i]);
    let known = now.or(was)?;
    let open = |x: Option<&Symbol>| x.map(|x| x.sig.starts_with("pub"));
    let uses = |x: Option<&Symbol>, side: &Side| x.map(|x| uses_of(x, side, s.lang)).unwrap_or_default();
    let doc = doc(known, if now.is_some() { &s.new } else { &s.old }, s.lang);
    Some(Node { lang: s.lang, name: known.name.clone(), open: [open(was), open(now)], uses: [uses(was, &s.old), uses(now, &s.new)], test: known.test, doc })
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
        let used = uses.get(&c.name);
        let names = |i: usize| used.into_iter().flatten().filter(|(_, x)| x[i]).map(|(r, _)| (r.clone(), 0)).collect();
        let open = |there: bool, sig: &Option<String>| there.then(|| sig.as_ref().map_or(c.public, |s| s.starts_with("pub")));
        Some(Node {
            lang,
            name: c.name.replace('.', "::"),
            open: [open(c.delta != Delta::Added, &c.old), open(c.delta != Delta::Removed, &c.new)],
            uses: [names(0), names(1)],
            test: tests.contains(&c.name),
            doc: None,
        })
    }).collect())
}

/// Everything the Map shows. `symbols` runs parallel to `changes`. Pure; runs on a worker.
pub fn build(changes: &[Change], symbols: &[Vec<SymbolChange>]) -> Map {
    let mut order: Vec<&str> = Vec::new();
    let mut patches: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, c) in changes.iter().enumerate() {
        patches.entry(&c.file).or_insert_with(|| { order.push(&c.file); Vec::new() }).push(i);
    }
    let mut map = Map::default();
    let mut nodes: Vec<Vec<Option<Node>>> = Vec::new();
    let mut others: Vec<Other> = Vec::new();
    for path in order {
        let at = &patches[path];
        let (first, last) = (at[0], at[at.len() - 1]);
        let mut names: Vec<&str> = Vec::new();
        let mut seen: HashMap<&str, (&SymbolChange, Item)> = HashMap::new();
        for (patch, c) in at.iter().flat_map(|&i| symbols.get(i).into_iter().flatten().map(move |c| (i, c))) {
            if c.kind == Kind::Module && matches!(c.name.as_str(), "tests" | "test") {
                continue; // Its functions are counted as tests.
            }
            let item = Item { patch, change: c.clone(), doc: None };
            seen.entry(&c.name).and_modify(|x| x.1 = item.clone()).or_insert_with(|| { names.push(&c.name); (c, item) });
        }
        let mut items: Vec<Item> = names.into_iter().filter_map(|n| {
            let (first, item) = seen.remove(n)?;
            // One patch says it best: its delta sees more than the two signatures do.
            let change = if at.len() == 1 { item.change } else { merge(first, &item.change)? };
            Some(Item { patch: item.patch, change, doc: None })
        }).collect();
        let whole = source(&changes[first], &changes[last]);
        let mut found: Vec<Option<Node>> = match &whole {
            Some(s) => items.iter().map(|item| node(s, item, last)).collect(),
            None => nodes_from_parts(at.iter().map(|&i| &changes[i]), &items).unwrap_or_default(),
        };
        found.resize_with(items.len(), || None);
        match &whole {
            // Everything else in the file as it is now, and its tests.
            Some(s) => {
                let on_cards: HashSet<&str> = items.iter().zip(&found).filter(|(_, n)| !n.as_ref().is_some_and(|n| n.test))
                    .map(|(item, n)| n.as_ref().map_or(item.change.name.as_str(), |n| &n.name)).collect();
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
        let status = match (changes[first].status, changes[last].status) {
            (Status::Added, x) if x != Status::Deleted => Status::Added,
            (_, x) => x,
        };
        let sum = |f: fn(&Change) -> u32| at.iter().map(|&i| f(&changes[i])).fold(0, u32::saturating_add);
        map.cards.push(Card { patch: last, first, path: path.to_owned(), status, additions: sum(|c| c.additions), deletions: sum(|c| c.deletions), items, tests });
        nodes.push(found);
    }
    (map.edges, map.users) = links(changes, &map.cards, &nodes, &others);
    map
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

/// Who uses whom among the changed symbols, before and after, and who else uses them now.
fn links(changes: &[Change], cards: &[Card], nodes: &[Vec<Option<Node>>], others: &[Other]) -> (Vec<Edge>, Vec<User>) {
    let all = || nodes.iter().enumerate().flat_map(|(c, items)| items.iter().enumerate().filter_map(move |(i, n)| Some(((c, i), n.as_ref()?))));
    // A name counts only when one changed symbol in its language has it, by its short and its
    // full name.
    let mut by_name: HashMap<(Lang, &str), Option<(At, &Node)>> = HashMap::new();
    for (at, n) in all() {
        let short = n.name.rsplit("::").next().unwrap_or(&n.name);
        for name in BTreeSet::from([short, &n.name]) {
            by_name.entry((n.lang, name)).and_modify(|x| *x = None).or_insert(Some((at, n)));
        }
    }
    const COMMON: [&str; 16] = ["new", "default", "from", "into", "get", "set", "key", "run", "main", "len", "next", "push", "build", "parse", "clone", "name"];
    // What code in `path` that mentions `uses` is using, with the line of the first mention.
    let used = |path: &str, lang: Lang, uses: &Uses, side: usize| -> BTreeMap<At, u32> {
        let mut out = BTreeMap::new();
        for (r, &line) in uses {
            let found = || {
                let (module, short) = r.split_once('.').map_or((None, r.as_str()), |(m, name)| (Some(m), name));
                let (to, target) = by_name.get(&(lang, short)).copied().flatten().filter(|_| !COMMON.contains(&short))?;
                let home = &cards[to.0].path;
                let open = target.open[side]?;
                if target.lang == Lang::Rust && path != home && !open {
                    return None;
                }
                // `x.name()` is a method and `name()` isn't. `design.name()` is the one in design.py.
                let method = target.name.contains("::");
                let fits = match module {
                    Some("") => method,
                    Some(m) => !method && stem(home) == m,
                    None => lang == Lang::Go || r.contains("::") || !method,
                };
                if !fits {
                    return None;
                }
                // `text.as_str()` is far more often the standard one than a changed `Unit::as_str`, and
                // another crate's method is a coincidence, unless the caller also names the type.
                if module == Some("") && (STD_METHODS.contains(&short) || package(path) != package(home)) {
                    let owner = target.name.rsplit("::").nth(1)?;
                    if !uses.keys().any(|r| r.rsplit("::").next() == Some(owner)) {
                        return None;
                    }
                }
                Some(to)
            };
            if let Some(to) = found() {
                out.entry(to).and_modify(|x: &mut u32| *x = line.min(*x)).or_insert(line);
            }
        }
        out
    };
    let mut edges = Vec::new();
    for (from, n) in all() {
        let path = &cards[from.0].path;
        let [before, after] = [0, 1].map(|side| used(path, n.lang, &n.uses[side], side));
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
        used(&changes[o.patch].file, o.lang, &o.uses, 1).into_iter()
            .map(|(to, line)| User { patch: o.patch, path: changes[o.patch].file.clone(), name: o.name.clone(), test: o.test, to, line: if line > 0 { line } else { o.line } })
    }).collect();
    (edges, users)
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
fn sides(patch: &str) -> (String, String, bool) {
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
    (old, new, hunks == 1)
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

/// Where a declaration's header stops: at its body, its `;`, or the end of the line it completes.
fn header_end(code: &[u8], from: usize, lang: Lang) -> (usize, bool) {
    let mut i = from;
    while i < code.len() {
        match code[i] {
            b'(' | b'[' => i = close(code, i),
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
                let prev = code[..i].iter().rposition(|b| !b.is_ascii_whitespace()).unwrap_or(0);
                if !matches!(code[prev], b'=' | b',' | b'|' | b'&' | b'?' | b':') && !code[..=prev].ends_with(b"=>") { break; }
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
    let mut i = 0;
    while i < code.len() {
        if is_word(code[i]) {
            let w = word(code, i);
            let tail = &code[skip_space(code, i + w.len())..];
            let callable = tail.starts_with(b"(") || tail.starts_with(b"::<");
            if w.len() > 2 && !w.as_bytes()[0].is_ascii_digit()
                && (lang != Lang::Rust || !w.as_bytes()[0].is_ascii_lowercase() || callable) {
                // `Type::name` also counts as itself, so short common names stay precise.
                let qualified = i > 1 && &code[i - 2..i] == b"::";
                if qualified {
                    let head = code[..i - 2].iter().rposition(|b| !is_word(*b)).map_or(0, |n| n + 1);
                    if let Ok(head) = std::str::from_utf8(&code[head..i - 2]) {
                        out.entry(format!("{head}::{w}")).or_insert(i);
                    }
                }
                if !qualified {
                    let dot = code[..i].iter().rposition(|b| !b.is_ascii_whitespace()).filter(|&at| code[at] == b'.' && lang != Lang::Go);
                    if let Some(dot) = dot {
                        out.entry(format!(".{w}")).or_insert(i);
                        let head = code[..dot].iter().rposition(|b| !is_word(*b)).map_or(0, |n| n + 1);
                        if let Ok(head) = std::str::from_utf8(&code[head..dot]) && !head.is_empty() && lang != Lang::Rust {
                            out.entry(format!("{head}.{w}")).or_insert(i); // `module.function`
                        }
                    } else {
                        out.entry(w.to_owned()).or_insert(i);
                    }
                }
            }
            i += w.len().max(1);
        } else {
            i += 1;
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
                let (end, body) = header_end(code, i, lang);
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
        let (end, body) = header_end(code, after, lang);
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
        let is_test = test || marked_test || (lang == Lang::Python && base.starts_with("test_")) || (lang == Lang::Go && base.starts_with("Test"));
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
            change("b.rs", "@@ -0,0 +1 @@\n+fn helper() {}\n")]);
        assert!(map.edges.is_empty());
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
        assert_eq!(uses(&map), [("Client.send", "wait", Link::Added), ("A.one", "helper", Link::Added), ("Dial", "open", Link::Added)]);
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
    fn details_say_who_uses_it_what_it_uses_and_where() {
        let map = mapped(&[
            change("a.rs", "@@ -1,3 +1,3 @@\n-pub fn wait() {}\n+pub fn wait(n: u8) { spread(n) }\n-fn spread() {}\n+fn spread(n: u8) {}\n #[test] fn it_waits() { wait(1); }\n"),
            change("b.rs", "@@ -1,3 +1,3 @@\n fn leaver() {\n-    wait();\n+    let x = 1;\n }\n"),
            change("c.rs", "@@ -1,2 +1,3 @@\n fn idle() { wait(9); }\n fn joiner() {\n+    wait(2);\n"),
        ]);
        let at = map.item_at(0, 1, false).expect("wait");
        let about = map.about(at);
        let ends = |refs: &[Ref]| refs.iter().map(|r| (r.name.clone(), r.link, r.patch, r.line, r.old_side)).collect::<Vec<_>>();
        assert_eq!(ends(&about.used_by), [("joiner".into(), Some(Link::Added), 2, 3, false), ("leaver".into(), Some(Link::Removed), 1, 2, true), ("idle".into(), None, 2, 1, false)]);
        assert_eq!(ends(&about.uses), [("spread".into(), Some(Link::Added), 0, 2, false)]);
        assert_eq!(ends(&about.tests), [("it_waits".into(), None, 0, 3, false)]);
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
    fn tests_are_counted_and_other_files_listed() {
        let map = mapped(&[
            change("a.rs", "@@ -0,0 +1,5 @@\n+pub fn run_it() {}\n+#[cfg(test)]\n+mod tests {\n+    #[test]\n+    fn it_runs() { run_it(); }\n+}\n"),
            change("README.md", "@@ -0,0 +1 @@\n+Hello\n"),
        ]);
        let names: Vec<_> = map.cards[0].items.iter().map(|i| i.change.name.as_str()).collect();
        assert_eq!((names, map.cards[0].tests > 0, map.other), (vec!["run_it"], true, vec!["README.md".to_owned()]));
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
}
