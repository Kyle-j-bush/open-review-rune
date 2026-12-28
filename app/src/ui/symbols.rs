//! The symbol outline (`m`): under each file in Changes, the functions and types it changed, in
//! the order the diff shows them. One line per symbol (`17 fn Backoff::next`), a second only for a
//! new signature or a removal; a row jumps to its line in the diff.

use rune::{Align, Color, El, TextStyle, Tx, col, el, icon, row, text};
use rune_kit::Kit;
use rune_kit::diff::{LineRef, Side};
use rune_theme_opencode::icons as ic;

use super::tabular;
use crate::model::{Change, Status};
use crate::state::State;
use crate::symbols::{Delta, Kind, SymbolChange};
use crate::theme::Tokens;

/// A symbol row, and one with a second line (new signature, removal).
const ROW_H: f32 = 24.0;
const ROW2_H: f32 = 40.0;
/// Notes inside the list ("From the part OpenCode sent").
const NOTE_H: f32 = 20.0;
/// The tree guide's x, under the file's status glyph.
const GUIDE_X: f32 = 16.0;
/// One IBM Plex Mono 12 digit (600 / 1000 em).
const DIGIT_W: f32 = 7.2;
/// Line numbers are right-aligned to x56 with four digits reserved; larger ones widen the gutter.
const NUMBER_RIGHT: f32 = 56.0;
const MIN_DIGITS: usize = 4;
/// Kind (`fn`, `type`, `const`, `mod`) from the number's edge + 8, then the name 44 later.
const KIND_W: f32 = 44.0;
/// `Added` / `Body` at the right end of the first line, ending at x284.
const TRAIL_W: f32 = 48.0;
const ROW_PAD_RIGHT: f32 = 8.0;

pub fn kind_word(kind: Kind) -> &'static str {
    match kind {
        Kind::Function => "fn",
        Kind::Type => "type",
        Kind::Const => "const",
        Kind::Module => "mod",
    }
}

pub fn change_words(delta: Delta) -> &'static str {
    match delta {
        Delta::Added => "Added",
        Delta::Removed => "Removed",
        Delta::Signature => "Signature changed",
        Delta::Body => "Body changed",
    }
}

/// What a symbol row shows, decided once so it can be tested without drawing.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    /// The second line's words (`Signature changed`, `Removed`); `None` for a one-line row.
    pub second: Option<&'static str>,
    /// The quiet word at the right of the first line (`Added`, `Body`).
    pub trailing: Option<&'static str>,
    /// `Old` under the number: only a removal points at the old file.
    pub old: bool,
    /// The `API risk` warning on the second line.
    pub risk: bool,
}

impl Shape {
    /// In an added file every symbol is new, so its `+` covers them: no `Added` word.
    pub fn of(c: &SymbolChange, file_added: bool) -> Shape {
        let (second, trailing) = match c.delta {
            Delta::Signature | Delta::Removed => (Some(change_words(c.delta)), None),
            Delta::Added if file_added => (None, None),
            Delta::Added => (None, Some("Added")),
            Delta::Body => (None, Some("Body")),
        };
        Shape { second, trailing, old: c.old_side, risk: c.breaking() }
    }

    pub fn height(&self) -> f32 {
        if self.second.is_some() { ROW2_H } else { ROW_H }
    }
}

/// Digits the file's line-number column reserves: four, or more for longer numbers.
pub fn digits(symbols: &[SymbolChange]) -> usize {
    let longest = symbols.iter().map(|c| c.line).max().and_then(u32::checked_ilog10).map_or(0, |n| n as usize + 1);
    longest.max(MIN_DIGITS)
}

/// After the path in the diff's file header, `:17 · Backoff::next` or `old :12 · run`: the
/// line, then the name.
pub fn header_note(c: &SymbolChange) -> (String, &str) {
    (format!("{}:{}", if c.old_side { "old " } else { "" }, c.line), &c.name)
}

/// What a screen reader says: the whole path, side, line, kind, name, change and risk.
pub fn spoken(path: &str, c: &SymbolChange) -> String {
    let side = if c.old_side { "old" } else { "new" };
    let risk = if c.breaking() { ", API risk" } else { "" };
    format!("{path}, {side} line {}, {} {}, {}{risk}", c.line, kind_word(c.kind), c.name, change_words(c.delta))
}

/// Hover help as rows: `Before …` and `After …` when the signature changed, else the declaration.
pub fn tip(c: &SymbolChange) -> Vec<String> {
    match (c.delta, &c.old, &c.new) {
        (Delta::Signature, Some(old), Some(new)) => vec![format!("Before  {old}"), format!("After  {new}")],
        (Delta::Removed, Some(old), _) => vec![old.clone()],
        (_, _, Some(new)) => vec![new.clone()],
        _ => vec!["Show in the diff".to_owned()],
    }
}

/// The row of `file`'s `symbols` that navigation put you on, while it's still current.
pub fn selected(current: Option<(usize, LineRef)>, file: usize, symbols: &[SymbolChange]) -> Option<usize> {
    let (at_file, at) = current?;
    if at_file != file {
        return None;
    }
    symbols.iter().position(|c| c.line == at.line && c.old_side == (at.side == Side::Old))
}

fn sized(style: TextStyle) -> TextStyle {
    TextStyle { line_height: 16.0, ..style }
}

/// Public API that callers may trip on: a warning glyph and words, never color alone.
pub fn risk_tag(k: &Kit, t: &Tokens, tip: String) -> El {
    row()
        .gap(4.0)
        .items_center()
        .help(tip)
        .child(icon(&ic::WARNING, 12.0).color(t.deleted))
        .child(text("API risk").font(sized(k.ty.small_medium)).color(t.deleted).max_lines(1))
}

/// The tree guide at x16: through the row, or turning right at y12 under the last child.
fn guide(t: &Tokens, height: f32, last: bool) -> [El; 2] {
    if last {
        [el().absolute(GUIDE_X, 0.0).w(1.0).h(12.0).fill(t.border), el().absolute(GUIDE_X, 12.0).w(6.0).h(1.0).fill(t.border)]
    } else {
        [el().absolute(GUIDE_X, 0.0).w(1.0).h(height).fill(t.border), el()]
    }
}

/// The guide's start, under a file row's status glyph, when symbols follow it.
pub fn guide_start(t: &Tokens, row_h: f32) -> El {
    el().absolute(GUIDE_X, 20.0).w(1.0).h(row_h - 20.0).fill(t.border)
}

#[allow(clippy::too_many_arguments)]
pub fn symbol_row(k: &Kit, t: &Tokens, file: usize, i: usize, change: &Change, c: &SymbolChange, on: bool, last: bool, digits: usize) -> El {
    let shape = Shape::of(c, change.status == Status::Added);
    let h = shape.height();
    let mono = sized(k.ty.mono);
    let words = sized(k.ty.small);
    let number_w = digits as f32 * DIGIT_W;
    let number_left = NUMBER_RIGHT - MIN_DIGITS as f32 * DIGIT_W;
    // Hover brightens the line and kind; a removal keeps its red number.
    let number = text(c.line.to_string()).font(mono).w(number_w).align(Align::End);
    let number = if shape.old { number.color(t.deleted) } else { number.color(t.text3).group_color(t.text) };
    let mut first = row()
        .w_full()
        .h(16.0)
        .pr(ROW_PAD_RIGHT)
        .items_baseline()
        .child(el().w(number_left))
        .child(tabular(number))
        .child(el().w(8.0))
        .child(text(kind_word(c.kind)).font(mono).color(t.text3).group_color(t.text).w(KIND_W))
        .child(text(c.name.clone()).font(mono).color(t.text).max_lines(1).grow(1.0).shrink().elide_middle());
    if let Some(word) = shape.trailing {
        let ink = if c.delta == Delta::Added { t.added } else { t.text2 };
        first = first.child(text(word).font(words).color(ink).w(TRAIL_W).align(Align::End));
    }
    let mut body = col().w_full().pt(4.0).gap(1.0).child(first);
    if let Some(second) = shape.second {
        let old = if shape.old {
            // Quiet: the red number already says it's gone.
            text("Old").font(words).color(t.text3).w(number_w).align(Align::End)
        } else {
            el().w(number_w)
        };
        let mut line = row()
            .w_full()
            .h(16.0)
            .pr(ROW_PAD_RIGHT)
            .items_baseline()
            .child(el().w(number_left))
            .child(old)
            .child(el().w(8.0))
            .child(text(second).font(words).color(if shape.old { t.deleted } else { t.text2 }).max_lines(1).grow(1.0).shrink());
        if shape.risk {
            line = line.child(risk_tag(k, t, "Callers of this public API may break".to_owned()));
        }
        body = body.child(line);
    }
    let (line, old_side) = (c.line, c.old_side);
    let tip = tip(c);
    let mut r = col()
        .key(format!("symbol-{file}-{i}"))
        .role("button")
        .focusable(true)
        // Rune presses a focused button on Space; Return needs opting in.
        .press_on_return()
        .label(spoken(&change.file, c))
        .help(tip[0].clone())
        .w_full()
        .h(h)
        .radius(4.0)
        .fill(if on { t.selected } else { Color::TRANSPARENT })
        .hover_group_pointer()
        .focus_ring(2.0, -2.0, t.accent)
        .focus_ring_radius(4.0)
        .child(body);
    for more in &tip[1..] {
        r = r.help_row(more.clone());
    }
    if on {
        r = r.child(el().absolute(0.0, (h - 16.0) / 2.0).w(2.0).h(16.0).radius(1.0).fill(t.accent));
    } else {
        // The selection fill hides the guide, as if the guide ran under it.
        for g in guide(t, h, last) {
            r = r.child(g);
        }
    }
    // Keep the target in view with its file above it when the pane has room (the file first,
    // then the row, so a short pane favours the row).
    let (file_key, row_key) = (format!("file-group-{file}/file-head"), format!("symbol-{file}-{i}"));
    r.on_press(move |s: &mut State, tx: &mut Tx| {
        s.jump_to_symbol(file, line, old_side, tx);
        tx.scroll_into_view_in("files", file_key.clone());
        tx.scroll_into_view_in("files", row_key.clone());
    })
}

/// A row of Changes: a file, then with the outline on, a note for a partial patch and each symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    File(usize),
    Note(usize),
    Symbol(usize, usize),
}

/// Which row each file starts at. Changes lists symbols as rows of their own, so a file with
/// thousands of them only builds those near the view.
pub struct Outline {
    /// Each file's first row, then the number of rows.
    starts: Vec<usize>,
    /// Whether each file's note comes before its symbols.
    notes: Vec<bool>,
    /// Digits each file's line numbers need.
    digits: Vec<usize>,
}

impl Outline {
    /// `symbols` gives each of `changes` the ones to list.
    pub fn new<'a>(changes: &[Change], symbols: impl Fn(usize) -> &'a [SymbolChange]) -> Outline {
        let (mut starts, mut notes, mut digits_of) = (vec![0], Vec::with_capacity(changes.len()), Vec::with_capacity(changes.len()));
        for (i, change) in changes.iter().enumerate() {
            let symbols = symbols(i);
            let note = change.truncated && !symbols.is_empty();
            starts.push(starts[i] + 1 + usize::from(note) + symbols.len());
            notes.push(note);
            digits_of.push(digits(symbols));
        }
        Outline { starts, notes, digits: digits_of }
    }

    pub fn rows(&self) -> usize {
        self.starts.last().copied().unwrap_or(0)
    }

    pub fn line(&self, row: usize) -> Line {
        let file = self.starts.partition_point(|&at| at <= row).saturating_sub(1);
        match row - self.starts.get(file).copied().unwrap_or(0) {
            0 => Line::File(file),
            1 if self.notes.get(file) == Some(&true) => Line::Note(file),
            n => Line::Symbol(file, n - 1 - usize::from(self.notes.get(file) == Some(&true))),
        }
    }

    pub fn digits(&self, file: usize) -> usize {
        self.digits.get(file).copied().unwrap_or(MIN_DIGITS)
    }
}

pub const fn note_height() -> f32 {
    NOTE_H
}

/// The note over a partly read file's symbols.
pub fn note_row(k: &Kit, t: &Tokens) -> El {
    let [g, _] = guide(t, NOTE_H, false);
    row()
        .w_full()
        .h(NOTE_H)
        .pl(32.0)
        .items_center()
        .help("OpenCode sent part of this file, so some symbols may be missing")
        .child(text("From the part OpenCode sent").font(sized(k.ty.small)).color(t.text3).max_lines(1).shrink())
        .child(g)
}

/// The outline is on and no file has a symbol it could read.
pub fn none_found(k: &Kit, t: &Tokens) -> El {
    row()
        .w_full()
        .h(NOTE_H)
        .pl(8.0)
        .items_center()
        .child(text("No changed functions or types found").font(sized(k.ty.small)).color(t.text3).max_lines(1).shrink())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sym(name: &str, delta: Delta, public: bool, line: u32, old_side: bool) -> SymbolChange {
        SymbolChange { name: name.into(), of: String::new(), kind: Kind::Function, delta, public, old: None, new: None, line, old_side }
    }

    #[test]
    fn added_files_drop_the_added_word_and_mixed_files_keep_it() {
        let launch = sym("Launch::new", Delta::Added, true, 38, false);
        let in_new_file = Shape::of(&launch, true);
        assert_eq!(in_new_file, Shape { second: None, trailing: None, old: false, risk: false });
        assert_eq!(in_new_file.height(), 24.0);
        assert_eq!(Shape::of(&launch, false).trailing, Some("Added"));
        let body = Shape::of(&sym("Backoff::new", Delta::Body, true, 12, false), false);
        assert_eq!((body.second, body.trailing, body.height()), (None, Some("Body"), 24.0), "Body is one quiet word on the first line");
    }

    #[test]
    fn signatures_and_removals_take_a_second_line() {
        let next = Shape::of(&sym("Backoff::next", Delta::Signature, true, 17, false), false);
        assert_eq!(next, Shape { second: Some("Signature changed"), trailing: None, old: false, risk: true });
        assert_eq!(next.height(), 40.0);
        let reset = Shape::of(&sym("Backoff::reset", Delta::Removed, true, 22, true), false);
        assert_eq!(reset, Shape { second: Some("Removed"), trailing: None, old: true, risk: true }, "only a removal shows Old");
        let private = Shape::of(&sym("helper", Delta::Removed, false, 3, true), false);
        assert!(!private.risk && private.old);
    }

    #[test]
    fn the_number_column_widens_past_four_digits() {
        assert_eq!(digits(&[]), 4);
        assert_eq!(digits(&[sym("a", Delta::Body, false, 7, false), sym("b", Delta::Body, false, 1234, false)]), 4);
        assert_eq!(digits(&[sym("a", Delta::Body, false, 12345, false)]), 5);
    }

    #[test]
    fn labels_say_side_line_and_change_in_words() {
        let next = SymbolChange {
            old: Some("pub fn next(&mut self) -> Duration".into()),
            new: Some("pub fn next(&mut self, roll: f32) -> Duration".into()),
            ..sym("Backoff::next", Delta::Signature, true, 17, false)
        };
        assert_eq!(header_note(&next), (":17".to_owned(), "Backoff::next"));
        assert_eq!(spoken("src/net/backoff.rs", &next), "src/net/backoff.rs, new line 17, fn Backoff::next, Signature changed, API risk");
        assert_eq!(tip(&next), ["Before  pub fn next(&mut self) -> Duration", "After  pub fn next(&mut self, roll: f32) -> Duration"]);
        let gone = sym("old_api", Delta::Removed, false, 12, true);
        assert_eq!(header_note(&gone), ("old :12".to_owned(), "old_api"));
        assert_eq!(spoken("lib.rs", &gone), "lib.rs, old line 12, fn old_api, Removed");
        assert_eq!(tip(&gone), ["Show in the diff"]);
        // Shown as a bare word, spoken in full.
        let body = sym("Backoff::new", Delta::Body, false, 12, false);
        assert_eq!(spoken("b.rs", &body), "b.rs, new line 12, fn Backoff::new, Body changed");
        let added = sym("launch", Delta::Added, true, 114, false);
        assert_eq!(spoken("probe.rs", &added), "probe.rs, new line 114, fn launch, Added", "the label keeps Added in a new file");
    }

    #[test]
    fn the_selected_row_matches_file_side_and_line() {
        let syms = [sym("a", Delta::Body, false, 12, true), sym("b", Delta::Added, false, 12, false)];
        let new12 = LineRef::new(Side::New, 12);
        let old12 = LineRef::new(Side::Old, 12);
        assert_eq!(selected(Some((3, new12)), 3, &syms), Some(1), "same number on the other side is a different line");
        assert_eq!(selected(Some((3, old12)), 3, &syms), Some(0));
        assert_eq!(selected(Some((2, new12)), 3, &syms), None, "another file");
        assert_eq!(selected(Some((3, LineRef::new(Side::New, 40))), 3, &syms), None);
        assert_eq!(selected(None, 3, &syms), None);
    }
}
