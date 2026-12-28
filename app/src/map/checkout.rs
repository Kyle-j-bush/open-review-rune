//! Supplement the patch graph without inventing changes or diff coordinates.

use super::*;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

// Ask Git for names only. Read the working files, including local edits.
fn files(root: &Path) -> Option<Vec<u8>> {
    let mut child = crate::shell_edits::git(root)
        .args(["ls-files", "-z", "--cached"])
        .stdout(Stdio::piped()).spawn().ok()?;
    let mut names = Vec::new();
    let result = child.stdout.take()?.take(2 << 20).read_to_end(&mut names);
    let status = child.wait().ok()?;
    result.ok()?;
    if !status.success() && names.len() < 2 << 20 { return None; }
    names.truncate(names.iter().rposition(|b| *b == 0)?);
    Some(names)
}

fn read(root: &Path, path: &str, budget: &mut u64) -> Option<String> {
    let mut file = root.to_owned();
    for part in Path::new(path).components() {
        let Component::Normal(name) = part else { return None };
        file.push(name);
        if file.is_symlink() { return None; }
    }
    let file = file.canonicalize().ok()?;
    if !file.starts_with(root) { return None; }
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > (128 << 10).min(*budget) { return None; }
    *budget -= meta.len();
    let mut text = String::new();
    std::fs::File::open(file).ok()?.take(meta.len() + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 == meta.len() && !text.contains('\0')).then_some(text)
}

fn local(path: &str, name: &str, line: u32, source: &Side) -> Ref {
    let code = source.text.lines().nth(line.saturating_sub(1) as usize).unwrap_or("").trim();
    Ref { name: name.into(), path: path.into(), link: None, at: None, line, old_side: false,
        target: Target::Checkout(code.chars().take(400).collect()) }
}

fn import_lines(source: &Side, lang: Lang) -> Vec<String> {
    source.text.lines().zip(source.code.split(|b| *b == b'\n')).filter_map(|(text, code)| {
        let code = code.trim_ascii();
        if !["use ", "pub use ", "from ", "import "].iter().any(|p| code.starts_with(p.as_bytes())) {
            return None;
        }
        let mut line = std::str::from_utf8(code).ok()?.to_owned();
        if lang == Lang::Script {
            let (_, from) = text.split_once(" from ")?;
            line.push(' ');
            line.push_str(from.split(['"', '\'']).nth(1)?);
        }
        Some(line)
    }).collect()
}

// A unique name *among the changes* alone says little about an unrelated file.
fn evidence(lang: Lang, path: &str, to: &str, r: &str, imports: &[String]) -> bool {
    let module = module(to);
    if let Some((head, _)) = r.rsplit_once("::").or_else(|| r.split_once('.')) {
        return head == module || (path == to && matches!(head, "self" | "Self"));
    }
    if path == to { return true; }
    if lang == Lang::Go { return Path::new(path).parent() == Path::new(to).parent(); }
    imports.iter().any(|line| {
        let has = |name: &str| line.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == name);
        has(r) && (has(module) || (lang == Lang::Rust && module == "lib" && line.contains("crate::")))
    })
}

pub(super) fn extend(map: &mut Map, root: &Path, changes: &[Change], nodes: &[Vec<Option<Node>>], passed: &HashMap<&str, HashSet<String>>) {
    if !root.is_absolute() { return; }
    let mut named: HashMap<_, Vec<_>> = HashMap::new();
    let mut wanted: HashMap<_, Vec<_>> = HashMap::new();
    let mut inputs = HashMap::new();
    for (c, items) in nodes.iter().enumerate() {
        for (i, n) in items.iter().enumerate() {
            let Some(n) = n.as_ref().filter(|n| n.open[1].is_some()) else { continue };
            named.entry((n.lang, short_name(&n.name))).or_default().push(((c, i), n));
            for r in n.uses[1].keys() {
                let short = short_name(r);
                if short != short_name(&n.name) && !COMMON.contains(&short) && !r.starts_with('.')
                    && !matches!(short, "def" | "return" | "const" | "let" | "var" | "function" | "async" | "await" | "func" | "self" | "this") {
                    wanted.entry((n.lang, short)).or_default().push(((c, i), r.as_str()));
                }
            }
        }
    }
    if named.is_empty() { return; }
    let folder = root.canonicalize().unwrap_or_else(|_| root.to_owned());
    let Some(root) = crate::shell_edits::git_root(&folder) else { return };
    let Some(names) = files(root) else { return };
    // Git names files from the top of the repo, which can be above the session folder. Compare
    // everything that way until the scan is done.
    let inside = slashed(&folder.strip_prefix(root).unwrap_or(Path::new("")).to_string_lossy());
    let full: Vec<String> = map.cards.iter().map(|c| in_repo(root, &folder, &c.path)).collect();
    let renamed: Vec<(String, &HashSet<String>)> = map.cards.iter().zip(&full)
        .filter_map(|(c, full)| Some((full.clone(), passed.get(c.path.as_str())?))).collect();
    let passed: &HashMap<&str, HashSet<String>> = &renamed.iter().map(|(path, names)| (path.as_str(), (*names).clone())).collect();
    let user_paths: Vec<String> = map.users.iter().map(|u| in_repo(root, &folder, &u.path)).collect();
    let shown: Vec<String> = map.cards.iter_mut().zip(full).map(|(c, full)| std::mem::replace(&mut c.path, full)).collect();
    let named: HashMap<_, _> = named.into_iter().map(|(key, list): (_, Vec<(At, &Node)>)| {
        let mut group = Named::default();
        for (at, n) in list {
            group.add(at, n, &map.cards[at.0].path);
        }
        (key, group)
    }).collect();
    // shortcut: a bounded scan can miss references; use a persistent index if large checkouts need full coverage.
    let deadline = Instant::now() + Duration::from_millis(600);
    let mut budget = 12 << 20;
    let mut remaining = 2048;
    let mut candidates = BTreeMap::new();
    let mut paths: Vec<_> = names.split(|b| *b == 0).take(30_000).filter_map(|p| std::str::from_utf8(p).ok())
        .filter(|p| !p.split('/').any(|s| matches!(s, "vendor" | "node_modules" | "target" | "dist" | "build" | ".build")))
        .filter_map(|path| Some((path, supported(path)?))).collect();
    paths.dedup();
    paths.sort_by_key(|(p, _)| !(p.contains("test") || p.contains(".spec.")));
    for (path, (lang, syntax)) in paths.into_iter().take(3000) {
        if remaining == 0 || budget == 0 || Instant::now() > deadline { break; }
        let Some(text) = read(root, path, &mut budget) else { continue };
        let mentions = |text: &str| text.split(|c: char| c.is_ascii() && !is_word(c as u8)).any(|w| named.contains_key(&(lang, w)));
        let incoming = mentions(&text);
        if !incoming && !text.split(|c: char| c.is_ascii() && !is_word(c as u8)).any(|w| wanted.contains_key(&(lang, w))) { continue; }
        let Some(s) = side(syntax, text) else { continue };
        let mut defs = symbols(&s, lang);
        if lang == Lang::Script && incoming { script_tests(&s, &mut defs); }
        let imports = (lang == Lang::Script).then(|| imports(&s.code));
        let lines = import_lines(&s, lang);
        let code = String::from_utf8_lossy(&s.code);
        let shadow: HashSet<_> = defs.iter().map(|x| x.name.as_str()).collect();
        for x in &defs {
            if remaining == 0 || Instant::now() > deadline { break; }
            let short = short_name(&x.name);
            if named.get(&(lang, short)).is_some_and(|v| v.has_file(path)) { continue; }
            if !x.test && !named.contains_key(&(lang, short)) && let Some(callers) = wanted.get(&(lang, short)) {
                for &(at, r) in callers {
                    if remaining == 0 || Instant::now() > deadline { break; }
                    let card = &map.cards[at.0];
                    if card.path != path && lang == Lang::Rust && !x.sig.starts_with("pub") { continue; }
                    if x.name.contains("::") && x.name != r { continue; }
                    let source = inputs.entry(at.0).or_insert_with(|| {
                        side(syntax, sides(&changes[card.patch].patch).1).map(|s| import_lines(&s, lang)).unwrap_or_default()
                    });
                    if !evidence(lang, &card.path, path, r, source) { continue; }
                    let slot = candidates.entry((at, r)).or_insert_with(|| {
                        remaining -= 1;
                        Some(local(&from_folder(&inside, path), &x.name, x.line, &s))
                    });
                    if slot.as_ref().is_some_and(|prev| prev.path != from_folder(&inside, path) || prev.line != x.line) { *slot = None; }
                }
            }
            if !incoming || !mentions(&code[x.text.clone()]) { continue; }
            let uses = uses_of(x, &s, lang);
            let place = Place { path, lang, name: &x.name, imports: imports.as_ref(), passed };
            let mut hits = BTreeMap::new();
            for (r, &line) in &uses {
                let Some(targets) = named.get(&(lang, short_name(r))) else { continue };
                if shadow.contains(r.as_str()) && !targets.has_file(path) { continue; }
                match find(r, &uses, &place, targets, &map.cards, 1) {
                    Found::One((c, i)) => {
                        let home = &map.cards[c].path;
                        let owner = nodes[c][i].as_ref().filter(|n| n.method()).and_then(|n| n.name.rsplit("::").nth(1));
                        let known = match owner {
                            Some(owner) => (uses.contains_key(owner) || x.name.starts_with(&format!("{owner}::")))
                                && evidence(lang, path, home, owner, &lines),
                            None => evidence(lang, path, home, r, &lines),
                        };
                        if known {
                            hits.entry((c, i)).and_modify(|l: &mut u32| *l = line.min(*l)).or_insert(line);
                        } else {
                            map.cards[c].items[i].unclear = true;
                        }
                    }
                    Found::Unclear(local, pool) => for (c, i) in targets.unclear(local, pool) { map.cards[c].items[i].unclear = true; },
                    Found::None => {}
                }
            }
            for (at, line) in hits.into_iter().take(remaining) {
                if map.users.iter().zip(&user_paths).any(|(u, p)| u.to == at && p == path && u.name == x.name) { continue; }
                let extra = map.checkout.entry(at).or_default();
                let list = if x.test { &mut extra.tests } else { &mut extra.used_by };
                list.push(local(&from_folder(&inside, path), &x.name, line, &s));
                remaining -= 1;
            }
        }
    }
    for (card, path) in map.cards.iter_mut().zip(shown) {
        card.path = path;
    }
    for ((at, _), candidate) in candidates {
        let extra = map.checkout.entry(at).or_default();
        if let Some(r) = candidate {
            extra.uses.push(r);
        } else {
            extra.uncertain_uses = true;
        }
    }
}

pub(super) fn script_tests(s: &Side, defs: &mut Vec<Symbol>) {
    let mut start = 0;
    for (i, line) in s.code.split(|b| *b == b'\n').enumerate() {
        let at = start + skip_space(line, 0);
        start += line.len() + 1;
        let w = word(&s.code, at);
        if !matches!(w, "it" | "test") { continue; }
        let open = skip_space(&s.code, at + w.len());
        if s.code.get(open) != Some(&b'(') { continue; }
        defs.push(Symbol { name: test_name(&s.text[open + 1..]), sig: String::new(), line: (i + 1) as u32,
            text: at..close(&s.code, open), head: open, test: true });
    }
}

/// The first argument of a test call: a string up to its closing quote, or whatever else is there.
fn test_name(args: &str) -> String {
    let args = args.trim_start();
    let Some(quote @ ('\'' | '"' | '`')) = args.chars().next() else {
        return args.split(',').next().unwrap_or("").trim().chars().take(100).collect();
    };
    let mut escaped = false;
    args[1..].chars().take_while(|&c| {
        let end = c == quote && !escaped;
        escaped = c == '\\' && !escaped;
        !end
    }).take(100).collect()
}

/// A card's path as Git lists it. Cards name files from the session `folder`, or in full.
fn in_repo(repo: &Path, folder: &Path, path: &str) -> String {
    let file = Path::new(path);
    // A full path may be spelled through a link, unlike `repo`.
    let real = file.parent().filter(|_| file.is_absolute()).and_then(|dir| Some(dir.canonicalize().ok()?.join(file.file_name()?)));
    let mut full = PathBuf::new();
    for part in real.unwrap_or_else(|| folder.join(file)).components() {
        if part == Component::ParentDir { full.pop(); } else { full.push(part); }
    }
    slashed(&full.strip_prefix(repo).unwrap_or(&full).to_string_lossy())
}

/// A repo path as the session in `folder` names it.
fn from_folder(folder: &str, path: &str) -> String {
    if folder.is_empty() { return path.to_owned(); }
    match path.strip_prefix(folder).and_then(|p| p.strip_prefix('/')) {
        Some(inside) => inside.to_owned(),
        None => "../".repeat(folder.split('/').count()) + path,
    }
}

fn slashed(path: &str) -> String {
    if cfg!(windows) { path.replace('\\', "/") } else { path.to_owned() }
}
