//! The overview a large change opens on: every changed file as a tile under its folder, larger for
//! more changed lines. Rows of tiles rather than a packed treemap, so names stay readable, the
//! list scrolls and only the rows near the view are built.

use std::ops::Range;
use std::rc::Rc;

use rune::{El, GrowthSpec, Key, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::Kit;
use rune_theme_opencode::icons as ic;

use super::{plural, rail, summary};
use crate::map::{FileChange, Map};
use crate::model::Status;
use crate::state::State;
use crate::theme::Tokens;
use crate::ui::{counts, spacer, split_path, status_glyph};

const TILE_MIN_W: f32 = 136.0;
const TILE_MAX_W: f32 = 360.0;
const GAP: f32 = 6.0;
const FOLDER_H: f32 = 28.0;
/// Around the tiles, scroll bar included.
const PAD: f32 = 12.0;

/// The width and height `lines` ask for. The square root keeps a lockfile from hiding the rest.
fn tile_size(lines: u32) -> [f32; 2] {
    let w = (96.0 + 14.0 * (lines as f32).sqrt()).clamp(TILE_MIN_W, TILE_MAX_W);
    [w, if lines >= 300 { 92.0 } else if lines >= 60 { 72.0 } else { 52.0 }]
}

#[derive(Clone, Debug, PartialEq)]
enum Line {
    Folder(usize),
    /// Files side by side, and how much to stretch them so they fill the row.
    Tiles { files: Range<usize>, stretch: f32, h: f32 },
}

impl Line {
    fn key(&self) -> String {
        match self {
            Line::Folder(i) => format!("overview-folder-{i}"),
            Line::Tiles { files, .. } => format!("overview-tiles-{}", files.start),
        }
    }

    fn height(&self) -> f32 {
        match self {
            Line::Folder(_) => FOLDER_H,
            Line::Tiles { h, .. } => h + GAP,
        }
    }

    fn has(&self, file: usize) -> bool {
        matches!(self, Line::Tiles { files, .. } if files.contains(&file))
    }
}

fn wide(f: &FileChange, room: f32) -> f32 {
    tile_size(f.lines())[0].min(room)
}

/// Every folder and its tiles, wrapped to `room`.
fn lines(map: &Map, room: f32) -> Vec<Line> {
    let mut out = Vec::new();
    for (i, folder) in map.folders.iter().enumerate() {
        out.push(Line::Folder(i));
        let (mut start, mut used) = (folder.files.start, 0.0);
        let row = |files: Range<usize>, used: f32, full: bool| {
            let gaps = (files.len() - 1) as f32 * GAP;
            let stretch = if full { (room - gaps) / (used - gaps) } else { 1.0 };
            // Largest first, so the first tile sets the height.
            Line::Tiles { h: tile_size(map.files[files.start].lines())[1], files, stretch }
        };
        for f in folder.files.clone() {
            let w = wide(&map.files[f], room);
            if f > start && used + GAP + w > room {
                out.push(row(start..f, used, true));
                (start, used) = (f, 0.0);
            }
            used += if f > start { GAP + w } else { w };
        }
        if start < folder.files.end {
            out.push(row(start..folder.files.end, used, false));
        }
    }
    out
}

fn room(pane_w: f32) -> f32 {
    (pane_w - 2.0 * PAD).max(TILE_MIN_W)
}

/// Scrolls to `path`'s tile.
pub fn reveal(path: String, tx: &mut Tx) {
    tx.read_layout("map-overview", move |s: &mut State, rect, tx| {
        let (Some([_, _, w, _]), Some(map)) = (rect, &s.map.map) else { return };
        let Some(at) = map.files.iter().position(|f| f.path == path) else { return };
        if let Some(line) = lines(map, room(w)).iter().find(|l| l.has(at)) {
            tx.scroll_into_view_in("map-overview", line.key());
        }
    });
}

/// The tile an arrow key goes to from tile `at`: along the row, or the nearest one above or below.
fn neighbour(map: &Map, lines: &[Line], room: f32, at: usize, key: &Key) -> Option<usize> {
    let rows: Vec<(&Range<usize>, f32)> = lines.iter().filter_map(|l| match l {
        Line::Tiles { files, stretch, .. } => Some((files, *stretch)),
        Line::Folder(_) => None,
    }).collect();
    let r = rows.iter().position(|(files, _)| files.contains(&at))?;
    let to = match key {
        Key::Left => return at.checked_sub(1),
        Key::Right => return (at + 1 < map.files.len()).then_some(at + 1),
        Key::Up => r.checked_sub(1)?,
        Key::Down => r + 1,
        _ => return None,
    };
    let middles = |(files, stretch): &(&Range<usize>, f32)| {
        let mut x = 0.0;
        (*files).clone().map(|f| {
            let w = wide(&map.files[f], room) * stretch;
            x += w + GAP;
            (f, x - GAP - w / 2.0)
        }).collect::<Vec<_>>()
    };
    let from = middles(&rows[r]).into_iter().find(|(f, _)| *f == at)?.1;
    middles(rows.get(to)?).into_iter().min_by(|a, b| (a.1 - from).abs().total_cmp(&(b.1 - from).abs())).map(|(f, _)| f)
}

fn tile_key(file: usize) -> String {
    format!("overview-tile-{file}")
}

fn tile(s: &State, k: &Kit, t: &Tokens, map: &Map, i: usize, [w, h]: [f32; 2], on: bool) -> El {
    let f = &map.files[i];
    let card = f.card.and_then(|c| map.cards.get(c));
    let patch = if s.map.stale { s.file_by_path(&f.path) } else { Some(f.patch) };
    let (gone, viewed) = (f.status == Status::Deleted, patch.is_some_and(|i| s.is_viewed(i)));
    let (word, fill) = match f.status {
        Status::Added => ("Added", t.added_bg),
        Status::Deleted => ("Deleted", t.deleted_bg),
        Status::Modified => ("Modified", t.raised),
    };
    let risks = card.map_or(0, |c| c.risks());
    let what = card.map(summary);
    let mut label = format!("{}, {word}, {} added, {} removed", f.path, f.additions, f.deletions);
    if risks > 0 {
        label.push_str(", API risk");
    }
    if viewed {
        label.push_str(", viewed");
    }
    let name = split_path(&f.path).1;
    let title = text(name.to_owned()).font(k.ty.ui_medium).color(if gone || viewed { t.text2 } else { t.text }).max_lines(1).shrink().elide_middle();
    let mut head = row().w_full().h(20.0).gap(6.0).items_center()
        .child(status_glyph(k, t, f.status))
        .child(if gone { title.strike(0, name.len(), Some(t.deleted)) } else { title })
        .child(spacer());
    if risks > 0 {
        head = head.child(icon(&ic::WARNING, 12.0).color(t.deleted));
    }
    let tally = if f.lines() > 0 { counts(k, t, f.additions, f.deletions) } else { text("No text changes").font(k.ty.small).color(t.text2).max_lines(1) };
    // Added against removed, across the tile.
    let mut share = row().absolute(8.0, h - 6.0).w(w - 16.0).h(2.0).radius(1.0);
    for (lines, ink) in [(f.additions, t.added), (f.deletions, t.deleted)] {
        if lines > 0 {
            share = share.child(el().w_frac(lines as f32 / f.lines() as f32).h_full().fill(ink));
        }
    }
    let mut out = col().key(tile_key(i)).w(w).h(h).px(8.0).pt(5.0).radius(6.0)
        .role("button").focusable(true).press_on_return().label(label).help(f.path.clone())
        .help_row(match &what { Some(what) => format!("{what}  ·  Show its links"), None => "Show in the diff".to_owned() })
        .fill(if on { t.selected } else { fill }).hover_fill(if on { t.selected } else { t.hover })
        .focus_ring(2.0, -2.0, t.accent)
        .child(head).child(row().h(18.0).pl(18.0).items_center().child(tally));
    if let Some(what) = what.filter(|_| h > 60.0) {
        out = out.child(row().w_full().h(18.0).pl(18.0).items_center().child(text(what).font(k.ty.small).color(t.text2).max_lines(1).shrink()));
    }
    out = if gone { out.border(1.0, t.deleted).border_dash(4.0, 4.0) } else { out.border(1.0, t.border) }.child(share);
    if on {
        out = out.child(rail(t, h));
    }
    let path = f.path.clone();
    out.on_press(move |s: &mut State, tx: &mut Tx| s.open_from_map(&path, tx))
}

/// `current` is the file being read; `pane_w` the pane's width.
pub fn pane(k: &Kit, t: &Tokens, map: Rc<Map>, current: Option<String>, pane_w: f32) -> El {
    let room = room(pane_w);
    let lines = Rc::new(lines(&map, room));
    let (k, t, count) = (k.clone(), *t, lines.len());
    let (keys, heights) = (lines.clone(), lines.clone());
    let folder = move |k: &Kit, map: &Map, i: usize| {
        let f = &map.folders[i];
        let dir = if f.dir.is_empty() { "/" } else { &f.dir };
        row().w_full().h(FOLDER_H).gap(8.0).items_center()
            .child(text(dir.to_owned()).font(k.ty.small_medium).color(t.text2).max_lines(1).shrink().elide_middle())
            .child(text(plural(f.files.len(), "file", "files")).font(k.ty.small).color(t.text3).max_lines(1))
            .child(counts(k, &t, f.additions, f.deletions))
    };
    let rows = col().key("overview-rows").w_full().growth(GrowthSpec::default()).virtual_rows(
        count,
        52.0 + GAP,
        move |_: &State, i| keys.get(i).map_or_else(String::new, Line::key).into(),
        move |s: &State, i| match lines.get(i) {
            Some(&Line::Folder(i)) => folder(&k, &map, i),
            Some(Line::Tiles { files, stretch, h }) => {
                let tiles = files.clone().map(|f| {
                    let size = [wide(&map.files[f], room) * stretch, *h];
                    let (map, lines) = (map.clone(), lines.clone());
                    tile(s, &k, &t, &map, f, size, current.as_ref() == Some(&map.files[f].path))
                        .on_key(move |_: &mut State, ev, tx| {
                            if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.shift {
                                return false;
                            }
                            let Some(to) = neighbour(&map, &lines, room, f, &ev.key) else {
                                // At an edge an arrow does nothing, rather than change turns.
                                return matches!(ev.key, Key::Left | Key::Right | Key::Up | Key::Down);
                            };
                            tx.focus(tile_key(to), true);
                            if let Some(line) = lines.iter().find(|l| l.has(to)) {
                                tx.scroll_into_view_in("map-overview", line.key());
                            }
                            true
                        })
                });
                row().w_full().h(h + GAP).gap(GAP).items_start().children(tiles)
            }
            None => el(),
        },
    ).virtual_row_heights(move |_: &State, i| heights.get(i).map_or(0.0, Line::height));
    col().key("map-overview").w_full().grow(1.0).shrink().px(PAD).pb(8.0)
        .scroll(ScrollSpec { stick_bottom: false }).child(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::Folder;

    fn map(sizes: &[u32]) -> Map {
        let files = sizes.iter().enumerate().map(|(i, &n)| FileChange {
            patch: i, path: format!("src/f{i}.rs"), status: Status::Modified, additions: n, deletions: 0, card: None, partial: false,
        }).collect();
        Map { files, folders: vec![Folder { dir: "src/".into(), files: 0..sizes.len(), additions: 0, deletions: 0 }], ..Map::default() }
    }

    #[test]
    fn tiles_fill_their_rows_and_one_huge_file_leaves_room_for_the_rest() {
        assert!(tile_size(0)[0] < tile_size(100)[0] && tile_size(100)[0] < tile_size(300)[0]);
        assert_eq!(tile_size(90_000), tile_size(5_000), "a lockfile is only so large");
        let map = map(&[90_000, 200, 40, 9, 3, 1, 0]);
        for room in [TILE_MIN_W, 296.0, 700.0, 1400.0] {
            let rows = lines(&map, room);
            let mut next = 0;
            for (n, line) in rows.iter().enumerate().skip(1) {
                let Line::Tiles { files, stretch, .. } = line else { panic!("one folder") };
                assert_eq!(files.start, next, "every file once, in order");
                next = files.end;
                let w = files.clone().map(|f| wide(&map.files[f], room) * stretch).sum::<f32>() + (files.len() - 1) as f32 * GAP;
                assert!(if n + 1 == rows.len() { w <= room + 0.1 } else { (w - room).abs() < 0.1 }, "{w} in {room}");
            }
            assert_eq!(next, 7);
        }
    }

    #[test]
    fn arrows_reach_the_row_above_and_below_and_stop_at_the_ends() {
        let map = map(&[1; 5]);
        let rows = lines(&map, 296.0); // two a row
        let go = |at, key| neighbour(&map, &rows, 296.0, at, &key);
        assert_eq!((go(1, Key::Down), go(3, Key::Up), go(1, Key::Right), go(2, Key::Left)), (Some(3), Some(1), Some(2), Some(1)));
        assert_eq!((go(0, Key::Up), go(0, Key::Left), go(4, Key::Down), go(4, Key::Right)), (None, None, None, None));
    }
}
