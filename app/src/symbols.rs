//! Which functions, types and public API a patch changed, read straight from the patch.
//!
//! No parser, no language server and no model: each side of every hunk is scanned once for
//! declaration lines, so a file takes microseconds on the worker thread that already parses its
//! diff. The price is that only what the patch shows is seen (changed lines plus context). A body
//! edit is credited to the nearest declaration above it in the hunk, or to the hunk header's
//! function context when the server sends one, and is left out when neither is there.

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Function,
    Type,
    Const,
    Module,
}

/// How a symbol changed. The order is the order of importance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Delta {
    /// Its declaration is gone.
    Removed,
    /// Its signature (name, parameters, return type, generics) is different.
    Signature,
    /// It's new.
    Added,
    /// Only its body, members or docs changed.
    Body,
}

/// One changed symbol of a file.
#[derive(Clone, Debug, PartialEq)]
pub struct SymbolChange {
    /// The name, with its type when the patch shows it: `Backoff::next`, `Client.get`.
    pub name: String,
    pub kind: Kind,
    pub delta: Delta,
    /// Part of the file's public API (`pub`, `export`, a capitalised Go name, no leading `_`).
    pub public: bool,
    /// The signature before and after, whitespace-normalised, when the patch shows it.
    pub old: Option<String>,
    pub new: Option<String>,
    /// Where it shows in the diff: a 1-based line on the new side (its declaration, when the patch
    /// shows it), or on the old side when `old_side`, which only a removed symbol is.
    pub line: u32,
    pub old_side: bool,
}

impl SymbolChange {
    /// Callers outside the file may stop compiling or behave differently.
    pub fn breaking(&self) -> bool {
        self.public && matches!(self.delta, Delta::Removed | Delta::Signature)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lang {
    Rust,
    Script,
    Python,
    Go,
    Swift,
    Kotlin,
}

fn lang_of(file: &str) -> Option<Lang> {
    let ext = file.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    Some(match ext.as_str() {
        "rs" => Lang::Rust,
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => Lang::Script,
        "py" | "pyi" => Lang::Python,
        "go" => Lang::Go,
        "swift" => Lang::Swift,
        "kt" | "kts" => Lang::Kotlin,
        _ => return None,
    })
}

/// A declaration line, before its container is known.
#[derive(Debug, PartialEq)]
struct Decl<'a> {
    name: &'a str,
    kind: Kind,
    public: bool,
    /// Holds other declarations (a class, an `impl`), as opposed to being one.
    container: bool,
    /// Counts as a symbol of its own; a Rust `impl` only names the type it's for.
    declares: bool,
    /// Private inside its container (`private`, `fileprivate`, `#name`).
    private: bool,
}

fn ident(s: &str) -> &str {
    let end = s.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).unwrap_or(s.len());
    &s[..end]
}

/// Strips any of `words` (each followed by a space) from the front, repeatedly; says which it saw.
fn strip_words<'a>(mut s: &'a str, words: &[&str], seen: &mut Vec<&'static str>) -> &'a str {
    loop {
        let before = s;
        for &w in words {
            if let Some(rest) = s.strip_prefix(w)
                && let Some(rest) = rest.strip_prefix(' ')
            {
                seen.push(static_word(w));
                s = rest.trim_start();
            }
        }
        if s.len() == before.len() {
            return s;
        }
    }
}

/// The modifiers [`strip_words`] reports, as static strings so callers can test for them.
fn static_word(w: &str) -> &'static str {
    match w {
        "pub" => "pub",
        "export" => "export",
        "public" => "public",
        "open" => "open",
        "private" => "private",
        "fileprivate" => "fileprivate",
        "protected" => "protected",
        "internal" => "internal",
        _ => "",
    }
}

const NOT_METHODS: &[&str] = &[
    "if", "for", "while", "switch", "catch", "return", "function", "new", "await", "typeof", "else", "do", "try", "with",
    "super", "this", "throw", "yield", "delete", "void", "constructor_", "match", "loop", "when",
];

fn decl(lang: Lang, code: &str) -> Option<Decl<'_>> {
    let s = code.trim();
    if s.is_empty() {
        return None;
    }
    let mut seen = Vec::new();
    match lang {
        Lang::Rust => {
            // `pub(crate)` and friends are not the crate's public API.
            let (public, s) = match s.strip_prefix("pub") {
                Some(rest) if rest.starts_with(' ') => (true, rest.trim_start()),
                Some(rest) if rest.starts_with('(') => (false, rest.split_once(')')?.1.trim_start()),
                _ => (false, s),
            };
            let s = strip_words(s, &["default", "async", "unsafe", "extern \"C\"", "extern"], &mut seen);
            let s = s.strip_prefix("const ").filter(|r| r.starts_with("fn ") || r.starts_with("unsafe ")).unwrap_or(s);
            let s = strip_words(s, &["unsafe", "async", "extern \"C\""], &mut seen);
            let (kind, rest) = [
                ("fn ", Kind::Function),
                ("struct ", Kind::Type),
                ("enum ", Kind::Type),
                ("union ", Kind::Type),
                ("trait ", Kind::Type),
                ("type ", Kind::Type),
                ("const ", Kind::Const),
                ("static ", Kind::Const),
                ("mod ", Kind::Module),
                ("macro_rules! ", Kind::Function),
            ]
            .into_iter()
            .find_map(|(kw, kind)| s.strip_prefix(kw).map(|rest| (kind, rest)))
            .or_else(|| {
                // `impl<T> Trait for Type<T> {` names `Type`.
                let rest = s.strip_prefix("impl")?;
                if !(rest.starts_with(' ') || rest.starts_with('<')) {
                    return None;
                }
                let rest = skip_generics(rest.trim_start());
                let target = match rest.split_once(" for ") {
                    Some((_, t)) => t,
                    None => rest,
                };
                Some((Kind::Type, target.trim_start().trim_start_matches("dyn ")))
            })?;
            let rest = rest.strip_prefix("mut ").unwrap_or(rest);
            let name = ident(rest);
            if name.is_empty() || name == "_" {
                return None;
            }
            let is_impl = s.starts_with("impl");
            Some(Decl {
                name,
                kind,
                public,
                container: is_impl || s.starts_with("trait ") || s.starts_with("mod "),
                declares: !is_impl,
                private: false,
            })
        }
        Lang::Script => {
            let s = strip_words(s, &["export", "default", "declare", "abstract", "async"], &mut seen);
            let public = seen.contains(&"export");
            if let Some(rest) = s.strip_prefix("function").filter(|r| r.starts_with([' ', '*'])) {
                let name = ident(rest.trim_start_matches('*').trim_start());
                return (!name.is_empty()).then(|| d(name, Kind::Function, public));
            }
            for (kw, kind) in [("class ", Kind::Type), ("interface ", Kind::Type), ("enum ", Kind::Type), ("const enum ", Kind::Type), ("namespace ", Kind::Module)] {
                if let Some(rest) = s.strip_prefix(kw) {
                    let name = ident(rest);
                    return (!name.is_empty()).then(|| Decl { container: kind == Kind::Type && kw != "enum ", ..d(name, kind, public) });
                }
            }
            if let Some(rest) = s.strip_prefix("type ") {
                let name = ident(rest);
                let after = rest[name.len()..].trim_start();
                return (!name.is_empty() && (after.starts_with('=') || after.starts_with('<'))).then(|| d(name, Kind::Type, public));
            }
            // Only top-level bindings: locals inside bodies are not symbols.
            if code.starts_with(|c: char| !c.is_whitespace()) {
                for kw in ["const ", "let ", "var "] {
                    if let Some(rest) = s.strip_prefix(kw) {
                        let name = ident(rest);
                        let value = rest.split_once('=').map(|(_, v)| v.trim_start()).unwrap_or_default();
                        let is_fn = value.contains("=>") || value.starts_with("function") || value.starts_with("async");
                        return (!name.is_empty()).then(|| d(name, if is_fn { Kind::Function } else { Kind::Const }, public));
                    }
                }
                return None;
            }
            // A class member: `[modifiers] name(args): T {`.
            let mut seen = Vec::new();
            let s = strip_words(s, &["public", "private", "protected", "static", "readonly", "async", "override", "abstract", "get", "set"], &mut seen);
            let private = seen.iter().any(|w| matches!(*w, "private" | "protected")) || s.starts_with('#');
            let s = s.trim_start_matches('#').trim_start_matches('*');
            let name = ident(s);
            let after = s[name.len()..].trim_start();
            let after = if after.starts_with('<') { skip_generics(after) } else { after };
            // `test("…", () => {` and `run(x);` are calls: a method's list closes before its type or body.
            let looks_like_method = skip_group(after, '(', ')').is_some_and(|rest| rest.trim_start().starts_with([':', '{']))
                && s.trim_end().ends_with(['{', ';']);
            (!name.is_empty() && looks_like_method && !NOT_METHODS.contains(&name) && !name.starts_with(|c: char| c.is_ascii_digit()))
                .then(|| Decl { private, ..d(name, Kind::Function, true) })
        }
        Lang::Python => {
            let s = s.strip_prefix("async ").unwrap_or(s);
            let (kind, rest) = match s.strip_prefix("def ") {
                Some(r) => (Kind::Function, r),
                None => (Kind::Type, s.strip_prefix("class ")?),
            };
            let name = ident(rest);
            let dunder = name.starts_with("__") && name.ends_with("__");
            (!name.is_empty()).then(|| Decl { container: kind == Kind::Type, ..d(name, kind, dunder || !name.starts_with('_')) })
        }
        Lang::Go => {
            let exported = |n: &str| n.starts_with(|c: char| c.is_uppercase());
            if let Some(rest) = s.strip_prefix("func ") {
                // `func (r *T) Name(` keeps the receiver out of the name; the container gives it.
                let rest = if rest.starts_with('(') { rest.split_once(')')?.1.trim_start() } else { rest };
                let name = ident(rest);
                return (!name.is_empty()).then(|| d(name, Kind::Function, exported(name)));
            }
            if code.starts_with(|c: char| c.is_whitespace()) {
                return None;
            }
            for (kw, kind) in [("type ", Kind::Type), ("const ", Kind::Const), ("var ", Kind::Const)] {
                if let Some(rest) = s.strip_prefix(kw) {
                    let name = ident(rest);
                    return (!name.is_empty()).then(|| d(name, kind, exported(name)));
                }
            }
            None
        }
        Lang::Swift | Lang::Kotlin => {
            // `@objc func`, `@MainActor final class`: drop the attribute.
            let s = match s.strip_prefix('@') {
                Some(rest) => rest.split_once(' ')?.1.trim_start(),
                None => s,
            };
            let s = strip_words(
                s,
                &["public", "open", "internal", "private", "fileprivate", "protected", "static", "final", "override", "mutating", "nonmutating", "convenience", "required", "lazy", "data", "sealed", "abstract", "inline", "suspend", "operator", "infix", "inner", "value", "annotation", "companion"],
                &mut seen,
            );
            let restricted = seen.iter().any(|w| matches!(*w, "private" | "fileprivate" | "internal" | "protected"));
            let public = if lang == Lang::Swift { seen.iter().any(|w| matches!(*w, "public" | "open")) } else { !restricted };
            let words: &[(&str, Kind, bool)] = &[
                ("func ", Kind::Function, false),
                ("fun ", Kind::Function, false),
                ("init", Kind::Function, false),
                ("struct ", Kind::Type, true),
                ("class ", Kind::Type, true),
                ("enum ", Kind::Type, true),
                ("protocol ", Kind::Type, true),
                ("interface ", Kind::Type, true),
                ("object ", Kind::Type, true),
                ("extension ", Kind::Type, true),
                ("typealias ", Kind::Type, false),
                ("actor ", Kind::Type, true),
            ];
            // Swift's `class func` is a static member; Kotlin's `enum class` is a class.
            let s = s.strip_prefix("class ").filter(|r| r.starts_with("func ") || r.starts_with("var ")).unwrap_or(s);
            let s = s.strip_prefix("enum ").filter(|r| r.starts_with("class ")).unwrap_or(s);
            for &(kw, kind, container) in words {
                if let Some(rest) = s.strip_prefix(kw) {
                    if kw == "init" && !rest.starts_with(['(', '?', '<']) {
                        continue;
                    }
                    let rest = if kw == "fun " && rest.starts_with('<') { skip_generics(rest).trim_start() } else { rest };
                    // `fun Type.name(` extends `Type`; keep the last part.
                    let rest = if kw == "fun " { rest.split('(').next().and_then(|h| h.rsplit('.').next()).unwrap_or(rest) } else { rest };
                    let name = if kw == "init" { "init" } else { ident(rest) };
                    if name.is_empty() {
                        return None;
                    }
                    return Some(Decl { container, declares: kw != "extension ", private: restricted, ..d(name, kind, public) });
                }
            }
            None
        }
    }
}

/// A plain declaration.
fn d(name: &str, kind: Kind, public: bool) -> Decl<'_> {
    Decl { name, kind, public, container: false, declares: true, private: false }
}

/// Skips a leading `<...>` (nested) and the space after it.
fn skip_generics(s: &str) -> &str {
    if !s.starts_with('<') {
        return s;
    }
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return s[i + 1..].trim_start();
                }
            }
            _ => {}
        }
    }
    s
}

/// What follows the bracketed group `s` starts with, ignoring brackets in strings. `None` when it
/// doesn't start with `open` or doesn't close on this line.
fn skip_group(s: &str, open: char, close: char) -> Option<&str> {
    if !s.starts_with(open) {
        return None;
    }
    let mut depth = 0i32;
    let mut quote = None;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if !escaped && c == q {
                quote = None;
            }
            escaped = !escaped && c == '\\';
        } else if matches!(c, '"' | '\'' | '`') {
            quote = Some(c);
        } else if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(&s[i + c.len_utf8()..]);
            }
        }
    }
    None
}

/// `line` from the declaration on, when attributes or decorators share its line:
/// `#[inline] pub fn f() {`, `@Input() name() {`. The space before it stays, as the sign it's indented.
fn past_attributes(lang: Lang, line: &str) -> &str {
    let mut rest = line;
    loop {
        let s = rest.trim_start();
        let after = match lang {
            Lang::Rust => s.strip_prefix('#').and_then(|s| skip_group(s, '[', ']')),
            Lang::Script => s.strip_prefix('@').map(|s| {
                let s = s.trim_start_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.'));
                skip_group(s, '(', ')').unwrap_or(s)
            }),
            _ => None,
        };
        match after {
            // Nothing but attributes, or a comment after them: a note, as it was.
            Some(after) if after.trim().is_empty() || after.trim_start().starts_with("//") => return line,
            Some(after) => rest = after,
            None => return rest,
        }
    }
}

/// A comment, doc comment, attribute or decorator line.
fn is_note(lang: Lang, s: &str) -> bool {
    let s = s.trim_start();
    s.starts_with("//") || s.starts_with("/*") || s.starts_with('*') || s.starts_with("#[") || s.starts_with("#!")
        || (lang == Lang::Python && s.starts_with('#'))
        || (matches!(lang, Lang::Python | Lang::Script | Lang::Swift | Lang::Kotlin) && s.starts_with('@') && !s.contains(" func ") && !s.contains(" fun "))
}

/// The signature that starts at `stream[at]`: joined over up to 8 lines until its brackets
/// close, cut before the body, with whitespace normalised. Also says if any of its lines changed.
fn signature(lang: Lang, stream: &[Line<'_>], at: usize, kind: Kind) -> (String, bool) {
    let mut out = String::new();
    let mut changed = false;
    let mut depth = 0i32;
    // A parameter list has closed, so a later `=` or `:` starts the body.
    let mut closed = kind != Kind::Function;
    'lines: for (i, line) in stream.iter().skip(at).take(8).enumerate() {
        changed |= line.changed;
        let code = if i == 0 { past_attributes(lang, line.code) } else { line.code };
        let mut chars = code.trim().chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '(' | '[' => depth += 1,
                ')' | ']' => {
                    depth -= 1;
                    closed |= depth <= 0;
                }
                '{' | ';' if depth <= 0 => break 'lines,
                // `= expr` bodies end it; an arrow function keeps its `=>`.
                '=' if depth <= 0 && closed => {
                    if chars.peek() == Some(&'>') && kind == Kind::Function {
                        out.push_str("=>");
                    }
                    break 'lines;
                }
                ':' if depth <= 0 && closed && lang == Lang::Python => break 'lines,
                _ => {}
            }
            out.push(c);
        }
        if depth <= 0 && (lang == Lang::Python || kind != Kind::Function || !out.trim_end().ends_with(['>', ',', '('])) {
            break;
        }
        out.push(' ');
    }
    (normalize(lang, &out), changed)
}

fn normalize(lang: Lang, sig: &str) -> String {
    let mut out = String::with_capacity(sig.len());
    let mut space = false;
    for c in sig.chars() {
        if c.is_whitespace() {
            space = true;
            continue;
        }
        let tight_before = matches!(c, ')' | ']' | ',' | ':' | '>') && !(c == '>' && out.ends_with('-'));
        if space && !out.is_empty() && !out.ends_with(['(', '[', '<']) && !tight_before {
            out.push(' ');
        }
        space = false;
        out.push(c);
    }
    // A trailing comma before a closing bracket is formatting, not a change.
    let out = out.replace(",)", ")").replace(",]", "]");
    let out = if lang == Lang::Python { out.trim_end_matches(':').to_owned() } else { out };
    out.trim_end_matches(" where").trim().to_owned()
}

#[derive(Clone, Copy, Debug)]
struct Line<'a> {
    code: &'a str,
    changed: bool,
    /// 1-based line number on this side.
    number: u32,
    /// Where it sits on the new side: its own number for added and context lines, the new line
    /// right after it for a removed one. Lets a symbol that still exists point at the new file.
    new: u32,
}

fn indent(code: &str) -> usize {
    code.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Side {
    Old,
    New,
}

#[derive(Debug)]
struct Seen {
    kind: Kind,
    public: bool,
    signature: String,
    changed: bool,
    line: u32,
}

#[derive(Default)]
struct Found {
    order: Vec<String>,
    known: std::collections::HashSet<String>,
    old: HashMap<String, Seen>,
    new: HashMap<String, Seen>,
    /// Bodies touched, with the new-side line of the first touch.
    touched: HashMap<String, (Kind, bool, u32)>,
    /// Test functions, as far as the patch shows.
    tests: std::collections::HashSet<String>,
    /// Each symbol's lines on each side, kept only when [`patch_code`] asks.
    code: Option<HashMap<String, [String; 2]>>,
}

impl Found {
    fn keep(&mut self, key: &str, side: Side, line: &str) {
        if let Some(code) = &mut self.code {
            let text = &mut code.entry(key.to_owned()).or_default()[usize::from(side == Side::New)];
            text.push_str(line);
            text.push('\n');
        }
    }

    fn note(&mut self, key: &str) {
        if self.known.insert(key.to_owned()) {
            self.order.push(key.to_owned());
        }
    }
}

struct Open {
    indent: usize,
    key: String,
    kind: Kind,
    public: bool,
    container: bool,
    /// Its own name, to qualify what it holds.
    name: String,
}

fn qualify(lang: Lang, container: Option<&Open>, name: &str) -> String {
    match container {
        Some(c) if c.name != name => format!("{}{}{name}", c.name, if lang == Lang::Rust { "::" } else { "." }),
        _ => name.to_owned(),
    }
}

/// Scans one side of one hunk.
fn scan(lang: Lang, side: Side, stream: &[Line<'_>], context: Option<&str>, found: &mut Found) {
    let mut open: Vec<Open> = Vec::new();
    // The hunk header's function context, when the server sends one, encloses everything.
    if let Some(d) = context.and_then(|c| decl(lang, past_attributes(lang, c))) {
        let key = d.name.to_owned();
        open.push(Open { indent: 0, key: key.clone(), kind: d.kind, public: d.public, container: d.container, name: key });
    }
    let base = open.len();
    let mut doc_pending: Option<u32> = None;
    let mut marked_test = false;
    for (i, line) in stream.iter().enumerate() {
        let code = line.code;
        if code.trim().is_empty() {
            continue;
        }
        let depth = indent(code);
        let code = past_attributes(lang, code);
        let trimmed = code.trim_start();
        // A line at or left of an open declaration ends it, except closers like `}` and `)`.
        let closer = trimmed.starts_with(['}', ')', ']']) || trimmed == "end";
        while open.len() > base && open.last().is_some_and(|o| depth < o.indent || (depth == o.indent && !closer)) {
            open.pop();
        }
        let noted = line.code.trim_start();
        marked_test |= noted.starts_with("#[test") || noted.starts_with("#[cfg(test)");
        if is_note(lang, code) {
            if line.changed {
                doc_pending.get_or_insert(line.new);
            }
            continue;
        }
        let container = open.iter().rev().find(|o| o.container && o.indent < depth);
        if let Some(d) = decl(lang, code) {
            // Inside a function, nested helpers and closures belong to it.
            let enclosing_fn = open.iter().rev().find(|o| o.indent < depth && o.kind == Kind::Function);
            if let Some(outer) = enclosing_fn.filter(|_| lang != Lang::Python) {
                found.keep(&outer.key, side, code);
                if line.changed {
                    touch(found, enclosing_fn.map(|o| (o.key.clone(), o.kind, o.public)), line.new);
                }
                continue;
            }
            let name = qualify(lang, container, d.name);
            let test = std::mem::take(&mut marked_test)
                || (d.kind == Kind::Module && matches!(d.name, "tests" | "test"))
                || (lang == Lang::Python && d.name.starts_with("test_")) || (lang == Lang::Go && d.name.starts_with("Test"))
                || open.iter().any(|o| o.indent < depth && found.tests.contains(&o.key));
            if test {
                found.tests.insert(name.clone());
            }
            found.keep(&name, side, code);
            // A member is public when it and its type are.
            let public = d.public && !d.private && container.is_none_or(|c| c.public || c.kind == Kind::Module || lang == Lang::Rust);
            if d.declares {
                let (sig, changed) = signature(lang, stream, i, d.kind);
                found.note(&name);
                let map = if side == Side::Old { &mut found.old } else { &mut found.new };
                map.entry(name.clone()).or_insert(Seen { kind: d.kind, public, signature: sig, changed, line: line.number });
                if let Some(at) = doc_pending.take() {
                    touch(found, Some((name.clone(), d.kind, public)), at);
                }
            } else {
                doc_pending = None;
            }
            open.push(Open { indent: depth, key: name.clone(), kind: d.kind, public, container: d.container, name: d.name.to_owned() });
            continue;
        }
        doc_pending = None;
        if let Some(o) = open.last() {
            found.keep(&o.key, side, code);
        }
        if line.changed {
            let owner = open.last().map(|o| (o.key.clone(), o.kind, o.public));
            touch(found, owner, line.new);
        }
    }
}

fn touch(found: &mut Found, owner: Option<(String, Kind, bool)>, new_line: u32) {
    let Some((key, kind, public)) = owner else { return };
    found.note(&key);
    found.touched.entry(key).or_insert((kind, public, new_line));
}

/// Each symbol's lines in `patch`, before and after, and which symbols are tests. For patches that
/// hold only part of a file.
pub fn patch_code(file: &str, patch: &str) -> (HashMap<String, [String; 2]>, std::collections::HashSet<String>) {
    let Some(lang) = lang_of(file) else { return Default::default() };
    let found = read(lang, patch, true);
    (found.code.unwrap_or_default(), found.tests)
}

fn read(lang: Lang, patch: &str, keep_code: bool) -> Found {
    let mut found = Found { code: keep_code.then(HashMap::new), ..Found::default() };
    let mut hunk: Option<(Option<&str>, u32, u32)> = None;
    let mut old: Vec<Line<'_>> = Vec::new();
    let mut new: Vec<Line<'_>> = Vec::new();
    let flush = |hunk: Option<(Option<&str>, u32, u32)>, old: &mut Vec<Line<'_>>, new: &mut Vec<Line<'_>>, found: &mut Found| {
        if let Some((context, _, _)) = hunk {
            scan(lang, Side::Old, old, context, found);
            scan(lang, Side::New, new, context, found);
        }
        old.clear();
        new.clear();
    };
    for raw in patch.lines() {
        if let Some(header) = raw.strip_prefix("@@") {
            flush(hunk.take(), &mut old, &mut new, &mut found);
            let (ranges, context) = header.split_once("@@").unwrap_or((header, ""));
            let (old_start, new_start) = hunk_starts(ranges);
            let context = Some(context.trim()).filter(|c| !c.is_empty());
            hunk = Some((context, old_start, new_start));
            continue;
        }
        let Some((_, old_at, new_at)) = hunk.as_mut() else { continue };
        match raw.as_bytes().first() {
            Some(b'-') => {
                old.push(Line { code: &raw[1..], changed: true, number: *old_at, new: *new_at });
                *old_at += 1;
            }
            Some(b'+') => {
                new.push(Line { code: &raw[1..], changed: true, number: *new_at, new: *new_at });
                *new_at += 1;
            }
            Some(b'\\') => {}
            _ => {
                let code = raw.get(1..).unwrap_or_default();
                old.push(Line { code, changed: false, number: *old_at, new: *new_at });
                new.push(Line { code, changed: false, number: *new_at, new: *new_at });
                *old_at += 1;
                *new_at += 1;
            }
        }
    }
    flush(hunk, &mut old, &mut new, &mut found);
    found
}

/// The symbols `patch` (a unified diff of `file`) changed, most important first. Empty for
/// languages it can't read.
pub fn changed_symbols(file: &str, patch: &str) -> Vec<SymbolChange> {
    let Some(lang) = lang_of(file) else { return Vec::new() };
    let found = read(lang, patch, false);
    let mut out = Vec::new();
    for key in &found.order {
        let (before, after) = (found.old.get(key), found.new.get(key));
        let touched = found.touched.get(key);
        let change = |delta, kind, public, line, old_side| SymbolChange {
            name: key.clone(),
            kind,
            delta,
            public,
            old: before.map(|s| s.signature.clone()),
            new: after.map(|s| s.signature.clone()),
            line,
            old_side,
        };
        let item = match (before, after) {
            (Some(b), Some(a)) if b.signature != a.signature => Some(change(Delta::Signature, a.kind, a.public || b.public, a.line, false)),
            // It still exists, so it points at its declaration in the new file.
            (Some(b), Some(a)) if b.changed || a.changed || touched.is_some() => Some(change(Delta::Body, a.kind, a.public, a.line, false)),
            (Some(_), Some(_)) => None,
            (Some(b), None) if b.changed => Some(change(Delta::Removed, b.kind, b.public, b.line, true)),
            (None, Some(a)) if a.changed => Some(change(Delta::Added, a.kind, a.public, a.line, false)),
            // Its declaration is out of view: the first edited line, on the new side.
            _ => touched.map(|&(kind, public, line)| change(Delta::Body, kind, public, line, false)),
        };
        out.extend(item);
    }
    out.sort_by_key(|c| (!c.breaking(), c.delta, !c.public));
    out
}

/// The first old and new line numbers of a hunk header's ` -12,7 +12,9 ` part.
fn hunk_starts(ranges: &str) -> (u32, u32) {
    let start = |sign: char| {
        ranges.split_whitespace().find_map(|r| r.strip_prefix(sign)).and_then(|r| r.split(',').next()).and_then(|n| n.parse().ok()).unwrap_or(1u32)
    };
    (start('-'), start('+'))
}

/// Puts `changes` in reading order: where each one's line first shows in `patch`, top to
/// bottom, so an old-side line and a new-side line compare the way the diff shows them.
pub fn sort_by_line(patch: &str, changes: &mut [SymbolChange]) {
    if changes.len() < 2 {
        return;
    }
    let mut at: HashMap<(bool, u32), usize> = HashMap::new();
    let (mut old, mut new) = (None::<u32>, 0u32);
    for (i, raw) in patch.lines().enumerate() {
        if let Some(header) = raw.strip_prefix("@@") {
            let (o, n) = hunk_starts(header.split_once("@@").map_or(header, |(r, _)| r));
            (old, new) = (Some(o), n);
            continue;
        }
        let Some(o) = old.as_mut() else { continue }; // `---`/`+++` file headers
        match raw.as_bytes().first() {
            Some(b'-') => {
                at.entry((true, *o)).or_insert(i);
                *o += 1;
            }
            Some(b'+') => {
                at.entry((false, new)).or_insert(i);
                new += 1;
            }
            Some(b'\\') => {}
            _ => {
                at.entry((true, *o)).or_insert(i);
                at.entry((false, new)).or_insert(i);
                *o += 1;
                new += 1;
            }
        }
    }
    changes.sort_by_key(|c| at.get(&(c.old_side, c.line)).copied().unwrap_or(usize::MAX));
}

/// Totals for a file or a whole diff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub breaking: usize,
    pub added: usize,
    pub removed: usize,
    pub signature: usize,
    pub body: usize,
}

impl Tally {
    pub fn of<'a>(changes: impl IntoIterator<Item = &'a SymbolChange>) -> Tally {
        let mut t = Tally::default();
        for c in changes {
            t.breaking += usize::from(c.breaking());
            match c.delta {
                Delta::Added => t.added += 1,
                Delta::Removed => t.removed += 1,
                Delta::Signature => t.signature += 1,
                Delta::Body => t.body += 1,
            }
        }
        t
    }

    pub fn total(&self) -> usize {
        self.added + self.removed + self.signature + self.body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(changes: &[SymbolChange]) -> Vec<(&str, Delta, bool)> {
        changes.iter().map(|c| (c.name.as_str(), c.delta, c.public)).collect()
    }

    #[test]
    fn rust_signature_change_is_breaking_and_body_edits_are_credited() {
        let patch = "--- a/src/net/backoff.rs\n+++ b/src/net/backoff.rs\n@@ -1,22 +1,24 @@\n use std::time::Duration;\n \n-/// How long to wait before trying a request again.\n+/// How long to wait before trying again, with jitter so clients spread out.\n pub struct Backoff {\n     base: Duration,\n     max: Duration,\n     attempt: u32,\n+    jitter: f32,\n }\n \n impl Backoff {\n     pub fn new(base: Duration, max: Duration) -> Backoff {\n-        Backoff { base, max, attempt: 0 }\n+        Backoff { base, max, attempt: 0, jitter: 0.2 }\n     }\n \n-    /// The wait before the next attempt.\n-    pub fn next(&mut self) -> Duration {\n-        let wait = self.base * 2u32.pow(self.attempt);\n+    /// The wait before the next attempt, give or take `jitter` of it.\n+    pub fn next(&mut self, roll: f32) -> Duration {\n+        let wait = self.base.saturating_mul(2u32.saturating_pow(self.attempt));\n         self.attempt += 1;\n-        wait.min(self.max)\n+        wait.min(self.max).mul_f32(1.0 + self.jitter * (roll * 2.0 - 1.0))\n     }\n \n     pub fn reset(&mut self) {\n         self.attempt = 0;\n     }\n }\n";
        let c = changed_symbols("src/net/backoff.rs", patch);
        assert_eq!(
            names(&c),
            vec![("Backoff::next", Delta::Signature, true), ("Backoff", Delta::Body, true), ("Backoff::new", Delta::Body, true)]
        );
        assert!(c[0].breaking());
        assert_eq!(c[0].old.as_deref(), Some("pub fn next(&mut self) -> Duration"));
        assert_eq!(c[0].new.as_deref(), Some("pub fn next(&mut self, roll: f32) -> Duration"));
        assert_eq!((c[0].line, c[0].old_side), (17, false));
        assert!(c.iter().all(|s| s.name != "Backoff::reset"), "context-only functions are left out");
        // Body changes point at the declaration in the new file, even when only old lines changed.
        assert_eq!((c[1].line, c[1].old_side), (4, false), "pub struct Backoff");
        assert_eq!((c[2].line, c[2].old_side), (12, false), "pub fn new");
    }

    #[test]
    fn rust_added_removed_and_crate_private() {
        let patch = "@@ -1,6 +1,6 @@\n-pub fn old_api(x: u32) -> u32 {\n-    x\n-}\n+pub(crate) fn helper() {}\n+pub async fn fresh(y: &str) -> Result<(), Error> {\n+    todo!()\n+}\n";
        let c = changed_symbols("lib.rs", patch);
        assert_eq!(
            names(&c),
            vec![("old_api", Delta::Removed, true), ("fresh", Delta::Added, true), ("helper", Delta::Added, false)]
        );
        assert!(c[0].breaking() && !c[1].breaking());
        assert_eq!((c[0].line, c[0].old_side), (1, true));
    }

    #[test]
    fn reformatting_a_signature_is_not_a_signature_change() {
        let patch = "@@ -1,4 +1,8 @@\n-pub fn load(ep: &Endpoint, session: &str) -> Result<Vec<Turn>, String> {\n+pub fn load(\n+    ep: &Endpoint,\n+    session: &str,\n+) -> Result<Vec<Turn>, String> {\n     let x = 1;\n-    x\n+    x + 1\n }\n";
        let c = changed_symbols("model.rs", patch);
        assert_eq!(names(&c), vec![("load", Delta::Body, true)]);
    }

    #[test]
    fn typescript_exports_and_methods() {
        let patch = "--- a/web/fetch.ts\n+++ b/web/fetch.ts\n@@ -1,12 +1,15 @@\n-export async function fetchWithRetry(url: string, tries = 3): Promise<Response> {\n+import { Backoff } from \"./backoff\"\n+\n+export async function fetchWithRetry(url: string, tries = 5): Promise<Response> {\n+  const backoff = new Backoff(100, 5_000)\n   for (let i = 0; i < tries; i++) {\n     const res = await fetch(url)\n     if (res.ok) return res\n-    await sleep(250)\n+    await sleep(backoff.next(Math.random()))\n   }\n   throw new Error(`${url} failed ${tries} times`)\n }\n \n export class Client {\n   private cache = new Map()\n-  get(path: string): Promise<Res> {\n+  get(path: string, opts?: Opts): Promise<Res> {\n     return this.send(path)\n   }\n }\n";
        let c = changed_symbols("web/fetch.ts", patch);
        assert_eq!(
            names(&c),
            vec![("fetchWithRetry", Delta::Signature, true), ("Client.get", Delta::Signature, true)]
        );
        assert_eq!(c[0].new.as_deref(), Some("export async function fetchWithRetry(url: string, tries = 5): Promise<Response>"));
    }

    #[test]
    fn attributes_on_the_declaration_line_are_not_part_of_it() {
        let c = changed_symbols("a.rs", "@@ -1,6 +1,3 @@\n impl R {\n-    #[inline]\n-    pub fn ok(&self) -> bool {\n-        self.inner()\n-    }\n+    #[inline] #[doc = \"a ] b\"] pub fn ok(&self) -> bool { self.inner() }\n }\n");
        assert_eq!(names(&c), vec![("R::ok", Delta::Body, true)]);
        assert_eq!(names(&changed_symbols("a.rs", "@@ -1 +1,2 @@\n x\n+#[derive(Clone)] pub struct Point {\n")), vec![("Point", Delta::Added, true)]);
        let c = changed_symbols("a.ts", "@@ -1,4 +1,4 @@\n @Component({ tag: 'x' }) export class View {\n-  @on('click') press(at: Point) {\n+  @on('click') press(at: Point, twice = false) {\n     go()\n   }\n");
        assert_eq!(names(&c), vec![("View.press", Delta::Signature, true)]);
    }

    #[test]
    fn typescript_calls_are_not_methods() {
        let c = changed_symbols("a.test.ts", "@@ -1,2 +1,9 @@\n describe(\"lock\", () => {\n+  test(\"breaks (stale) locks\", async () => {\n+    expect(hit).toBe(true);\n+    run(hit);\n+  })\n+  each([1, 2])(\"n\", function () {\n+  })\n })\n");
        assert_eq!(names(&c), vec![]);
        let c = changed_symbols("a.ts", "@@ -1,2 +1,6 @@\n export class Client {\n+  send(url = \"(\", go = () => 1): Promise<void> {\n+  }\n+  close<T>(why: T) {\n+  }\n }\n@@ -9 +13,2 @@\n export interface Port {\n+  read(n: number): string;\n");
        assert_eq!(names(&c), vec![("Client.send", Delta::Added, true), ("Client.close", Delta::Added, true), ("Port.read", Delta::Added, true)]);
    }

    #[test]
    fn python_privacy_and_classes() {
        let c = changed_symbols("k.rs", "@@ -1 +1 @@\n-pub const MAX: usize = 1;\n+pub const MAX: usize = 2;\n");
        assert_eq!(names(&c), vec![("MAX", Delta::Body, true)], "a new value is not a new signature");
        let c = changed_symbols("a.ts", "@@ -1 +1 @@\n-export const add = (a: number) => a + 1\n+export const add = (a: number) => a + 2\n");
        assert_eq!(names(&c), vec![("add", Delta::Body, true)]);
        let patch = "@@ -1,8 +1,9 @@\n class Store:\n-    def get(self, key):\n+    def get(self, key, default=None):\n         return self._data[key]\n \n     def _load(self):\n-        pass\n+        return {}\n+\n+def helper(): pass\n";
        let c = changed_symbols("store.py", patch);
        assert_eq!(
            names(&c),
            vec![("Store.get", Delta::Signature, true), ("helper", Delta::Added, true), ("Store._load", Delta::Body, false)]
        );
    }

    #[test]
    fn go_receivers_and_exported_names() {
        let patch = "@@ -1,5 +1,5 @@\n type Server struct {\n-\taddr string\n+\taddr  string\n+\tdebug bool\n }\n-func (s *Server) Start() error {\n+func (s *Server) Start(ctx context.Context) error {\n \treturn nil\n }\n";
        let c = changed_symbols("server.go", patch);
        assert_eq!(names(&c), vec![("Start", Delta::Signature, true), ("Server", Delta::Body, true)]);
    }

    #[test]
    fn swift_public_and_private_members() {
        let patch = "@@ -1,6 +1,6 @@\n public struct Cache {\n-    public func value(for key: String) -> Data? {\n+    public func value(for key: String) async -> Data? {\n         nil\n     }\n-    private func evict() {}\n+    private func evict(all: Bool) {}\n }\n";
        let c = changed_symbols("Cache.swift", patch);
        assert_eq!(names(&c), vec![("Cache.value", Delta::Signature, true), ("Cache.evict", Delta::Signature, false)]);
        assert!(c[0].breaking() && !c[1].breaking());
    }

    #[test]
    fn swift_enums_and_kotlin_classes() {
        let c = changed_symbols("Mode.swift", "@@ -1,2 +1,3 @@\n-enum Mode {\n+public enum Mode {\n     case a\n+    case b\n");
        assert_eq!(names(&c), vec![("Mode", Delta::Signature, true)]);
        let patch = "@@ -1,4 +1,4 @@\n data class User(val id: Int) {\n-    fun label(): String = id.toString()\n+    fun label(prefix: String): String = prefix + id\n     private fun hidden() {}\n }\n";
        let c = changed_symbols("User.kt", patch);
        assert_eq!(names(&c), vec![("User.label", Delta::Signature, true)]);
    }

    #[test]
    fn unsupported_files_and_hunk_context() {
        assert!(changed_symbols("config/retry.toml", "@@ -1 +1 @@\n-a = 1\n+a = 2\n").is_empty());
        assert!(lang_of("README.md").is_none() && lang_of("a/b.tsx").is_some());
        // Git's function context names the enclosing function when its signature is out of view.
        let c = changed_symbols("a.rs", "@@ -40,3 +40,3 @@ pub fn run(cfg: &Config) {\n     let a = 1;\n-    go(a)\n+    go(a + 1)\n");
        assert_eq!(names(&c), vec![("run", Delta::Body, true)]);
        assert_eq!((c[0].line, c[0].old_side), (41, false), "a symbol that still exists points at the new file");
        // Only a line removed: it points at the new line where the removal sits.
        let c = changed_symbols("a.rs", "@@ -40,4 +40,3 @@ pub fn run(cfg: &Config) {\n     let a = 1;\n-    log(a);\n     go(a)\n }\n");
        assert_eq!(names(&c), vec![("run", Delta::Body, true)]);
        assert_eq!((c[0].line, c[0].old_side), (41, false));
    }

    #[test]
    fn tally_counts_each_kind() {
        let patch = "@@ -1,2 +1,2 @@\n-pub fn a() {}\n-fn b() {}\n+pub fn c() {}\n+fn b(x: u8) {}\n";
        let t = Tally::of(&changed_symbols("x.rs", patch));
        assert_eq!(t, Tally { breaking: 1, added: 1, removed: 1, signature: 1, body: 0 });
        assert_eq!(t.total(), 3);
    }

    #[test]
    fn reading_order_follows_the_diff_across_both_sides() {
        let patch = "--- a/lib.rs\n+++ b/lib.rs\n@@ -1,6 +1,6 @@\n-pub fn old_api(x: u32) -> u32 {\n-    x\n-}\n+pub(crate) fn helper() {}\n+pub async fn fresh(y: &str) -> Result<(), Error> {\n+    todo!()\n+}\n";
        let mut c = changed_symbols("lib.rs", patch);
        sort_by_line(patch, &mut c);
        assert_eq!(c.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["old_api", "helper", "fresh"]);
        // A doc edit (old side), a body edit (old side) and a new signature (new side), top to bottom.
        let patch = "@@ -1,22 +1,24 @@\n use std::time::Duration;\n \n-/// How long to wait before trying a request again.\n+/// How long to wait before trying again, with jitter so clients spread out.\n pub struct Backoff {\n     base: Duration,\n     max: Duration,\n     attempt: u32,\n+    jitter: f32,\n }\n \n impl Backoff {\n     pub fn new(base: Duration, max: Duration) -> Backoff {\n-        Backoff { base, max, attempt: 0 }\n+        Backoff { base, max, attempt: 0, jitter: 0.2 }\n     }\n \n-    /// The wait before the next attempt.\n-    pub fn next(&mut self) -> Duration {\n+    /// The wait before the next attempt, give or take `jitter` of it.\n+    pub fn next(&mut self, roll: f32) -> Duration {\n         self.attempt += 1;\n     }\n }\n";
        let mut c = changed_symbols("backoff.rs", patch);
        sort_by_line(patch, &mut c);
        assert_eq!(c.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Backoff", "Backoff::new", "Backoff::next"]);
        // A line the patch doesn't show goes last instead of panicking.
        let mut c = vec![SymbolChange { line: 999, ..c[0].clone() }, c[2].clone()];
        sort_by_line(patch, &mut c);
        assert_eq!(c[1].line, 999);
    }

    #[test]
    fn large_patches_stay_fast() {
        let mut patch = String::from("@@ -1,40000 +1,40000 @@\n");
        for i in 0..20_000 {
            patch.push_str(&format!("-pub fn f{i}(a: u32) -> u32 {{\n+pub fn f{i}(a: u64) -> u64 {{\n     a\n }}\n"));
        }
        let start = std::time::Instant::now();
        let c = changed_symbols("big.rs", &patch);
        assert_eq!(c.len(), 20_000);
        assert!(start.elapsed() < std::time::Duration::from_secs(2), "took {:?}", start.elapsed());
    }
}
