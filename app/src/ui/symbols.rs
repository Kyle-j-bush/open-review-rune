//! The symbol map (`m`): which functions and types changed, with API breaks first. It sits above
//! the diff, and a row jumps to its line there.

use rune::{El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::Kit;

use super::{label, path_label, spacer, tabular};
use crate::state::State;
use crate::symbols::{Delta, Kind, SymbolChange, Tally};
use crate::theme::{Tokens, size};

/// Height of the map; the diff keeps the rest of the pane.
const MAP_H: f32 = 300.0;
const ROW_H: f32 = 26.0;

fn kind_word(kind: Kind) -> &'static str {
    match kind {
        Kind::Function => "fn",
        Kind::Type => "type",
        Kind::Const => "const",
        Kind::Module => "mod",
    }
}

/// How it changed, as a shape plus a color (design-system §1.3).
fn delta_glyph(k: &Kit, t: &Tokens, delta: Delta) -> El {
    let (glyph, color, tip) = match delta {
        Delta::Added => ("+", t.added, "Added"),
        Delta::Removed => ("−", t.deleted, "Removed"),
        Delta::Signature => ("~", t.modified, "Signature changed"),
        Delta::Body => ("•", t.text3, "Body changed"),
    };
    el().size(12.0, 16.0).center().child(text(glyph).font(k.ty.ui_medium).color(color)).help(tip)
}

fn tag(k: &Kit, t: &Tokens, words: &str, color: rune::Color, tip: &str) -> El {
    text(words.to_owned()).font(k.ty.small_medium).color(color).px(4.0).radius(4.0).border(1.0, t.border).help(tip.to_owned())
}

/// `2 breaking  +3 −1 ~2 •5`, leaving out zeros.
pub fn tally_row(k: &Kit, t: &Tokens, tally: Tally) -> El {
    let mut r = row().gap(8.0).items_center();
    if tally.breaking > 0 {
        r = r.child(tag(k, t, &format!("{} breaking", tally.breaking), t.deleted, "Public API removed or with a new signature"));
    }
    for (n, glyph, color, tip) in [
        (tally.added, "+", t.added, "Added"),
        (tally.removed, "−", t.deleted, "Removed"),
        (tally.signature, "~", t.modified, "Signature changed"),
        (tally.body, "•", t.text3, "Body changed"),
    ] {
        if n > 0 {
            r = r.child(tabular(text(format!("{glyph}{n}")).font(k.ty.mono).color(color)).help(tip));
        }
    }
    r
}

fn symbol_row(k: &Kit, t: &Tokens, file: usize, i: usize, c: &SymbolChange) -> El {
    let (line, old_side) = (c.line, c.old_side);
    let mut top = row()
        .w_full()
        .h(ROW_H)
        .gap(8.0)
        .items_center()
        .child(delta_glyph(k, t, c.delta))
        .child(text(kind_word(c.kind)).font(k.ty.mono).color(t.text3).w(36.0))
        .child(text(c.name.clone()).font(k.ty.mono).color(if c.public { t.text } else { t.text2 }).max_lines(1).shrink())
        .child(spacer());
    if c.breaking() {
        top = top.child(tag(k, t, "Breaking", t.deleted, "Callers of this public API may break"));
    } else if c.public {
        top = top.child(label(k, t, "API").help("Part of the public API"));
    }
    let mut body = col().w_full().child(top);
    if c.delta == Delta::Signature {
        let sig = |words: &Option<String>, glyph: &str, color| {
            let words = words.clone().unwrap_or_default();
            row().w_full().h(20.0).pl(20.0).gap(8.0).items_center()
                .child(text(glyph.to_owned()).font(k.ty.mono).color(color).w(12.0))
                .child(text(words.clone()).font(k.ty.mono).color(t.text2).max_lines(1).shrink().help(words))
        };
        body = body.child(sig(&c.old, "−", t.deleted)).child(sig(&c.new, "+", t.added)).pb(4.0);
    }
    row()
        .key(format!("symbol-{file}-{i}"))
        .role("button")
        .focusable(true)
        .label(format!("{} {}", kind_word(c.kind), c.name))
        .help("Show in the diff")
        .w_full()
        .px(12.0)
        .radius(4.0)
        .hover_fill(t.hover)
        .child(body)
        .on_press(move |s: &mut State, tx: &mut Tx| s.jump_to_symbol(file, line, old_side, tx))
}

pub fn symbol_map(s: &State, k: &Kit, t: &Tokens) -> El {
    let tally = Tally::of(s.symbols.iter().flatten());
    let header = row()
        .w_full()
        .h(size::ROW_H)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .child(label(k, t, "Symbols"))
        .child(tally_row(k, t, tally))
        .child(spacer())
        .child(label(k, t, "m to hide"));
    let mut list = col().key("symbol-list").w_full().grow(1.0).shrink().px(4.0).pb(8.0).scroll(ScrollSpec { stick_bottom: false });
    if tally.total() == 0 {
        let read = s.changes.iter().any(|c| crate::symbols::supported(&c.file));
        let words = if read { "No functions or types changed" } else { "No files in a language it reads" };
        list = list.child(text(words).font(k.ty.ui).color(t.text3).px(12.0).py(8.0));
    }
    for (file, (change, symbols)) in s.changes.iter().zip(&s.symbols).enumerate() {
        if symbols.is_empty() {
            continue;
        }
        list = list.child(
            row().key(format!("symbol-file-{file}")).w_full().h(size::GROUP_H).px(12.0).gap(8.0).items_center().help(change.file.clone())
                .child(path_label(k, t, &change.file, true, false, true))
                .child(tally_row(k, t, Tally::of(symbols))),
        );
        for (i, c) in symbols.iter().enumerate() {
            list = list.child(symbol_row(k, t, file, i, c));
        }
    }
    col().key("symbol-map").w_full().h(MAP_H).border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(header).child(list)
}
