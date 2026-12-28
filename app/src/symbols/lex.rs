//! One small lexer that every check in [`super`] shares: where the comments and strings are, and
//! which bracket closes which. It reads a hunk's side once, so later checks never have to.

use std::collections::{HashMap, HashSet};

use super::Lang;

/// One side of a hunk, lexed.
pub(super) struct Lexed {
    /// Each line with comments blanked and the insides of strings turned to `~`, byte for byte.
    pub code: Vec<String>,
    /// The line starts inside a string, so its indent and words mean nothing.
    pub literal: Vec<bool>,
    /// Bracket depth where the line starts, counted from the hunk's first line.
    pub depth: Vec<i32>,
    /// Where each `(`, `[` or `{` closes, as `(line, byte)`.
    close: HashMap<(usize, usize), (usize, usize)>,
}

impl Lexed {
    pub fn close(&self, at: (usize, usize)) -> Option<(usize, usize)> {
        self.close.get(&at).copied()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Code,
    /// Inside `/* */`, nested this deep.
    Comment(u32),
    /// Inside a string that may run over lines.
    Str { quote: u8, triple: bool, hashes: usize, escapes: bool },
}

struct Lexer {
    lang: Lang,
    mode: Mode,
    /// Open brackets; `$` is a template's `${`, and the flag marks an `if (`-like condition.
    open: Vec<(u8, (usize, usize), bool)>,
    depth: i32,
    /// Where the string that is open now began.
    since: (usize, usize),
    close: HashMap<(usize, usize), (usize, usize)>,
    /// The `)` that last closed an `if (`-like condition.
    condition: Option<(usize, usize)>,
}

pub(super) fn lex(lang: Lang, lines: &[&str]) -> Lexed {
    // A quote that never closes is more likely the end of a string that began above the hunk, so
    // read it again as a plain character: showing a string's text beats hiding the code after it.
    let mut plain = HashSet::new();
    loop {
        let mut lexer = Lexer { lang, mode: start(lang, lines), open: Vec::new(), depth: 0, since: (usize::MAX, 0), close: HashMap::new(), condition: None };
        let mut out = Lexed { code: Vec::with_capacity(lines.len()), literal: Vec::with_capacity(lines.len()), depth: Vec::with_capacity(lines.len()), close: HashMap::new() };
        for (n, line) in lines.iter().enumerate() {
            out.literal.push(matches!(lexer.mode, Mode::Str { .. }));
            out.depth.push(lexer.depth);
            out.code.push(lexer.line(n, line, &plain));
        }
        // There are only a few kinds of quote, so this takes a few passes at most.
        if matches!(lexer.mode, Mode::Str { .. }) && lexer.since.0 != usize::MAX && plain.len() < 4 {
            plain.insert(lexer.since);
            continue;
        }
        out.close = lexer.close;
        return out;
    }
}

/// What the hunk's first line is inside of, when its own lines give that away.
fn start(lang: Lang, lines: &[&str]) -> Mode {
    if lang != Lang::Python {
        // The tail of a doc comment: ` * words` lines up to the `*/`.
        let mut starred = 0;
        for line in lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
            if line.starts_with("*/") || (line.starts_with("* ") || line == "*") && line.ends_with("*/") {
                return Mode::Comment(1);
            }
            if !(line.starts_with("* ") || line == "*") {
                starred = 0;
                break;
            }
            starred += 1;
        }
        if starred > 1 {
            return Mode::Comment(1);
        }
    }
    // The closing quote of a string that began above: `text\`;`, `words."""`, or a quote alone on
    // its line.
    let quotes: &[(&str, Mode)] = match lang {
        Lang::Rust => &[("\"", Mode::Str { quote: b'"', triple: false, hashes: 0, escapes: true })],
        Lang::Script => &[("`", Mode::Str { quote: b'`', triple: false, hashes: 0, escapes: true })],
        Lang::Go => &[("`", Mode::Str { quote: b'`', triple: false, hashes: 0, escapes: false })],
        Lang::Python => &[
            ("\"\"\"", Mode::Str { quote: b'"', triple: true, hashes: 0, escapes: true }),
            ("'''", Mode::Str { quote: b'\'', triple: true, hashes: 0, escapes: true }),
        ],
        Lang::Swift | Lang::Kotlin => &[("\"\"\"", Mode::Str { quote: b'"', triple: true, hashes: 0, escapes: true })],
    };
    for &(quote, mode) in quotes {
        // Only the first line with a quote can be a closer: after an opener it just closes that.
        let Some(at) = lines.iter().position(|l| l.contains(quote)) else { continue };
        let Some((before, after)) = lines[at].split_once(quote) else { continue };
        if after.contains(quote) {
            continue;
        }
        let ends = matches!(after.trim(), ";" | ");" | ")" | ",") || quote.len() == 3 && before.ends_with(['.', '!', '?']);
        // A quote alone on its line closes one if the next can't close it, having a word stuck to it
        // as `"""Do` does. Otherwise it takes an odd number of them, under a line that doesn't lead
        // into a string, as `def f():` leads into a docstring. Rust's `"` is too common to count.
        let alone = || {
            if !before.trim().is_empty() || !after.trim().chars().all(|c| ";),.]}>".contains(c)) {
                return false;
            }
            let next = lines[at + 1..].iter().find_map(|l| l.split_once(quote));
            if next.is_some_and(|(before, after)| before.trim().is_empty() && after.starts_with(char::is_alphabetic)) {
                return true;
            }
            let comment = if lang == Lang::Python { " #" } else { " //" };
            let mut above = lines[..at].iter().rev().map(|l| l.split(comment).next().unwrap_or_default().trim_end());
            let above = above.find(|l| !l.is_empty()).unwrap_or_default();
            let leads_in = above.ends_with(['=', '(', '[', '{', ',', ':', '+', '?', '|', '&', '\\']) || above.ends_with("=>") || above.ends_with("return");
            !leads_in && lines.iter().map(|l| l.matches(quote).count()).sum::<usize>() % 2 == 1
        };
        if ends || lang != Lang::Rust && alone() {
            return mode;
        }
    }
    Mode::Code
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// The index of the unescaped `quote` that ends the string opened before `from`.
fn closing(s: &[u8], from: usize, quote: u8) -> Option<usize> {
    let mut i = from;
    while i < s.len() {
        match s[i] {
            b'\\' => i += 2,
            b if b == quote => return Some(i),
            _ => i += 1,
        }
    }
    None
}

impl Lexer {
    fn line(&mut self, n: usize, line: &str, plain: &HashSet<(usize, usize)>) -> String {
        let s = line.as_bytes();
        let mut out = s.to_vec();
        // Quotes and slashes that have already failed to close on this line.
        let mut lone = [false; 3];
        let mut i = 0;
        while i < s.len() {
            match self.mode {
                Mode::Comment(deep) => {
                    let nests = matches!(self.lang, Lang::Rust | Lang::Swift | Lang::Kotlin);
                    let step = if s[i..].starts_with(b"*/") {
                        self.mode = if deep > 1 { Mode::Comment(deep - 1) } else { Mode::Code };
                        2
                    } else if nests && s[i..].starts_with(b"/*") {
                        self.mode = Mode::Comment(deep + 1);
                        2
                    } else {
                        1
                    };
                    out[i..i + step].fill(b' ');
                    i += step;
                }
                Mode::Str { quote, triple, hashes, escapes } => {
                    let ends = s[i] == quote
                        && (!triple || s[i..].starts_with(&[quote; 3]))
                        && s[i + 1..].iter().take(hashes).filter(|b| **b == b'#').count() == hashes;
                    if escapes && s[i] == b'\\' {
                        let end = (i + 2).min(s.len());
                        out[i..end].fill(b'~');
                        i = end;
                    } else if ends {
                        self.mode = Mode::Code;
                        i += if triple { 3 } else { 1 + hashes };
                    } else if self.lang == Lang::Script && quote == b'`' && s[i..].starts_with(b"${") {
                        self.open.push((b'$', (n, i), false));
                        self.depth += 1;
                        self.mode = Mode::Code;
                        i += 2;
                    } else {
                        out[i] = b'~';
                        i += 1;
                    }
                }
                Mode::Code => i = self.code(n, s, i, &mut out, &mut lone, plain),
            }
        }
        // Only whole characters were replaced, so this can't fail.
        String::from_utf8(out).unwrap_or_default()
    }

    /// Reads what starts at `i` in code, and returns where to read on.
    fn code(&mut self, n: usize, s: &[u8], i: usize, out: &mut [u8], lone: &mut [bool; 3], plain: &HashSet<(usize, usize)>) -> usize {
        let lang = self.lang;
        let rest = &s[i..];
        match s[i] {
            b'#' if lang == Lang::Python => {
                out[i..].fill(b' ');
                return s.len();
            }
            b'/' if lang != Lang::Python && rest.starts_with(b"//") => {
                out[i..].fill(b' ');
                return s.len();
            }
            b'/' if lang != Lang::Python && rest.starts_with(b"/*") => {
                out[i..i + 2].fill(b' ');
                self.mode = Mode::Comment(1);
                return i + 2;
            }
            b'/' if lang == Lang::Script && !lone[2] && self.regex_may_start(n, &out[..i], rest) => {
                let (mut j, mut class) = (i + 1, false);
                while j < s.len() {
                    match s[j] {
                        b'\\' => j += 1,
                        b'[' => class = true,
                        b']' => class = false,
                        b'/' if !class => {
                            out[i + 1..j].fill(b'~');
                            return j + 1;
                        }
                        _ => {}
                    }
                    j += 1;
                }
                lone[2] = true;
            }
            quote @ (b'"' | b'\'' | b'`') if !plain.contains(&(n, i)) => {
                if quote == b'`' {
                    if matches!(lang, Lang::Script | Lang::Go) {
                        self.mode = Mode::Str { quote, triple: false, hashes: 0, escapes: lang == Lang::Script };
                        self.since = (n, i);
                    }
                } else if matches!(lang, Lang::Python | Lang::Swift | Lang::Kotlin) && rest.starts_with(&[quote; 3]) {
                    self.mode = Mode::Str { quote, triple: true, hashes: 0, escapes: true };
                    self.since = (n, i);
                    return i + 3;
                } else if lang == Lang::Rust && quote == b'"' {
                    // `r"…"` and `br#"…"#` have no escapes.
                    let hashes = s[..i].iter().rev().take_while(|b| **b == b'#').count();
                    let raw = s[..i - hashes].ends_with(b"r");
                    self.mode = Mode::Str { quote, triple: false, hashes: if raw { hashes } else { 0 }, escapes: !raw };
                    self.since = (n, i);
                } else if lang == Lang::Rust {
                    // A character, or else a lifetime.
                    let end = match rest.get(1) {
                        Some(b'\\') => closing(s, i + 1, quote),
                        Some(&b) => Some(i + 1 + if b < 0x80 { 1 } else { b.leading_ones() as usize }).filter(|&j| s.get(j) == Some(&quote)),
                        None => None,
                    };
                    if let Some(end) = end {
                        out[i + 1..end].fill(b'~');
                        return end + 1;
                    }
                } else {
                    let slot = usize::from(quote == b'"');
                    match (!lone[slot]).then(|| closing(s, i + 1, quote)).flatten() {
                        Some(end) => {
                            out[i + 1..end].fill(b'~');
                            return end + 1;
                        }
                        // An apostrophe in JSX text, or the like.
                        None => lone[slot] = true,
                    }
                }
            }
            b @ (b'(' | b'[' | b'{') => {
                let before = s[..i].trim_ascii_end();
                let word = &before[before.iter().rposition(|b| !is_word(*b)).map_or(0, |p| p + 1)..];
                self.open.push((b, (n, i), b == b'(' && matches!(word, b"if" | b"while" | b"for" | b"with")));
                self.depth += 1;
            }
            b @ (b')' | b']' | b'}') => {
                let want = match b {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                match self.open.last() {
                    Some(&(o, at, condition)) if o == want => {
                        if condition {
                            self.condition = Some((n, i));
                        }
                        self.open.pop();
                        self.close.insert(at, (n, i));
                        self.depth -= 1;
                    }
                    Some(&(b'$', ..)) if b == b'}' => {
                        self.open.pop();
                        self.depth -= 1;
                        self.mode = Mode::Str { quote: b'`', triple: false, hashes: 0, escapes: true };
                        // The template's own start is not known here; never reread it.
                        self.since = (usize::MAX, 0);
                    }
                    // It closes something above the hunk.
                    None => self.depth -= 1,
                    _ => {}
                }
            }
            _ => {}
        }
        i + 1
    }

    /// Whether the `/` after `before` can begin a regular expression rather than divide.
    fn regex_may_start(&self, n: usize, before: &[u8], rest: &[u8]) -> bool {
        // `<br />`
        if rest.starts_with(b"/>") {
            return false;
        }
        let before = before.trim_ascii_end();
        let Some(&last) = before.last() else { return true };
        if last == b')' {
            // `if (x) /re/.test(y)`: the bracket that just closed held a condition.
            let at = (n, before.len() - 1);
            return self.condition == Some(at);
        }
        if is_word(last) {
            let word = &before[before.iter().rposition(|b| !is_word(*b)).map_or(0, |p| p + 1)..];
            return matches!(word, b"return" | b"typeof" | b"case" | b"yield" | b"await" | b"throw" | b"delete" | b"void" | b"else" | b"do");
        }
        // Not after `<`, which is a closing tag.
        b"(,=:[!&|?{};+-*%^~>".contains(&last)
    }
}
