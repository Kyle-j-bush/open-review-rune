//! The API review (`⇧ A`): every public function or type that was removed or got a new signature,
//! across the selected changes, with the words that differ marked. What may break is a guess from
//! the declaration alone, so it says "may".

use std::rc::Rc;

use rune::{Color, El, GrowthSpec, ScrollSpec, TextHighlight, Tx, col, el, row, text};
use rune_kit::Kit;
use rune_kit::diff::Side;

use super::{is_here, jump_from_map, plural, rail};
use crate::map::{At, Item, Map};
use crate::state::State;
use crate::symbols::Delta;
use crate::theme::Tokens;
use crate::ui::{spacer, split_path, symbols, tabular};

const FILE_H: f32 = 28.0;
/// A change with one-line signatures; Rune measures the rest as they show.
const CHANGE_H: f32 = 92.0;

#[derive(Clone, Copy)]
enum Line {
    File(usize),
    Change(At),
}

impl Line {
    fn key(self) -> String {
        match self {
            Line::File(c) => format!("api-file-{c}"),
            Line::Change((c, i)) => format!("api-{c}-{i}"),
        }
    }
}

/// Each file with something to review, then its changes in diff order.
fn lines(map: &Map) -> Vec<Line> {
    map.cards.iter().enumerate().filter(|(_, card)| card.risks() > 0).flat_map(|(c, card)| {
        let changes = card.items.iter().enumerate().filter(|(_, item)| item.change.breaking()).map(move |(i, _)| Line::Change((c, i)));
        std::iter::once(Line::File(c)).chain(changes)
    }).collect()
}

/// Scrolls to the change you last opened.
pub fn reveal(s: &State, tx: &mut Tx) {
    let at = s.target.and_then(|t| Some((t.file, t.line?)));
    if let Some(at) = at.and_then(|(file, line)| s.map.item_at(file, line.line, line.side == Side::Old)) {
        tx.scroll_into_view_in("map-api-list", Line::Change(at).key());
    }
}

fn change_row(k: &Kit, t: &Tokens, map: &Map, at: At, path: &str, item: &Item, on: bool) -> El {
    let c = &item.change;
    let removed = c.delta == Delta::Removed;
    let (glyph, ink) = if removed {
        (text("−").font(k.ty.ui_medium).color(t.deleted), t.deleted)
    } else {
        (el().size(6.0, 6.0).radius(3.0).fill(t.modified), t.text2)
    };
    let place = if c.old_side { format!("old :{}", c.line) } else { format!(":{}", c.line) };
    let mut out = col().key(Line::Change(at).key()).w_full().px(12.0).py(8.0).gap(4.0).radius(4.0)
        .role("button").focusable(true).press_on_return().label(symbols::spoken(path, c)).help("Show in the diff")
        .fill(if on { t.selected } else { Color::TRANSPARENT }).hover_fill(if on { t.selected } else { t.hover })
        .focus_ring(2.0, -2.0, t.accent)
        .child(row().w_full().h(20.0).gap(8.0).items_center()
            .child(el().size(12.0, 16.0).center().child(glyph))
            .child(text(c.name.clone()).font(k.ty.mono).color(t.text).max_lines(1).shrink().elide_middle())
            .child(text(symbols::change_words(c.delta)).font(k.ty.small).color(ink).max_lines(1))
            .child(spacer())
            .child(tabular(text(place).font(k.ty.small).color(t.text3).max_lines(1))));
    let [old_words, new_words] = map.words.get(&at).cloned().unwrap_or_default();
    let new = c.new.as_ref().filter(|_| !removed);
    for (sig, words, sign, ink, fill, mark) in [
        (c.old.as_ref(), old_words, "−", t.deleted, t.deleted_bg, t.deleted_word),
        (new, new_words, "+", t.added, t.added_bg, t.added_word),
    ] {
        let Some(sig) = sig else { continue };
        out = out.child(row().w_full().px(8.0).py(2.0).gap(8.0).items_start().radius(4.0).fill(fill)
            .child(text(sign).font(k.ty.mono).color(ink))
            .child(text(sig.clone()).font(k.ty.mono).color(t.text).wrap().min_w(0.0).grow(1.0)
                .text_highlights(words.into_iter().map(|w| TextHighlight::new(w, mark)))));
    }
    if on {
        out = out.child(rail(t, 36.0));
    }
    let to = (item.patch, c.line, c.old_side);
    out.on_press(move |s: &mut State, tx: &mut Tx| jump_from_map(s, to, tx))
}

pub fn pane(s: &State, k: &Kit, t: &Tokens, map: Rc<Map>) -> El {
    let lines = lines(&map);
    let partial = map.files.iter().filter(|f| f.partial).count();
    // What the list can't vouch for: files OpenCode cut short.
    let unread = (partial > 0).then(|| text(format!("{} partly read", plural(partial, "file", "files")))
        .font(k.ty.small).color(t.text3).max_lines(1).help("OpenCode sent part of these, so changes may be missing"));
    if lines.is_empty() {
        return col().key("map-api").w_full().grow(1.0).shrink().items_center().gap(4.0)
            .child(crate::ui::note(k, t, "No public API changes found")).children(unread);
    }
    let risky = || map.cards.iter().flat_map(|c| &c.items).filter(|i| i.change.breaking());
    let removed = risky().filter(|i| i.change.delta == Delta::Removed).count();
    let changed = risky().count() - removed;
    let mut words = Vec::new();
    if removed > 0 {
        words.push(format!("{removed} removed"));
    }
    if changed > 0 {
        words.push(plural(changed, "signature changed", "signatures changed"));
    }
    let head = row().key("map-api-head").w_full().h(FILE_H).px(16.0).gap(8.0).items_center()
        .child(text(words.join(", ")).font(k.ty.ui_medium).color(t.text).max_lines(1))
        .child(text("Callers may break").font(k.ty.small).color(t.text3).max_lines(1).shrink()
            .help("Read from public declarations; callers aren't checked"))
        .child(spacer()).children(unread);
    let here = (s.preview.is_none() && !s.map.stale).then(|| (s.current_file(), s.current_line().map(|(_, at)| at)));
    let (k, t, count) = (k.clone(), *t, lines.len());
    let keys = lines.clone();
    let rows = col().key("map-api-rows").w_full().growth(GrowthSpec::default()).virtual_rows(
        count,
        CHANGE_H,
        move |_: &State, i| keys.get(i).map_or_else(String::new, |l| l.key()).into(),
        move |_: &State, i| match lines.get(i) {
            Some(&Line::File(c)) => {
                let (dir, name) = split_path(&map.cards[c].path);
                row().w_full().h(FILE_H).px(12.0).gap(8.0).items_center().help(map.cards[c].path.clone())
                    .child(text(name.to_owned()).font(k.ty.ui_medium).color(t.text2).max_lines(1))
                    .child(text(dir.to_owned()).font(k.ty.small).color(t.text3).max_lines(1).shrink().elide_middle())
            }
            Some(&Line::Change(at)) => map.item(at).map_or_else(el, |item| change_row(&k, &t, &map, at, &map.cards[at.0].path, item, is_here(item, here))),
            None => el(),
        },
    );
    col().key("map-api").w_full().grow(1.0).shrink().child(head)
        .child(super::super::arrows_within(col().key("map-api-list").w_full().grow(1.0).min_h(0.0).px(4.0).pb(8.0).scroll(ScrollSpec { stick_bottom: false }).child(rows), "map-api-list"))
}
