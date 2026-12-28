//! Which functions, types and public API a patch changed, read straight from the patch.
//!
//! No parser, no language server and no model: each side of every hunk is scanned once for
//! declaration lines, so a file takes microseconds on the worker thread that already parses its
//! diff. The price is that only what the patch shows is seen (changed lines plus context). A body
//! edit is credited to the nearest declaration above it in the hunk, or to the hunk header's
//! function context when the server sends one, and is left out when neither is there.

use std::collections::{HashMap, HashSet, VecDeque};

mod lex;

use lex::{Lexed, lex};

/// A signature is read over at most this many lines, so a hunk stays linear to scan.
const SIGNATURE_LINES: usize = 64;
/// And kept to about this many bytes, so a minified line isn't copied over and over.
const SIGNATURE_BYTES: usize = 4096;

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
    /// The name, with its type when the patch shows it: `Backoff::next`, `Client.get`. A second of
    /// the same name also says which it is: `E::from (From<Y>)`, `C.send (2)`.
    pub name: String,
    /// The trait of the Rust `impl` it's in, or empty.
    pub of: String,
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
    /// The name without the trait that tells it from a namesake.
    pub fn plain_name(&self) -> &str {
        let labelled = || self.name.strip_suffix(')')?.strip_suffix(self.of.as_str())?.strip_suffix(" (");
        if self.of.is_empty() { &self.name } else { labelled().unwrap_or(&self.name) }
    }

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
    /// The type it belongs to, named on the line itself: a Go receiver.
    owner: Option<&'a str>,
    /// The trait a Rust `impl` is for.
    of: String,
    /// A script's top-level `const`, `let` or `var`.
    bound: bool,
    /// Looks like a script's class or object member.
    method: bool,
    /// A trait or protocol, whose members are as visible as it is.
    lends: bool,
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
            let s = strip_words(s, &["default", "async", "unsafe", "extern"], &mut seen);
            let s = s.strip_prefix("const ").filter(|r| r.starts_with("fn ") || r.starts_with("unsafe ")).unwrap_or(s);
            let s = strip_words(s, &["unsafe", "async", "extern"], &mut seen);
            // The `"C"` of `extern "C" fn`.
            let s = s.strip_prefix('"').and_then(|r| r.split_once('"')).map_or(s, |(_, r)| r.trim_start());
            let mut of = String::new();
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
                    Some((t, target)) => {
                        of = trait_name(t);
                        target
                    }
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
                owner: None,
                of,
                bound: false,
                method: false,
                lends: s.starts_with("trait "),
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
                        // Whether it's a function is up to its value: [`binds_function`].
                        return (!name.is_empty()).then(|| Decl { bound: true, ..d(name, Kind::Const, public) });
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
            // Its parameter list may close lines further on: [`declares_method`].
            (!name.is_empty() && after.starts_with(['(', '<']) && !NOT_METHODS.contains(&name) && !name.starts_with(|c: char| c.is_ascii_digit()))
                .then(|| Decl { private, method: true, ..d(name, Kind::Function, true) })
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
            if let Some(rest) = s.strip_prefix("func ") {
                // `func (r *T[K]) Name(` belongs to `T`.
                let (owner, rest) = match rest.strip_prefix('(') {
                    Some(rest) => {
                        let (receiver, rest) = rest.split_once(')')?;
                        let kind = receiver.split('[').next().unwrap_or_default().trim_end();
                        (kind.rsplit([' ', '*']).next().filter(|t| !t.is_empty()), rest.trim_start())
                    }
                    None => (None, rest),
                };
                let name = ident(rest);
                return (!name.is_empty()).then(|| Decl { owner, ..d(name, Kind::Function, exported(name)) });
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
                    return Some(Decl { container, declares: kw != "extension ", private: restricted, lends: kw == "protocol ", ..d(name, kind, public) });
                }
            }
            None
        }
    }
}

/// A plain declaration.
fn d(name: &str, kind: Kind, public: bool) -> Decl<'_> {
    Decl { name, kind, public, container: false, declares: true, private: false, owner: None, of: String::new(), bound: false, method: false, lends: false }
}

/// `fmt::Display` as `Display`, so writing the path out differently changes nothing. Generic
/// arguments tell `From<X>` from `From<Y>`.
fn trait_name(s: &str) -> String {
    let s = s.trim().trim_start_matches('!');
    let (path, generics) = s.split_at(s.find('<').unwrap_or(s.len()));
    let path = path.trim_end().rsplit("::").next().unwrap_or(path);
    normalize(Lang::Rust, &format!("{path}{generics}")).replace(",>", ">")
}

/// The header of the Rust `impl` that starts at byte `col` of line `at`, on one line up to its
/// body, as rustfmt may break it anywhere.
fn impl_header(lexed: &Lexed, at: usize, col: usize) -> String {
    let mut out = String::new();
    let (mut angle, mut last) = (0i32, ' ');
    for (i, line) in lexed.code.iter().enumerate().skip(at).take(SIGNATURE_LINES) {
        for c in line[if i == at { col } else { 0 }..].trim().chars() {
            match c {
                '<' => angle += 1,
                // Not the arrow of `Fn() -> T`.
                '>' if last != '-' => angle -= 1,
                // A `{` inside `<>` is a const argument.
                '{' if angle <= 0 => return out,
                _ => {}
            }
            last = c;
            out.push(c);
        }
        if out.len() > SIGNATURE_BYTES {
            break;
        }
        out.push(' ');
    }
    out
}

/// Whether a line of lexed code opens a Rust `impl`.
fn opens_impl(code: &str) -> bool {
    let s = code.trim_start();
    let s = s.strip_prefix("unsafe ").unwrap_or(s);
    s.strip_prefix("impl").is_some_and(|r| r.is_empty() || r.starts_with([' ', '<']))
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

/// What follows the bracketed group `s` starts with, in lexed code. `None` when it doesn't start
/// with `open` or doesn't close on this line.
fn skip_group(s: &str, open: char, close: char) -> Option<&str> {
    if !s.starts_with(open) {
        return None;
    }
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        if c == open {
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

/// Where the declaration starts in a lexed line, past attributes or decorators that share it:
/// `#[inline] pub fn f() {`, `@Input() name() {`. The space before it stays, as the sign it's indented.
fn past_attributes(lang: Lang, line: &str) -> usize {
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
            // Nothing but attributes: a note.
            Some(after) if after.trim().is_empty() => return 0,
            Some(after) => rest = after,
            None => return line.len() - rest.len(),
        }
    }
}

/// A line of lexed code that is only comment, or an attribute or decorator.
fn is_note(lang: Lang, code: &str) -> bool {
    let s = code.trim_start();
    s.is_empty() || s.starts_with("#[") || s.starts_with("#!")
        || (matches!(lang, Lang::Python | Lang::Script | Lang::Swift | Lang::Kotlin) && s.starts_with('@') && !s.contains(" func ") && !s.contains(" fun "))
}

/// Where the next thing starts after byte `col` of line `line`, over blank and comment lines.
fn next_code(lexed: &Lexed, line: usize, col: usize) -> Option<(usize, usize)> {
    lexed.code.iter().enumerate().skip(line).take(SIGNATURE_LINES).find_map(|(i, code)| {
        let from = if i == line { col } else { 0 };
        // By bytes, as one past the last may be inside a character.
        let at = code.as_bytes().get(from..)?.iter().position(|b| !b.is_ascii_whitespace() && b & 0xC0 != 0x80)?;
        Some((i, from + at))
    })
}

/// Where the value bound after byte `col` of line `at`, past the name, starts, when it is itself a
/// function: an arrow, `async` or `function`. A call that only takes one, as `create((set) => …)`
/// does, is not.
fn bound_function(lexed: &Lexed, at: usize, col: usize) -> Option<(usize, usize)> {
    let byte = |(i, j): (usize, usize)| lexed.code[i].as_bytes().get(j).copied().unwrap_or(b' ');
    let rest = |(i, j): (usize, usize)| &lexed.code[i][j..];
    // The `=` that starts the value, past any type written for it.
    let mut pos = (at, col);
    let value = loop {
        let p = next_code(lexed, pos.0, pos.1)?;
        // A binding with no value and no `;` ends where the next statement starts.
        let next_statement = p.0 > pos.0 && p.1 == 0 && byte(p).is_ascii_alphabetic();
        if next_statement || p.0 - at >= SIGNATURE_LINES {
            return None;
        }
        pos = match byte(p) {
            b'(' | b'[' | b'{' => match lexed.close(p) {
                Some((i, j)) => (i, j + 1),
                None => return None,
            },
            b';' => return None,
            b'=' if rest(p).starts_with("=>") => (p.0, p.1 + 2),
            b'=' => break (p.0, p.1 + 1),
            _ => (p.0, p.1 + 1),
        };
    };
    let start = next_code(lexed, value.0, value.1)?;
    is_function(lexed, start).then_some(start)
}

/// Whether the expression at `p` is a function.
fn is_function(lexed: &Lexed, mut p: (usize, usize)) -> bool {
    let byte = |(i, j): (usize, usize)| lexed.code[i].as_bytes().get(j).copied().unwrap_or(b' ');
    let rest = |(i, j): (usize, usize)| &lexed.code[i][j..];
    let word = ident(rest(p));
    if word == "function" {
        return true;
    }
    if word == "async" {
        // `async (`, `async x =>`; `async(…)` without a space is a call.
        return rest(p)[word.len()..].starts_with([' ', '<']) || rest(p).trim_end() == "async";
    }
    if !word.is_empty() {
        return rest(p)[word.len()..].trim_start().starts_with("=>");
    }
    // `<T,>(x: T) => x`
    if byte(p) == b'<' {
        let after = skip_generics(rest(p));
        if after.len() == rest(p).len() {
            return false;
        }
        p.1 = lexed.code[p.0].len() - after.len();
    }
    if byte(p) != b'(' {
        return false;
    }
    let Some((i, j)) = lexed.close(p) else { return false };
    let Some(mut p) = next_code(lexed, i, j + 1) else { return false };
    if rest(p).starts_with("=>") {
        return true;
    }
    if byte(p) != b':' {
        return false;
    }
    // A return type, then the arrow.
    loop {
        let Some(next) = next_code(lexed, p.0, p.1 + 1).filter(|next| next.0 - p.0 < 2) else { return false };
        p = match byte(next) {
            b'(' | b'[' | b'{' => match lexed.close(next) {
                Some(end) => end,
                None => return false,
            },
            b';' => return false,
            b'=' => return rest(next).starts_with("=>"),
            _ => next,
        };
    }
}

/// Finishes reading a script's binding or member, which takes more than its line: whether it binds
/// a function, holds members, or is a method at all. Also says where a bound function's value starts.
fn settle<'a>(lexed: &Lexed, at: usize, from: usize, mut d: Decl<'a>) -> Option<(Decl<'a>, Option<(usize, usize)>)> {
    let mut body_from = None;
    if d.bound || d.method {
        // Both look on from the name, over as many lines as it takes.
        let end = from + lexed.code[at][from..].find(d.name).map_or(0, |i| i + d.name.len());
        if d.bound {
            body_from = bound_function(lexed, at, end);
            if body_from.is_some() {
                d.kind = Kind::Function;
            }
            // An object, or a call that is handed one, holds its methods.
            d.container = body_from.is_none();
        }
        if d.method && !declares_method(lexed, at, end) {
            return None;
        }
    }
    Some((d, body_from))
}

/// Whether the method name ending before byte `col` of line `at` opens a parameter list that
/// closes before a type or a body, wrapped over lines or not. `run(x);` is a call.
fn declares_method(lexed: &Lexed, at: usize, col: usize) -> bool {
    let Some(rest) = lexed.code[at].get(col..) else { return false };
    let mut rest = rest.trim_start();
    if rest.starts_with('<') {
        rest = skip_generics(rest);
    }
    if !rest.starts_with('(') {
        return false;
    }
    let open = (at, lexed.code[at].len() - rest.len());
    let Some((line, end)) = lexed.close(open).filter(|(line, _)| line - at < SIGNATURE_LINES) else { return false };
    let code = &lexed.code[line];
    code[end + 1..].trim_start().starts_with([':', '{']) && code.trim_end().ends_with(['{', ';'])
}

/// The signature that starts at byte `col` of line `at`: joined over the lines until its brackets
/// close, cut before the body, without comments and with whitespace normalised. Also says if any
/// of its lines changed. Nothing before `body_from` can start the body: the arrows of a type written
/// for a binding don't.
fn signature(lang: Lang, stream: &[Line<'_>], lexed: &Lexed, at: usize, col: usize, kind: Kind, body_from: Option<(usize, usize)>) -> (String, bool) {
    let mut out: Vec<u8> = Vec::new();
    let mut changed = false;
    let mut depth = 0i32;
    // A parameter list has closed, so a later `=` or `:` starts the body.
    let mut closed = kind != Kind::Function;
    let mut clause = false;
    'lines: for (i, line) in stream.iter().enumerate().skip(at).take(SIGNATURE_LINES) {
        changed |= line.changed;
        let from = if i == at { col } else { 0 };
        let (code, raw) = (&lexed.code[i].as_bytes()[from..], &line.code.as_bytes()[from..]);
        for (j, (&c, &text)) in code.iter().zip(raw).enumerate() {
            let typed = body_from.is_some_and(|start| (i, from + j) < start);
            match c {
                b'(' | b'[' => depth += 1,
                b')' | b']' => {
                    depth -= 1;
                    closed |= depth <= 0;
                }
                b'{' | b';' if depth <= 0 && !typed => break 'lines,
                // `= expr` bodies end it; an arrow function keeps its `=>`.
                b'=' if depth <= 0 && closed && !typed => {
                    if code.get(j + 1) == Some(&b'>') && kind == Kind::Function {
                        out.extend_from_slice(b"=>");
                    }
                    break 'lines;
                }
                b':' if depth <= 0 && closed && lang == Lang::Python => break 'lines,
                _ => {}
            }
            // Comments are blank in the code, strings are not.
            out.push(if c == b' ' { b' ' } else { text });
        }
        if out.len() > SIGNATURE_BYTES {
            break;
        }
        if depth <= 0 && body_from.is_none_or(|start| start.0 <= i) {
            if lang == Lang::Python || kind != Kind::Function {
                break;
            }
            let so_far = out.trim_ascii_end();
            let next = lexed.code[i + 1..].iter().take(8).map(|l| l.trim_start()).find(|l| !l.is_empty()).unwrap_or_default();
            clause |= next == "where" || next.starts_with("where ");
            let runs_on = [&b","[..], b"(", b"->", b":"].iter().any(|end| so_far.ends_with(end))
                || ["->", ":", "|", "&", "{"].iter().any(|start| next.starts_with(start));
            if !runs_on && !clause {
                break;
            }
        }
        out.push(b' ');
    }
    (normalize(lang, &String::from_utf8_lossy(&out)), changed)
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
    out.trim().trim_end_matches(" where").trim_end_matches(',').to_owned()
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

/// A declaration as one side of the patch shows it.
#[derive(Debug)]
struct Seen {
    signature: String,
    changed: bool,
    /// Its line is unchanged, but the other side reads it as comment or string text.
    hidden: bool,
    line: u32,
    /// The new-side number of an unchanged line, which both sides share.
    shared: Option<u32>,
}

/// One declaration on one side, or the one a hunk header names.
struct Sym {
    name: String,
    of: String,
    kind: Kind,
    public: bool,
    side: Side,
    /// `None` when its declaration is out of view.
    decl: Option<Seen>,
    /// Its body was touched, at this new-side line first.
    touched: Option<u32>,
}

#[derive(Default)]
struct Found {
    syms: Vec<Sym>,
    /// Test functions, as far as the patch shows.
    tests: HashSet<String>,
    /// Nothing in a test file is API.
    test_file: bool,
    /// The names a script's export lists give, before and after.
    exports: [HashSet<String>; 2],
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

    fn touch(&mut self, owner: &mut Open, side: Side, new_line: u32) {
        let id = *owner.id.get_or_insert_with(|| {
            // An `impl` stands for its type, whichever trait it's for.
            let of = if owner.declares { owner.of.clone() } else { String::new() };
            self.syms.push(Sym { name: owner.full.clone(), of, kind: owner.kind, public: owner.public, side, decl: None, touched: None });
            self.syms.len() - 1
        });
        self.syms[id].touched.get_or_insert(new_line);
    }
}

/// What [`patch_code`] and the tests of a patch call a symbol: its name, and its trait.
pub fn code_key(name: &str, of: &str) -> String {
    if of.is_empty() { name.to_owned() } else { format!("{name} ({of})") }
}

struct Open {
    indent: usize,
    /// With its type: `Backoff::next`.
    full: String,
    of: String,
    /// Its [`code_key`].
    key: String,
    kind: Kind,
    public: bool,
    container: bool,
    /// Is a symbol itself, unlike an `impl`.
    declares: bool,
    /// Its members are as visible as it is.
    lends: bool,
    /// Its own name, to qualify what it holds.
    name: String,
    /// Where it is in [`Found::syms`], once it is there.
    id: Option<usize>,
}

fn qualify(lang: Lang, container: Option<&Open>, d: &Decl<'_>) -> String {
    let owner = d.owner.or_else(|| container.filter(|c| c.name != d.name).map(|c| c.name.as_str()));
    match owner {
        Some(owner) => format!("{owner}{}{}", if lang == Lang::Rust { "::" } else { "." }, d.name),
        None => d.name.to_owned(),
    }
}

/// Whether Go lets other packages use `name`.
fn exported(name: &str) -> bool {
    name.starts_with(|c: char| c.is_uppercase())
}

/// A grouped Go declaration that is open.
struct Group {
    keyword: &'static str,
    kind: Kind,
    /// The bracket depth of its members' lines.
    depth: i32,
}

struct Members<'a> {
    names: Vec<&'a str>,
    /// Where the line goes on, past the names.
    rest: usize,
}

impl Group {
    fn opened(code: &str, depth: i32) -> Option<Group> {
        let (keyword, kind) = match code.split_whitespace().collect::<Vec<_>>()[..] {
            ["const", "("] => ("const", Kind::Const),
            ["var", "("] => ("var", Kind::Const),
            ["type", "("] => ("type", Kind::Type),
            _ => return None,
        };
        Some(Group { keyword, kind, depth })
    }

    /// The names a member's line declares: `A, B int` has two.
    fn members<'a>(&self, code: &'a str) -> Members<'a> {
        let mut names = Vec::new();
        let mut rest = code.trim_start();
        // A generated line could hold thousands, each with a copy of what follows.
        while names.len() < 64 {
            let name = ident(rest);
            if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
                break;
            }
            names.extend((name != "_").then_some(name));
            rest = rest[name.len()..].trim_start();
            match rest.strip_prefix(',').filter(|_| self.kind == Kind::Const) {
                Some(more) => rest = more.trim_start(),
                None => break,
            }
        }
        Members { names, rest: code.len() - rest.len() }
    }
}

/// The names a script hands out apart from their declarations: `export { a, b as c }`,
/// `export default a`, `module.exports = a`.
fn listed_exports(lexed: &Lexed, out: &mut HashSet<String>) {
    for (i, line) in lexed.code.iter().enumerate() {
        let single = ["export default ", "export = ", "module.exports = "].iter().find_map(|start| line.strip_prefix(start));
        if let Some(rest) = single {
            let name = ident(rest);
            if !name.is_empty() && matches!(rest[name.len()..].trim(), "" | ";") {
                out.insert(name.to_owned());
            }
        } else if let Some(first) = line.strip_prefix("export {") {
            let mut list = String::new();
            for part in std::iter::once(first).chain(lexed.code[i + 1..].iter().take(SIGNATURE_LINES).map(String::as_str)) {
                list.push_str(part);
                list.push(' ');
                if part.contains('}') {
                    break;
                }
            }
            // `export { a } from "b"` passes on another file's.
            if let Some((names, after)) = list.split_once('}')
                && !after.trim_start().starts_with("from")
            {
                out.extend(names.split(',').map(|n| ident(n.trim()).to_owned()).filter(|n| !n.is_empty()));
            }
        }
    }
}

/// Whether a whole file holds tests, by the names Python and Go tools look for.
fn test_file(lang: Lang, file: &str) -> bool {
    let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
    match lang {
        Lang::Go => name.ends_with("_test.go"),
        Lang::Python => name.starts_with("test_") || name.ends_with("_test.py") || name == "conftest.py" || file.split(['/', '\\']).any(|dir| dir == "tests"),
        _ => false,
    }
}

/// Scans one side of one hunk. `hidden` holds the new-side numbers of the context lines that are
/// comment or string text on the other side.
fn scan(lang: Lang, side: Side, stream: &[Line<'_>], lexed: &Lexed, context: Option<&str>, hidden: &HashSet<u32>, found: &mut Found) {
    let mut open: Vec<Open> = Vec::new();
    // The hunk header's function context, when the server sends one, encloses everything.
    if let Some(c) = context {
        let lexed = lex(lang, &[c]);
        let code = &lexed.code[0][past_attributes(lang, &lexed.code[0])..];
        let from = lexed.code[0].len() - code.len();
        let header = (lang == Lang::Rust && opens_impl(code)).then(|| impl_header(&lexed, 0, 0));
        // A header is cut off, so a method's parameters may not close in it.
        let found_decl = decl(lang, header.as_deref().unwrap_or(code));
        if let Some(d) = found_decl.and_then(|d| if d.method { Some(d) } else { settle(&lexed, 0, from, d).map(|(d, _)| d) }) {
            let full = qualify(lang, None, &d);
            let public = d.public || found.exports[usize::from(side == Side::New)].contains(d.name);
            let public = public && !found.test_file;
            open.push(Open { indent: 0, key: code_key(&full, &d.of), full, kind: d.kind, public, container: d.container, declares: d.declares, lends: d.lends, name: d.name.to_owned(), of: d.of, id: None });
        }
    }
    let mut base = open.len();
    // Inside `const (`, `var (` or `type (`.
    let mut group = context.filter(|_| lang == Lang::Go).and_then(|c| Group::opened(c, 0));
    let mut doc_pending: Option<u32> = None;
    let mut marked_test = false;
    for (i, line) in stream.iter().enumerate() {
        if line.code.trim().is_empty() {
            continue;
        }
        let depth = indent(line.code);
        let noted = lexed.code[i].trim_start();
        marked_test |= noted.starts_with("#[test") || noted.starts_with("#[cfg(test)");
        let from = past_attributes(lang, &lexed.code[i]);
        let code = &lexed.code[i][from..];
        let literal = lexed.literal[i];
        // Comments can sit anywhere, so they end nothing.
        if !literal && is_note(lang, code) {
            if let Some(o) = open.last() {
                found.keep(&o.key, side, line.code);
            }
            if line.changed {
                doc_pending.get_or_insert(line.new);
            }
            continue;
        }
        if group.as_ref().is_some_and(|g| lexed.depth[i] < g.depth || lexed.depth[i] == g.depth && code.trim_start().starts_with(')')) {
            group = None;
        }
        if lang == Lang::Go && depth == 0 && !literal {
            group = Group::opened(code, lexed.depth[i] + 1).or(group);
        }
        let trimmed = code.trim_start();
        // A line at or left of an open declaration ends it, except closers like `}` and `)`, and
        // what carries its header on: `where` and a lone `{`. Text in a string ends nothing.
        let closer = trimmed.starts_with(['{', '}', ')', ']']) || trimmed == "end" || trimmed.split_whitespace().next() == Some("where");
        while !literal && open.len() > base && open.last().is_some_and(|o| depth < o.indent || (depth == o.indent && !closer)) {
            open.pop();
        }
        // A member of a grouped Go declaration.
        let members = group.as_ref().filter(|g| lexed.depth[i] == g.depth && depth > 0 && !literal).map(|g| g.members(code));
        if let Some(members) = members.filter(|m| !m.names.is_empty()) {
            let rest = from + members.rest;
            let kind = group.as_ref().map_or(Kind::Const, |g| g.kind);
            let keyword = group.as_ref().map_or("", |g| g.keyword);
            let (shared, changed) = signature(lang, stream, lexed, i, rest, kind, None);
            for name in members.names {
                let key = name.to_owned();
                let public = exported(name) && !found.test_file;
                // Only its own part of the line, so one name doesn't seem to use the next.
                found.keep(&key, side, &format!("{name} {}", line.code.get(rest..).unwrap_or_default()));
                let hidden = !line.changed && hidden.contains(&line.new);
                let signature = format!("{keyword} {name} {shared}").trim_end().to_owned();
                let seen = Seen { signature, changed, hidden, line: line.number, shared: (!line.changed).then_some(line.new) };
                let id = Some(found.syms.len());
                found.syms.push(Sym { name: key.clone(), of: String::new(), kind, public, side, decl: Some(seen), touched: doc_pending.take() });
                open.push(Open { indent: depth, key: key.clone(), full: key.clone(), of: String::new(), kind, public, container: false, declares: true, lends: false, name: key, id });
            }
            continue;
        }
        let header = (lang == Lang::Rust && !literal && opens_impl(code)).then(|| impl_header(lexed, i, from));
        let found_decl = decl(lang, header.as_deref().unwrap_or(code)).filter(|_| !literal);
        if let Some((d, body_from)) = found_decl.and_then(|d| settle(lexed, i, from, d)) {
            // Nothing at the margin is inside what the hunk header named.
            if depth == 0 {
                open.clear();
                base = 0;
            }
            // Inside a function, nested helpers and closures belong to it.
            let enclosing_fn = open.iter().rposition(|o| o.indent < depth && o.kind == Kind::Function);
            if let Some(at) = enclosing_fn.filter(|_| lang != Lang::Python) {
                found.keep(&open[at].key, side, line.code);
                if line.changed {
                    found.touch(&mut open[at], side, line.new);
                }
                continue;
            }
            let container = open.iter().rev().find(|o| o.container && o.indent < depth);
            // What's nested in a Python function is named after it, apart from top-level namesakes.
            let outer = enclosing_fn.map(|at| &open[at]);
            let name = match open.iter().rev().find(|o| o.indent < depth && (o.container || o.kind == Kind::Function)) {
                Some(parent) if outer.is_some() => format!("{}.{}", parent.full, d.name),
                _ => qualify(lang, container, &d),
            };
            // A trait impl's members carry its trait.
            let of = if d.of.is_empty() { container.map_or_else(String::new, |c| c.of.clone()) } else { d.of.clone() };
            let key = code_key(&name, &of);
            let test = std::mem::take(&mut marked_test)
                || (d.kind == Kind::Module && matches!(d.name, "tests" | "test"))
                || (lang == Lang::Python && d.name.starts_with("test_")) || (lang == Lang::Go && found.test_file && d.name.starts_with("Test"))
                || open.iter().any(|o| o.indent < depth && found.tests.contains(&o.key));
            if test {
                found.tests.insert(key.clone());
            }
            found.keep(&key, side, line.code);
            // A member is public when it and its type are; a trait's or protocol's when that is.
            let listed = depth == 0 && found.exports[usize::from(side == Side::New)].contains(d.name);
            let public = match container {
                Some(c) if c.lends => c.public,
                _ => (d.public || listed) && !d.private && container.is_none_or(|c| c.public || c.kind == Kind::Module || lang == Lang::Rust),
            };
            // Nothing outside can call a test, or a function nested in a Python one.
            let public = public && !test && !found.test_file && enclosing_fn.is_none();
            let mut id = None;
            if d.declares {
                let (signature, changed) = signature(lang, stream, lexed, i, from, d.kind, body_from);
                let hidden = !line.changed && hidden.contains(&line.new);
                let seen = Seen { signature, changed, hidden, line: line.number, shared: (!line.changed).then_some(line.new) };
                id = Some(found.syms.len());
                found.syms.push(Sym { name: name.clone(), of: of.clone(), kind: d.kind, public, side, decl: Some(seen), touched: doc_pending.take() });
            } else {
                doc_pending = None;
            }
            open.push(Open { indent: depth, key, full: name, of, kind: d.kind, public, container: d.container, declares: d.declares, lends: d.lends, name: d.name.to_owned(), id });
            continue;
        }
        doc_pending = None;
        if let Some(o) = open.last_mut() {
            found.keep(&o.key, side, line.code);
            if line.changed {
                found.touch(o, side, line.new);
            }
        }
    }
}

/// Each symbol's lines in `patch`, before and after, and which symbols are tests. For patches that
/// hold only part of a file.
pub fn patch_code(file: &str, patch: &str) -> (HashMap<String, [String; 2]>, std::collections::HashSet<String>) {
    let Some(lang) = lang_of(file) else { return Default::default() };
    let found = read(lang, file, patch, true);
    (found.code.unwrap_or_default(), found.tests)
}

#[derive(Default)]
struct Hunk<'a> {
    context: Option<&'a str>,
    old: Vec<Line<'a>>,
    new: Vec<Line<'a>>,
}

fn read(lang: Lang, file: &str, patch: &str, keep_code: bool) -> Found {
    let mut found = Found { code: keep_code.then(HashMap::new), test_file: test_file(lang, file), ..Found::default() };
    let mut hunks: Vec<Hunk<'_>> = Vec::new();
    let (mut old_at, mut new_at) = (1u32, 1u32);
    for raw in patch.lines() {
        if let Some(header) = raw.strip_prefix("@@") {
            let (ranges, context) = header.split_once("@@").unwrap_or((header, ""));
            (old_at, new_at) = hunk_starts(ranges);
            let context = Some(context.trim()).filter(|c| !c.is_empty());
            hunks.push(Hunk { context, ..Hunk::default() });
            continue;
        }
        let Some(Hunk { old, new, .. }) = hunks.last_mut() else { continue };
        match raw.as_bytes().first() {
            Some(b'-') => {
                old.push(Line { code: &raw[1..], changed: true, number: old_at, new: new_at });
                old_at += 1;
            }
            Some(b'+') => {
                new.push(Line { code: &raw[1..], changed: true, number: new_at, new: new_at });
                new_at += 1;
            }
            Some(b'\\') => {}
            _ => {
                let code = raw.get(1..).unwrap_or_default();
                old.push(Line { code, changed: false, number: old_at, new: new_at });
                new.push(Line { code, changed: false, number: new_at, new: new_at });
                old_at += 1;
                new_at += 1;
            }
        }
    }
    let lexed: Vec<[Lexed; 2]> = hunks.iter().map(|h| [&h.old, &h.new].map(|lines| lex(lang, &lines.iter().map(|l| l.code).collect::<Vec<_>>()))).collect();
    if lang == Lang::Script {
        for sides in &lexed {
            for (lexed, names) in sides.iter().zip(&mut found.exports) {
                listed_exports(lexed, names);
            }
        }
    }
    for (hunk, [old_lexed, new_lexed]) in hunks.iter().zip(&lexed) {
        // Context lines that one side reads as comment or string text.
        let hidden = |lines: &[Line<'_>], lexed: &Lexed| {
            let dead = |(i, l): (usize, &Line<'_>)| (!l.changed && (lexed.literal[i] || lexed.code[i].trim().is_empty())).then_some(l.new);
            lines.iter().enumerate().filter_map(dead).collect::<HashSet<u32>>()
        };
        let (old_hidden, new_hidden) = (hidden(&hunk.old, old_lexed), hidden(&hunk.new, new_lexed));
        scan(lang, Side::Old, &hunk.old, old_lexed, hunk.context, &new_hidden, &mut found);
        scan(lang, Side::New, &hunk.new, new_lexed, hunk.context, &old_hidden, &mut found);
    }
    found
}

/// One symbol's two sides.
struct Slot {
    old: Option<usize>,
    new: Option<usize>,
}

/// Matches the declarations of one name before and after: the one on the same unchanged line, then
/// the one with the same signature, then the changed ones in the order they come.
fn pair(syms: &[Sym], old: &[usize], new: &[usize]) -> Vec<Slot> {
    let decl = |i: usize| syms[i].decl.as_ref();
    let mut partner: HashMap<usize, usize> = HashMap::new();
    let mut taken: HashSet<usize> = HashSet::new();
    let shared: HashMap<u32, usize> = old.iter().filter_map(|&i| Some((decl(i)?.shared?, i))).collect();
    for &n in new {
        if let Some(&o) = decl(n).and_then(|d| shared.get(&d.shared?))
            && taken.insert(o)
        {
            partner.insert(n, o);
        }
    }
    let mut same: HashMap<&str, VecDeque<usize>> = HashMap::new();
    for &o in old.iter().filter(|o| !taken.contains(o)) {
        if let Some(d) = decl(o) {
            same.entry(&d.signature).or_default().push_back(o);
        }
    }
    for &n in new {
        if !partner.contains_key(&n)
            && let Some(o) = decl(n).and_then(|d| same.get_mut(d.signature.as_str())?.pop_front())
        {
            partner.insert(n, o);
            taken.insert(o);
        }
    }
    let changed = |i: usize| decl(i).is_some_and(|d| d.changed);
    let mut rest: VecDeque<usize> = old.iter().copied().filter(|&o| !taken.contains(&o) && changed(o)).collect();
    for &n in new {
        if !partner.contains_key(&n)
            && changed(n)
            && let Some(o) = rest.pop_front()
        {
            partner.insert(n, o);
            taken.insert(o);
        }
    }
    let alone = old.iter().filter(|o| !taken.contains(o)).map(|&o| Slot { old: Some(o), new: None });
    alone.chain(new.iter().map(|&n| Slot { old: partner.get(&n).copied(), new: Some(n) })).collect()
}

/// The symbols `patch` (a unified diff of `file`) changed, most important first. Empty for
/// languages it can't read.
pub fn changed_symbols(file: &str, patch: &str) -> Vec<SymbolChange> {
    let Some(lang) = lang_of(file) else { return Vec::new() };
    let found = read(lang, file, patch, false);
    let syms = &found.syms;
    // Old and new declarations, and the first one out of view, by name and trait.
    let mut groups: Vec<([Vec<usize>; 2], Option<usize>)> = Vec::new();
    let mut index: HashMap<(&str, &str), usize> = HashMap::new();
    for (i, s) in syms.iter().enumerate() {
        let at = *index.entry((&s.name, &s.of)).or_insert_with(|| {
            groups.push(Default::default());
            groups.len() - 1
        });
        if s.decl.is_some() {
            groups[at].0[usize::from(s.side == Side::New)].push(i);
        } else {
            groups[at].1.get_or_insert(i);
        }
    }
    let mut slots: Vec<(Slot, Option<u32>)> = Vec::new();
    for ([old, new], unseen) in &groups {
        let touched = unseen.and_then(|i| syms[i].touched);
        let paired = pair(syms, old, new);
        if paired.is_empty() {
            slots.push((Slot { old: *unseen, new: None }, touched));
        } else {
            slots.extend(paired.into_iter().enumerate().map(|(n, slot)| (slot, touched.filter(|_| n == 0))));
        }
    }
    slots.sort_by_key(|(s, _)| s.old.into_iter().chain(s.new).min());
    // How many go by each name, to tell them apart.
    let first = |s: &Slot| s.new.or(s.old).map(|i| &syms[i]);
    let mut names: HashMap<&str, usize> = HashMap::new();
    for s in slots.iter().filter_map(|(s, _)| first(s)) {
        *names.entry(&s.name).or_default() += 1;
    }
    let mut numbers: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::new();
    for (slot, unseen) in &slots {
        let Some(sym) = first(slot) else { continue };
        let mut name = sym.name.clone();
        if names[sym.name.as_str()] > 1 {
            name = code_key(&sym.name, &sym.of);
            let n = numbers.entry(name.clone()).or_default();
            *n += 1;
            if *n > 1 {
                name = format!("{name} ({n})");
            }
        }
        let side = |i: Option<usize>| i.and_then(|i| syms[i].decl.as_ref().map(|d| (&syms[i], d)));
        let (before, after) = (side(slot.old), side(slot.new));
        let touched = [slot.old, slot.new].into_iter().flatten().filter_map(|i| syms[i].touched).chain(*unseen).next();
        let change = |delta, kind, public, line, old_side| SymbolChange {
            name: name.clone(),
            of: sym.of.clone(),
            kind,
            delta,
            public,
            old: before.map(|(_, d)| d.signature.clone()),
            new: after.map(|(_, d)| d.signature.clone()),
            line,
            old_side,
        };
        let item = match (before, after) {
            (Some((b, old)), Some((a, new))) if old.signature != new.signature => Some(change(Delta::Signature, a.kind, a.public || b.public, new.line, false)),
            // It still exists, so it points at its declaration in the new file.
            (Some((_, old)), Some((a, new))) if old.changed || new.changed || touched.is_some() => Some(change(Delta::Body, a.kind, a.public, new.line, false)),
            (Some(_), Some(_)) => None,
            (Some((b, old)), None) if old.changed || old.hidden => Some(change(Delta::Removed, b.kind, b.public, old.line, true)),
            (None, Some((a, new))) if new.changed || new.hidden => Some(change(Delta::Added, a.kind, a.public, new.line, false)),
            // Its declaration is out of view, or unchanged: the first edited line, on the new side.
            _ => touched.map(|line| change(Delta::Body, sym.kind, sym.public, line, false)),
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
        assert_eq!(names(&c), vec![("Server.Start", Delta::Signature, true), ("Server", Delta::Body, true)]);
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

    /// The changes of one hunk, written as its lines with their `-`, `+` or space.
    fn hunk(file: &str, lines: &[&str]) -> Vec<(String, Delta)> {
        let patch = format!("@@ -1,99 +1,99 @@\n{}\n", lines.join("\n"));
        changed_symbols(file, &patch).into_iter().map(|c| (c.name, c.delta)).collect()
    }

    fn one(name: &str, delta: Delta) -> Vec<(String, Delta)> {
        vec![(name.to_owned(), delta)]
    }

    #[test]
    fn dereferences_are_code() {
        assert_eq!(hunk("a.rs", &[" fn bump(n: &mut u32) {", "-    *n += 1;", "+    *n += 2;", " }"]), one("bump", Delta::Body));
        assert_eq!(hunk("a.rs", &[" fn bump(n: &mut &mut u32) {", "-    **n = 1;", "+    **n = 2;", " }"]), one("bump", Delta::Body));
    }

    #[test]
    fn text_at_the_left_margin_ends_nothing() {
        for middle in [&[" // a note"][..], &[" /* a", " note */"], &["     let s = \"one", " two", " \";"]] {
            let lines = [&[" fn f() {"][..], middle, &["-    a();", "+    b();", " }"]].concat();
            assert_eq!(hunk("a.rs", &lines), one("f", Delta::Body), "{middle:?}");
        }
        assert_eq!(hunk("a.rs", &[" fn f() {", "     let s = \"", "-old text", "+new text", " \";", " }"]), one("f", Delta::Body));
        assert_eq!(hunk("a.ts", &[" function f() {", "   const s = `", "-old", "+new", " `;", " }"]), one("f", Delta::Body));
    }

    #[test]
    fn commented_out_code_is_removed_and_string_text_is_not_code() {
        let commented = hunk("a.rs", &["+/*", " pub fn old() {", "     a();", " }", "+*/"]);
        assert_eq!(commented, one("old", Delta::Removed));
        assert_eq!(hunk("a.rs", &["-/*", " pub fn old() {", "     a();", " }", "-*/"]), one("old", Delta::Added));
        for (file, open, close) in [("a.rs", " let s = r#\"", " \"#;"), ("a.ts", " const s = `", " `;"), ("a.py", " s = \"\"\"", " \"\"\""), ("a.go", " var s = `", " `")] {
            let inside = match file {
                "a.py" => "+def fake():",
                "a.go" => "+func Fake() {}",
                "a.ts" => "+export function fake() {}",
                _ => "+pub fn fake() {}",
            };
            let got = hunk(file, &[open, inside, close]);
            assert!(got.iter().all(|(name, _)| name == "s"), "{file}: {got:?}");
        }
    }

    #[test]
    fn hunks_that_start_inside_a_comment_or_string_recover() {
        let f = ["-pub fn f(a: u8) {}", "+pub fn f(a: u16) {}"];
        for head in [&[" * the end of a doc", " */"][..], &[" words\";"]] {
            assert_eq!(hunk("a.rs", &[head, &f].concat()), one("f", Delta::Signature), "{head:?}");
        }
        let got = hunk("a.py", &["     Returns x.\"\"\"", "-def f(a):", "+def f(b):", "     pass"]);
        assert_eq!(got, one("f", Delta::Signature));
        let got = hunk("a.ts", &[" text`;", "-export function f(a: string) {}", "+export function f(a: number) {}"]);
        assert_eq!(got, one("f", Delta::Signature));
        // A quote with no partner hides nothing.
        assert_eq!(hunk("a.rs", &[&[" still \" open"][..], &f].concat()), one("f", Delta::Signature));
    }

    #[test]
    fn a_closing_quote_alone_on_its_line_opens_nothing() {
        // A docstring that began above, then another function with its own.
        for quote in ["\"\"\"", "'''"] {
            let end = format!("     {quote}");
            let doc = format!("     {quote}Return a.{quote}");
            let lines = [&end, "     return x", " ", "-def next_one(a):", "+def next_one(a, b):", &doc, "     return a"];
            assert_eq!(hunk("a.py", &lines), one("next_one", Delta::Signature), "{quote}");
        }
        let lines = ["     \"\"\"", "     return x", " ", "-def removed(a):", "-    \"\"\"Gone.\"\"\"", "-    return a"];
        assert_eq!(hunk("a.py", &lines), one("removed", Delta::Removed));
        // The next docstring is cut off by the end of the hunk, so the quotes come out even.
        let cut = ["     \"\"\"Do the next thing.", " ", "     Args:"];
        let top = ["     \"\"\"", "     return x", " ", "-def next_one(a):", "+def next_one(a, b):"];
        assert_eq!(hunk("a.py", &[&top[..], &cut].concat()), one("next_one", Delta::Signature));
        let method = "@@ -9,5 +9,5 @@ class A:\n         \"\"\"\n \n-    def stop(self):\n+    def stop(self, now):\n         \"\"\"Stop.\n \n";
        assert_eq!(names(&changed_symbols("a.py", method)), vec![("A.stop", Delta::Signature, true)]);
        // A comment after `def` still leads into its docstring.
        let lines = [" def f(a):  # noqa", "     \"\"\"", "     Text.", "-    old", "+    new"];
        assert_eq!(hunk("a.py", &lines), one("f", Delta::Body));
        // A template's closing backtick, then another template.
        let lines = ["   margin: 0;", " `", " ", " export function A(p: string) {", "-  return 1", "+  return 2", " }", " const b = css`", "   x", " `"];
        assert_eq!(hunk("a.ts", &lines), one("A", Delta::Body));
        // An opening quote alone on its line still opens: its text is not code.
        for head in [&[" def f():", "     \"\"\""][..], &["     \"\"\""]] {
            let lines = [head, &["+def fake():", "     \"\"\""]].concat();
            assert!(hunk("a.py", &lines).iter().all(|(name, _)| name != "fake"), "{head:?}");
        }
    }

    #[test]
    fn regexes_templates_and_apostrophes_hide_nothing() {
        let f = ["-export function f(a: string) {}", "+export function f(a: number) {}"];
        for head in [
            &[" if (ready) { if (enabled) /[/*]/.test(value); }"][..],
            &[" const re = /[/*]/;"],
            &[" const glob = `", "   /*", " `;"],
            &[" const s = `a ${b(`/*`)} c`;"],
            &[" const p = <p>Don't</p>; // it's fine"],
            &[" const half = total / 2; /* a */"],
            &[" const x = (a) / 2 / (b);"],
        ] {
            assert_eq!(hunk("a.tsx", &[head, &f].concat()), one("f", Delta::Signature), "{head:?}");
        }
        let got = hunk("a.rs", &[" fn a<'x>(c: char) -> bool { c == '{' || c == '\\'' }", "-pub fn f() {}", "+pub fn f(x: u8) {}"]);
        assert_eq!(got, one("f", Delta::Signature));
    }

    #[test]
    fn where_clauses_stay_with_their_declaration() {
        let body = ["-    one();", "+    two();", " }"];
        let lines = [&[" pub fn foo<T>(x: T) -> T", " where", "     T: Clone,", " {"][..], &body].concat();
        assert_eq!(hunk("a.rs", &lines), one("foo", Delta::Body));
        let lines = [" impl<T> F<T>", " where", "     T: Clone,", " {", "     fn m(&self)", "     where", "         T: Copy,", "     {", "-        one();", "+        two();", "     }", " }"];
        assert_eq!(hunk("a.rs", &lines), one("F::m", Delta::Body));
        let lines = [" pub fn foo<T>(x: T)", " where", "-    T: Clone,", "+    T: Copy,", " {", " }"];
        assert_eq!(hunk("a.rs", &lines), one("foo", Delta::Signature));
    }

    #[test]
    fn go_methods_go_by_their_receiver() {
        let a = " func (a *A) Close() {}";
        let changes = |sign: &str| changed_symbols("a.go", &format!("@@ -1,2 +1,2 @@\n{a}\n{sign}func (b *B) Close() {{}}\n"));
        let added = changes("+");
        assert_eq!(names(&added), vec![("B.Close", Delta::Added, true)]);
        assert_eq!(added[0].line, 2);
        let removed = changes("-");
        assert_eq!(names(&removed), vec![("B.Close", Delta::Removed, true)]);
        assert!(removed[0].breaking());
        let got = hunk("a.go", &[a, "-func (b *B[K, V]) Close() {}", "+func (b *B[K, V]) Close(x int) {}"]);
        assert_eq!(got, one("B.Close", Delta::Signature));
    }

    #[test]
    fn trait_impls_of_one_name_stay_apart() {
        let x = [" impl From<X> for E {", "     fn from(v: X) -> E { E }", " }"];
        let got = hunk("a.rs", &[&x[..], &["+impl From<Y> for E {", "+    fn from(v: Y) -> E { E }", "+}"]].concat());
        // The `impl`'s own closing line counts for the type.
        assert_eq!(got, [one("E::from (From<Y>)", Delta::Added), one("E", Delta::Body)].concat());
        // Removing one of them is API risk for the trait's callers, not a change to the other.
        let got = hunk("a.rs", &["-impl Display for E {", "-    fn fmt(&self) {}", "-}", " impl Debug for E {", "     fn fmt(&self) {}", " }"]);
        assert_eq!(got, [one("E::fmt (Display)", Delta::Removed), one("E", Delta::Body)].concat());
        // A header broken over lines, with a const argument, is read whole.
        let got = hunk("a.rs", &[" impl Route<", "-    { 1 + 1 },", "+    { 1 + 2 },", " > for E {", "     fn go(&self) {}", " }"]);
        assert!(got.iter().all(|(name, _)| name.starts_with('E')), "{got:?}");
        // Another way to write the same path is no change.
        let got = hunk("a.rs", &["-impl std::fmt::Display for E {", "+impl fmt::Display for E {", "     fn fmt(&self) {}", " }"]);
        assert_eq!(got, vec![]);
    }

    #[test]
    fn repeats_pair_with_their_own_declaration() {
        let got = hunk("a.ts", &[" export class C {", "-  send(x: string): void;", "   send(x: number): void;", " }"]);
        assert_eq!(got, one("C.send", Delta::Removed));
        let got = hunk("a.ts", &[" export class C {", "   send(x: string): void;", "+  send(x: boolean): void;", " }"]);
        assert_eq!(got, one("C.send (2)", Delta::Added));
    }

    #[test]
    fn a_call_that_takes_a_function_is_not_one() {
        for value in ["create((set) => ({", "forwardRef((props, ref) => {", "memo(function View() {", "useCallback<(x: T) => void>((x) => {", "styled.div((p) => ({"] {
            let got = changed_symbols("a.tsx", &format!("@@ -1,3 +1,3 @@\n export const useStore = {value}\n-  count: 0,\n+  count: 1,\n }}));\n"));
            assert_eq!(names(&got), vec![("useStore", Delta::Body, true)], "{value}");
            assert_eq!(got[0].kind, Kind::Const, "{value}");
        }
        for value in ["(a) => a", "a => a", "async (a) => a", "function (a) { return a }", "<T,>(a: T): T => a", "(a: () => void): a is (b: C) => D => a"] {
            let got = changed_symbols("a.ts", &format!("@@ -1 +1 @@\n-export const f = {value};\n+export const f = {value}; go()\n"));
            assert_eq!(got.first().map(|c| c.kind), Some(Kind::Function), "{value}: {got:?}");
        }
        let got = hunk("a.ts", &[" export const f: (a: string) => void = (", "-  a: string,", "+  a: number,", " ) => {", " };"]);
        assert_eq!(got, one("f", Delta::Signature));
    }

    #[test]
    fn a_binding_without_a_value_takes_none_from_the_next_line() {
        let got = changed_symbols("a.ts", "@@ -0,0 +1,2 @@\n+export let x: number\n+x = () => 1\n");
        assert_eq!(got.iter().map(|c| c.kind).collect::<Vec<_>>(), [Kind::Const]);
    }

    #[test]
    fn methods_handed_to_a_call_are_still_read() {
        let got = hunk("a.ts", &[
            " export const useStore = create(",
            "   {",
            "-    reset(value: string) {",
            "+    reset(value: number) {",
            "     },",
            "   },",
            "   (set) => {",
            "   },",
            " );",
        ]);
        assert_eq!(got, one("useStore.reset", Delta::Signature));
    }

    #[test]
    fn a_wrapped_parameter_list_is_still_the_same_method() {
        let got = changed_symbols("a.ts", "@@ -1,4 +1,7 @@\n export class C {\n-  get(path: string): string {\n+  get(\n+    path: string,\n+    opts?: Options,\n+  ): string {\n     return path\n   }\n }\n");
        assert_eq!(names(&got), vec![("C.get", Delta::Signature, true)]);
        assert_eq!(got[0].new.as_deref(), Some("get(path: string, opts?: Options): string"));
        // Only the layout changed.
        let got = hunk("a.ts", &[" export class C {", "-  get(a: string, b: B): string {", "+  get(", "+    a: string, // the path", "+    b: B,", "+  ): string {", "   }", " }"]);
        assert_eq!(got, one("C.get", Delta::Body));
        // Calls spread over lines are still calls.
        let got = hunk("a.ts", &[" describe(\"x\", () => {", "+  run(", "+    hit,", "+  );", " })"]);
        assert_eq!(got, vec![]);
    }

    fn risks(file: &str, lines: &[&str]) -> Vec<String> {
        let patch = format!("@@ -1,99 +1,99 @@\n{}\n", lines.join("\n"));
        changed_symbols(file, &patch).into_iter().filter(SymbolChange::breaking).map(|c| c.name).collect()
    }

    #[test]
    fn tests_are_not_public_api() {
        let none: Vec<String> = Vec::new();
        for (file, lines) in [
            ("test_store.py", &["-def check(x):", "-    pass"][..]),
            ("store.py", &["-def test_get(a):", "+def test_get(a, b):", "     pass"]),
            ("tests/conftest.py", &["-def client():", "-    pass"]),
            ("store_test.go", &["-func TestGet(t *testing.T) {", "-}", "-func Helper() {", "-}"]),
            ("a.rs", &[" #[test]", "-pub fn works() {", "-}"]),
        ] {
            assert_eq!(risks(file, lines), none, "{file}");
        }
        // Outside `_test.go`, Go has no tests: this is ordinary exported API.
        assert_eq!(risks("db.go", &["-func TestConnection() error {", "-}"]), ["TestConnection"]);
    }

    #[test]
    fn functions_nested_in_a_python_function_are_private() {
        let lines = [" def logged(f):", "-    def wrapper(*a):", "+    def wrapper(*a, **k):", "         return f(*a)", "     return wrapper"];
        assert_eq!(hunk("a.py", &lines), one("logged.wrapper", Delta::Signature));
        assert!(risks("a.py", &lines).is_empty());
        // The function a hunk header names has ended once a line at the margin shows.
        let c = changed_symbols("a.py", "@@ -9,3 +9,3 @@ def logged(f):\n class Store:\n-    def get(self):\n+    def get(self, k):\n         pass\n");
        assert_eq!(names(&c), vec![("Store.get", Delta::Signature, true)]);
    }

    #[test]
    fn methods_of_an_unexported_object_are_private() {
        let object = |head: &'static str, tail: &'static str| [head, "-  run(a) {", "+  run(a, b) {", "   },", " };", tail];
        assert!(risks("a.ts", &object(" const local = { // local only", " ")).is_empty());
        assert_eq!(risks("a.ts", &object(" export const api = {", " ")), ["api.run"]);
        assert_eq!(risks("a.js", &object(" export default {", " ")), ["run"]);
        for export in [" export { api };", " export default api", " module.exports = api;", " export { api as server };"] {
            assert_eq!(risks("a.ts", &object(" const api = {", export)), ["api.run"], "{export}");
        }
        assert!(risks("a.ts", &object(" const api = {", " export { api } from './other';")).is_empty());
        let c = changed_symbols("a.js", "@@ -5,2 +5,2 @@ const local = {\n-  run(a) {\n+  run(a, b) {\n   },\n");
        assert_eq!(names(&c), vec![("local.run", Delta::Signature, false)]);
    }

    #[test]
    fn trait_and_protocol_members_share_its_visibility() {
        for (file, head, old, new, name) in [
            ("a.rs", " pub trait Store {", "-    fn get(&self);", "+    fn get(&self, k: u8);", "Store::get"),
            ("a.swift", " public protocol Store {", "-    func get()", "+    func get(k: Int)", "Store.get"),
        ] {
            assert_eq!(risks(file, &[head, old, new, " }"]), [name]);
            let private = head.replace("pub ", "").replace("public ", "");
            assert!(risks(file, &[&private, old, new, " }"]).is_empty());
        }
        let c = changed_symbols("a.rs", "@@ -5,2 +5,1 @@ pub unsafe trait Store {\n-    fn get(&self);\n }\n");
        assert!(c.iter().any(|c| c.name == "Store::get" && c.breaking()), "{c:?}");
    }

    #[test]
    fn grouped_go_declarations_are_read() {
        let lines = [" const (", "-\tMaxSize = 10", "-\tMinSize, midSize = 1, 2", " \tname    = \"x\"", "+\tAdded Kind = iota", " )"];
        assert_eq!(
            hunk("a.go", &lines),
            [one("MaxSize", Delta::Removed), one("MinSize", Delta::Removed), one("midSize", Delta::Removed), one("Added", Delta::Added)].concat()
        );
        assert_eq!(risks("a.go", &lines), ["MaxSize", "MinSize"]);
        // The `const (` line may only be in the hunk header.
        let c = changed_symbols("a.go", "@@ -8,3 +8,2 @@ const (\n \tA = 1\n-\tB = 2\n )\n");
        assert_eq!(names(&c), vec![("B", Delta::Removed, true)]);
        // Grouping a declaration doesn't change its signature.
        assert_eq!(hunk("a.go", &["-const Max = 1", "+const (", "+\tMax = 1", "+)"]), one("Max", Delta::Body));
        // A type's fields, and the lines of a raw string, are not names of their own.
        assert_eq!(hunk("a.go", &[" type (", " \tServer struct {", "+\t\tPort int", " \t}", " )"]), one("Server", Delta::Body));
        assert_eq!(hunk("a.go", &[" var (", " \tbanner = `", "-Hello world", "+\tBye world", " `", " )"]), one("banner", Delta::Body));
    }

    #[test]
    fn late_parameters_of_a_long_signature_count() {
        let params: Vec<String> = (0..30).map(|i| format!("     a{i}: u8,")).collect();
        let mut lines = vec![" pub fn long("];
        lines.extend(params.iter().map(String::as_str));
        lines.extend(["-    last: u8,", "+    last: u16,", " ) {", " }"]);
        assert_eq!(hunk("a.rs", &lines), one("long", Delta::Signature));
    }

    #[test]
    fn unclosed_brackets_and_quotes_stay_fast() {
        for line in ["+const a = parse(\n+  /[(]/,\n", "+const a = (\n", "+  run(\n", "+let a: number\n", "+const a: A =\n", "+const a = (b): c\n", "+const a = f(\n", "+const a = '\n", "+x(`\n"] {
            let patch = format!("@@ -0,0 +1,40000 @@\n{}", line.repeat(20_000));
            let start = std::time::Instant::now();
            changed_symbols("a.ts", &patch);
            assert!(start.elapsed() < std::time::Duration::from_secs(2), "{line:?} took {:?}", start.elapsed());
        }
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
