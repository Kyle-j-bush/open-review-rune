//! The symbol outline (`m`): under each file in Changes, the functions and types it changed, in
//! the order the diff shows them. Each row says which side and line it's on and jumps there.

use rune::{El, Tx, col, el, icon, row, text};
use rune_kit::Kit;
use rune_kit::diff::{LineRef, Side};
use rune_theme_opencode::icons as ic;

use super::{Sel, list_row, tabular};
use crate::model::Change;
use crate::state::State;
use crate::symbols::{Delta, Kind, SymbolChange};
use crate::theme::Tokens;

/// Two lines: where and what on top, how it changed below.
const ROW_H: f32 = 40.0;
/// Lines the side-and-line label up under the file name (bar 2 + gap 8 + indent 12 + gap 8).
const INDENT: f32 = 12.0;
const LINE_W: f32 = 52.0;
const KIND_W: f32 = 36.0;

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

/// `New 17`, or `Old 12` for a line only the old file has.
pub fn line_label(c: &SymbolChange) -> String {
    format!("{} {}", if c.old_side { "Old" } else { "New" }, c.line)
}

/// After the path in the diff's file header, `:17 · Backoff::next` or `old :12 · run`: the
/// line, then the name.
pub fn header_note(c: &SymbolChange) -> (String, &str) {
    (format!("{}:{}", if c.old_side { "old " } else { "" }, c.line), &c.name)
}

/// What a screen reader says: the whole path, side, line, kind, name and change.
pub fn spoken(path: &str, c: &SymbolChange) -> String {
    let side = if c.old_side { "old" } else { "new" };
    let risk = if c.breaking() { ", API risk" } else { "" };
    format!("{path}, {side} line {}, {} {}, {}{risk}", c.line, kind_word(c.kind), c.name, change_words(c.delta))
}

/// Hover help: the old and new signature when it changed, else the declaration.
pub fn tip(c: &SymbolChange) -> String {
    match (c.delta, &c.old, &c.new) {
        (Delta::Signature, Some(old), Some(new)) => format!("Before  {old}\nAfter  {new}"),
        (Delta::Removed, Some(old), _) => old.clone(),
        (_, _, Some(new)) => new.clone(),
        _ => "Show in the diff".to_owned(),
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

/// Public API that callers may trip on: a warning glyph and words, never color alone.
pub fn risk_tag(k: &Kit, t: &Tokens, tip: String) -> El {
    row()
        .h(16.0)
        .px(4.0)
        .gap(4.0)
        .items_center()
        .radius(4.0)
        .border(1.0, t.border)
        .help(tip)
        .child(icon(&ic::WARNING, 12.0).color(t.deleted))
        .child(text("API risk").font(k.ty.small_medium).color(t.deleted).max_lines(1))
}

fn symbol_row(k: &Kit, t: &Tokens, file: usize, i: usize, path: &str, c: &SymbolChange, on: bool) -> El {
    let (line, old_side) = (c.line, c.old_side);
    let top = row()
        .w_full()
        .h(20.0)
        .gap(8.0)
        .items_center()
        .child(tabular(text(line_label(c)).font(k.ty.small).color(if on { t.accent } else { t.text3 })).w(LINE_W))
        .child(text(kind_word(c.kind)).font(k.ty.mono).color(t.text3).w(KIND_W))
        .child(text(c.name.clone()).font(k.ty.mono).color(t.text).max_lines(1).shrink().elide_middle());
    let mut how = row()
        .w_full()
        .h(16.0)
        .pl(LINE_W + 8.0)
        .gap(8.0)
        .items_center()
        .child(text(change_words(c.delta)).font(k.ty.small).color(t.text2).max_lines(1).shrink());
    if c.breaking() {
        how = how.child(risk_tag(k, t, "Callers of this public API may break".to_owned()));
    }
    list_row(format!("symbol-{file}-{i}"), t, ROW_H, if on { Sel::Strong } else { Sel::None }, false)
        .role("button")
        .focusable(true)
        // Rune presses a focused button on Space; Return needs opting in.
        .press_on_return()
        .label(spoken(path, c))
        .help(tip(c))
        .child(el().w(INDENT))
        .child(col().grow(1.0).shrink().child(top).child(how))
        .on_press(move |s: &mut State, tx: &mut Tx| s.jump_to_symbol(file, line, old_side, tx))
}

/// The rows under `change`'s file row: a note for a partial patch, then each symbol.
pub fn rows(k: &Kit, t: &Tokens, file: usize, change: &Change, symbols: &[SymbolChange], current: Option<(usize, LineRef)>) -> Vec<El> {
    if symbols.is_empty() {
        return Vec::new();
    }
    let on = selected(current, file, symbols);
    let mut out = Vec::with_capacity(symbols.len() + 1);
    if change.truncated {
        out.push(
            text("From the part OpenCode sent")
                .font(k.ty.small)
                .color(t.text3)
                .h(20.0)
                .pl(2.0 + 8.0 + INDENT + 8.0)
                .max_lines(1)
                .help("OpenCode sent part of this file, so some symbols may be missing"),
        );
    }
    for (i, c) in symbols.iter().enumerate() {
        out.push(symbol_row(k, t, file, i, &change.file, c, on == Some(i)));
    }
    out
}

/// The outline is on and no file has a symbol it could read.
pub fn none_found(k: &Kit, t: &Tokens) -> El {
    text("No changed functions or types found").font(k.ty.small).color(t.text3).px(12.0).py(4.0).max_lines(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sym(name: &str, delta: Delta, public: bool, line: u32, old_side: bool) -> SymbolChange {
        SymbolChange { name: name.into(), kind: Kind::Function, delta, public, old: None, new: None, line, old_side }
    }

    #[test]
    fn labels_say_side_line_and_change_in_words() {
        let next = SymbolChange {
            old: Some("pub fn next(&mut self) -> Duration".into()),
            new: Some("pub fn next(&mut self, roll: f32) -> Duration".into()),
            ..sym("Backoff::next", Delta::Signature, true, 17, false)
        };
        assert_eq!(line_label(&next), "New 17");
        assert_eq!(header_note(&next), (":17".to_owned(), "Backoff::next"));
        assert_eq!(spoken("src/net/backoff.rs", &next), "src/net/backoff.rs, new line 17, fn Backoff::next, Signature changed, API risk");
        assert_eq!(tip(&next), "Before  pub fn next(&mut self) -> Duration\nAfter  pub fn next(&mut self, roll: f32) -> Duration");
        let gone = sym("old_api", Delta::Removed, false, 12, true);
        assert_eq!(line_label(&gone), "Old 12");
        assert_eq!(header_note(&gone), ("old :12".to_owned(), "old_api"));
        assert_eq!(spoken("lib.rs", &gone), "lib.rs, old line 12, fn old_api, Removed");
        assert_eq!(tip(&gone), "Show in the diff");
        assert_eq!(change_words(Delta::Body), "Body changed");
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
