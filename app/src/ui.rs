//! The three panes: sessions, turns + files, and the diff. Layout follows `docs/design-system.md`.

use std::time::{SystemTime, UNIX_EPOCH};

use rune::{Color, Cx, Cycle, El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::diff::{DiffMode, DiffView, FoldRow};
use rune_kit::{Kit, SegmentedControl};

use crate::model::{Change, Status};
use crate::state::{Conn, Source, State};
use crate::theme::{self, Tokens, size};

/// The running-session pulse: the only looping motion in the app (flair ①).
const PULSE: Cycle = Cycle { period: 1.6, phase: 0.0, stops: &[(0.0, 1.0), (0.5, 0.35), (1.0, 1.0)], still: 1.0, fps: Cycle::DISPLAY_RATE };

/// Every key, for the `?` list. The hint bar shows the first five.
const KEYS: &[(&str, &str)] = &[
    ("j k", "Next / previous file"),
    ("n p", "Next / previous hunk"),
    ("v", "Mark viewed, go to next"),
    ("s", "Unified or split"),
    ("↑ ↓", "Newer / older turn"),
    ("⇧ ↑ ↓", "Extend turn range"),
    ("a", "Select all turns"),
    ("u", "Uncommitted changes"),
    ("r", "Reload"),
    ("?", "Show or hide keys"),
];

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let k = theme::kit(dark);
    let t = theme::tokens(dark);
    if s.sessions.is_empty() && !matches!(s.conn, Conn::Live(_) | Conn::Demo) {
        return not_connected(s, &k, &t);
    }
    let panes = row()
        .key("panes")
        .w_full()
        .grow(1.0)
        .shrink()
        .child(sessions_pane(s, &k, &t))
        .child(divider(&t))
        .child(list_pane(s, &k, &t))
        .child(divider(&t))
        .child(diff_pane(s, &k, &t));
    let mut root = col().w_full().h_full().fill(t.diff).child(panes).child(hint_bar(s, &k, &t));
    if s.keys_open {
        root = root.child(keys_panel(&k, &t));
    }
    root
}

// ---------- shared pieces ----------

fn divider(t: &Tokens) -> El {
    el().w(1.0).h_full().fill(t.border)
}

fn label(k: &Kit, t: &Tokens, words: &str) -> El {
    text(words.to_owned()).font(k.ty.small_medium).color(t.text3)
}

fn tabular(el: El) -> El {
    el.font_features([(*b"tnum", 1)])
}

fn spacer() -> El {
    row().grow(1.0)
}

fn counts(k: &Kit, t: &Tokens, additions: u32, deletions: u32) -> El {
    let mut r = row().gap(4.0).items_center();
    if additions > 0 {
        r = r.child(tabular(text(format!("+{additions}")).font(k.ty.mono).color(t.added)));
    }
    if deletions > 0 {
        r = r.child(tabular(text(format!("−{deletions}")).font(k.ty.mono).color(t.deleted)));
    }
    r
}

/// Status as shape plus color, never color alone (design-system §3.2).
fn status_glyph(k: &Kit, t: &Tokens, status: Status) -> El {
    let slot = el().size(12.0, 16.0).center();
    match status {
        Status::Added => slot.child(text("+").font(k.ty.ui_medium).color(t.added)).help("Added"),
        Status::Deleted => slot.child(text("−").font(k.ty.ui_medium).color(t.deleted)).help("Deleted"),
        Status::Modified => slot.child(el().size(6.0, 6.0).radius(3.0).fill(t.modified)).help("Modified"),
    }
}

/// How strongly a row is selected: only the pane with the keys gets the strong style.
#[derive(Clone, Copy, PartialEq)]
enum Sel {
    None,
    Quiet,
    Strong,
}

/// A list row with a 2 px bar on the left. `rail` makes the bar full height so a range joins up.
fn list_row(key: String, t: &Tokens, height: f32, sel: Sel, rail: bool) -> El {
    let (fill, bar) = match sel {
        Sel::None => (Color::TRANSPARENT, Color::TRANSPARENT),
        Sel::Quiet => (t.hover, t.text3),
        Sel::Strong => (t.selected, t.accent),
    };
    let bar = el().w(2.0).fill(bar);
    let bar = if rail { bar.h_full() } else { bar.h(16.0).radius(1.0) };
    row()
        .key(key)
        .w_full()
        .h(height)
        .pr(8.0)
        .gap(8.0)
        .items_center()
        .radius(if rail { 0.0 } else { 4.0 })
        .fill(fill)
        .hover_fill(if sel == Sel::None { t.hover } else { fill })
        .child(bar)
}

fn pane_header(k: &Kit, t: &Tokens, title: &str) -> El {
    row().w_full().h(size::TOOLBAR_H).px(12.0).gap(8.0).items_center().child(label(k, t, title))
}

fn note(k: &Kit, t: &Tokens, words: &str) -> El {
    col().w_full().pt(24.0).px(12.0).items_center().child(text(words.to_owned()).font(k.ty.ui).color(t.text3))
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// `now`, `4m`, `3h`, `2d`, `5w`.
pub fn ago(then_ms: f64, now: f64) -> String {
    let mins = ((now - then_ms) / 60_000.0).max(0.0) as u64;
    match mins {
        0 => "now".to_owned(),
        m if m < 60 => format!("{m}m"),
        m if m < 60 * 24 => format!("{}h", m / 60),
        m if m < 60 * 24 * 14 => format!("{}d", m / (60 * 24)),
        m => format!("{}w", m / (60 * 24 * 7)),
    }
}

/// `("src/net/", "retry.rs")`.
fn split_path(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(i) => (&path[..=i], &path[i + 1..]),
        None => ("", path),
    }
}

fn folder_name(dir: &str) -> &str {
    dir.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or(dir)
}

/// File name first, folder after it, dimmed: `retry.rs  src/net/`.
/// `narrow` lets the folder shrink with a middle ellipsis (the 300 px file list).
fn path_label(k: &Kit, t: &Tokens, path: &str, strong: bool, dim: bool, narrow: bool) -> El {
    let (dir, name) = split_path(path);
    let dir = text(dir.to_owned()).font(k.ty.small).color(t.text3).max_lines(1);
    let dir = if narrow { dir.shrink().elide_middle() } else { dir };
    row()
        .grow(1.0)
        .shrink()
        .gap(8.0)
        .items_center()
        .child(text(name.to_owned()).font(if strong { k.ty.ui_medium } else { k.ty.ui }).color(if dim { t.text3 } else { t.text }).max_lines(1))
        .child(dir)
}

fn button(k: &Kit, t: &Tokens, key: &str, words: &str) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .label(words.to_owned())
        .focusable(true)
        .h(24.0)
        .px(8.0)
        .items_center()
        .radius(6.0)
        .fill(t.raised)
        .hover_fill(t.hover)
        .border(1.0, t.border)
        .child(text(words.to_owned()).font(k.ty.small_medium).color(t.text))
}

fn error_note(k: &Kit, t: &Tokens, words: &str, detail: &str) -> El {
    col()
        .w_full()
        .pt(24.0)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .child(text(words.to_owned()).font(k.ty.ui_medium).color(t.danger))
        .child(text(detail.to_owned()).font(k.ty.mono).color(t.text3).max_lines(2))
        .child(button(k, t, "retry", "Retry").help("Retry  r").on_press(|s: &mut State| s.reload()))
}

// ---------- not connected ----------

fn not_connected(s: &State, k: &Kit, t: &Tokens) -> El {
    let (title, detail) = match &s.conn {
        Conn::Searching => ("Looking for OpenCode", String::new()),
        // The plain "not running" reason would just repeat the title.
        Conn::Down(why) if why == "OpenCode is not running" => ("OpenCode not running", String::new()),
        Conn::Down(why) => ("Can't reach OpenCode", why.clone()),
        Conn::Live(_) | Conn::Demo => ("Loading sessions", String::new()),
    };
    let plug = row()
        .gap(4.0)
        .items_center()
        .child(el().size(20.0, 14.0).radius(3.0).border(1.5, t.text3))
        .child(el().size(12.0, 2.0).radius(1.0).fill(t.text3));
    col()
        .key("not-connected")
        .w_full()
        .h_full()
        .pt(260.0)
        .gap(8.0)
        .items_center()
        .fill(t.diff)
        .child(plug)
        .child(text(title).font(k.ty.ui_medium).color(t.text))
        .child(text("Checking every 2s").font(k.ty.small).color(t.text3))
        .child(text(detail).font(k.ty.mono).color(t.text3))
}

// ---------- sessions ----------

fn sessions_pane(s: &State, k: &Kit, t: &Tokens) -> El {
    let mut header = pane_header(k, t, "Sessions");
    if matches!(s.conn, Conn::Down(_) | Conn::Searching) {
        header = header.child(spacer()).child(text("Offline").font(k.ty.small_medium).color(t.danger).help("Can't reach OpenCode; retrying"));
    }

    let now = now_ms();
    let mut list = col().key("session-list").w_full().grow(1.0).shrink().px(4.0).pb(8.0).scroll(ScrollSpec { stick_bottom: false });
    if let Some(error) = &s.sessions_error {
        list = list.child(error_note(k, t, "Couldn't load sessions", error));
    }
    // Group by folder, most recently active folder first (sessions arrive newest first).
    let mut folders: Vec<&str> = Vec::new();
    for session in &s.sessions {
        if !folders.contains(&session.directory.as_str()) {
            folders.push(&session.directory);
        }
    }
    for folder in folders {
        let in_folder: Vec<_> = s.sessions.iter().filter(|x| x.directory == folder).collect();
        list = list.child(
            row()
                .key(format!("folder-{folder}"))
                .w_full()
                .h(size::GROUP_H)
                .pl(8.0)
                .pr(8.0)
                .pt(8.0)
                .items_center()
                .help(folder.to_owned())
                .child(text(folder_name(folder).to_owned()).font(k.ty.small_medium).color(t.text2).grow(1.0).max_lines(1))
                .child(tabular(text(in_folder.len().to_string()).font(k.ty.small).color(t.text3))),
        );
        for session in in_folder {
            let selected = s.session.as_deref() == Some(session.id.as_str());
            // A running session shows the pulse where its time would be: it's happening now.
            let trailing = if session.busy {
                el().size(6.0, 6.0).radius(3.0).fill(t.accent).cycle(PULSE).help("Agent working")
            } else {
                tabular(text(ago(session.updated, now)).font(k.ty.small).color(t.text3))
            };
            let id = session.id.clone();
            list = list.child(
                list_row(format!("ses-{}", session.id), t, size::ROW_H, if selected { Sel::Quiet } else { Sel::None }, false)
                    .role("button")
                    .label(session.title.clone())
                    .help(session.title.clone())
                    .child(
                        text(session.title.clone())
                            .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                            .color(if selected || session.busy { t.text } else { t.text2 })
                            .grow(1.0)
                            .shrink()
                            .max_lines(1),
                    )
                    .child(trailing)
                    .on_press(move |s: &mut State| s.select_session(id.clone())),
            );
        }
    }
    if s.sessions.is_empty() && s.sessions_error.is_none() && matches!(s.conn, Conn::Live(_)) {
        list = list.child(note(k, t, "No sessions yet"));
    }
    col().key("sessions-pane").w(size::NAV_W).h_full().fill(t.nav).child(header).child(list)
}

// ---------- turns + files ----------

fn list_pane(s: &State, k: &Kit, t: &Tokens) -> El {
    col()
        .key("list-pane")
        .w(size::LIST_W)
        .h_full()
        .fill(t.list)
        .child(turns_section(s, k, t))
        .child(el().w_full().h(1.0).fill(t.border))
        .child(files_section(s, k, t))
}

fn turns_section(s: &State, k: &Kit, t: &Tokens) -> El {
    let mut header = pane_header(k, t, "Turns");
    if s.turns.len() > 1 {
        let all = text("All turns")
            .font(k.ty.small_medium)
            .color(t.text2)
            .key("all-turns")
            .role("button")
            .px(8.0)
            .py(4.0)
            .radius(4.0)
            .hover_fill(t.hover)
            .help("Select all turns  a")
            .on_press(|s: &mut State| s.select_all_turns());
        header = header.child(spacer()).child(all);
    }

    let mut list = col().key("turn-list").w_full().shrink().px(4.0).pb(8.0).scroll(ScrollSpec { stick_bottom: false });
    if s.working_available() || s.session.is_none() {
        let working = s.source == Source::Working;
        list = list.child(
            list_row("source-working".into(), t, size::ROW_H, if working { Sel::Quiet } else { Sel::None }, false)
                .role("button")
                .label("Uncommitted changes")
                .help("Uncommitted Git changes  u")
                .child(el().size(12.0, 16.0).center().child(text("±").font(k.ty.ui_medium).color(t.text2)))
                .child(text("Uncommitted").font(if working { k.ty.ui_medium } else { k.ty.ui }).color(t.text).grow(1.0))
                .on_press(|s: &mut State| s.select_source(Source::Working)),
        );
    }
    if let Some(error) = &s.turns_error {
        list = list.child(error_note(k, t, "Couldn't load turns", error));
    } else if s.session.is_some() && !s.turns_ready() {
        list = list.child(note(k, t, "Loading turns"));
    } else if s.session.is_some() && s.turns.is_empty() {
        list = list.child(note(k, t, "No turns yet"));
    }
    let now = now_ms();
    let range = matches!(s.source, Source::Turns(a, b) if a != b);
    // Newest first: the latest turn is the one you usually review.
    for (i, turn) in s.turns.iter().enumerate().rev() {
        let selected = s.source.contains(i);
        list = list.child(
            list_row(format!("turn-{}", turn.id), t, size::ROW_H, if selected { Sel::Quiet } else { Sel::None }, selected && range)
                .role("button")
                .label(format!("Turn {}: {}", i + 1, turn.prompt))
                .help(turn.prompt.clone())
                .child(tabular(text(format!("#{}", i + 1)).font(k.ty.mono).color(t.text3)).w(28.0))
                .child(
                    text(turn.prompt.clone())
                        .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                        .color(if selected { t.text } else { t.text2 })
                        .grow(1.0)
                        .shrink()
                        .max_lines(1),
                )
                .child(tabular(text(ago(turn.created, now)).font(k.ty.small).color(t.text3)))
                .on_press(move |s: &mut State, tx: &mut Tx| s.click_turn(i, tx.mods().shift)),
        );
    }
    col().key("turns").w_full().shrink().max_h_frac(0.45).child(header).child(list)
}

fn files_section(s: &State, k: &Kit, t: &Tokens) -> El {
    let total = s.changes.len();
    let viewed = s.viewed_count();
    let mut header = pane_header(k, t, "Changes");
    if total > 0 {
        // Files-viewed meter (flair ③), inline before its count.
        let frac = viewed as f32 / total as f32;
        let meter = el()
            .key("viewed-meter")
            .w(32.0)
            .h(2.0)
            .radius(1.0)
            .fill(t.track)
            .child(el().h_full().w_frac(frac).radius(1.0).fill(t.accent).motion(rune::tok::motion::SETTLE));
        header = header
            .child(spacer())
            .child(meter)
            .child(tabular(text(format!("{viewed}/{total}")).font(k.ty.mono).color(if viewed == total { t.accent } else { t.text3 })))
            .help("Files viewed");
    }

    let mut list = col().key("file-list").w_full().grow(1.0).shrink().px(4.0).pb(8.0).scroll(ScrollSpec { stick_bottom: false });
    if let Some(error) = &s.diff_error {
        list = list.child(error_note(k, t, "Couldn't load changes", error));
    } else if total == 0 {
        let words = match (s.diff_loading || (s.session.is_some() && s.changes_for.is_none()), s.source) {
            _ if s.session.is_none() => "Select a session",
            (true, _) => "Loading changes",
            (false, Source::Working) => "No uncommitted changes",
            (false, Source::Turns(a, b)) if a == b => "No file changes in this turn",
            (false, Source::Turns(..)) => "No file changes in these turns",
        };
        list = list.child(note(k, t, words));
    }
    let current = s.diff.visible_file();
    for (i, change) in s.changes.iter().enumerate() {
        list = list.child(file_row(s, k, t, i, change, i == current));
    }
    col().key("files").w_full().grow(1.0).shrink().min_h(120.0).child(header).child(list)
}

fn file_row(s: &State, k: &Kit, t: &Tokens, i: usize, change: &Change, current: bool) -> El {
    let viewed = s.is_viewed(i);
    list_row(format!("file-{}", change.file), t, size::FILE_ROW_H, if current { Sel::Strong } else { Sel::None }, false)
        .role("button")
        .label(change.file.clone())
        .help(change.file.clone())
        .child(status_glyph(k, t, change.status))
        .child(path_label(k, t, &change.file, current, viewed, true))
        .child(counts(k, t, change.additions, change.deletions))
        .child(viewed_box(k, t, &format!("viewed-{i}"), i, viewed))
        .on_press(move |s: &mut State, tx: &mut Tx| s.diff.scroll_to_file(i, tx))
}

/// The viewed checkbox; it pops as it fills (flair ②).
fn viewed_box(k: &Kit, t: &Tokens, key: &str, file: usize, viewed: bool) -> El {
    el()
        .key(key.to_owned())
        .role("checkbox")
        .label("Viewed")
        .checked(viewed)
        .focusable(true)
        .size(14.0, 14.0)
        .center()
        .radius(3.0)
        .fill(if viewed { t.accent_fill } else { Color::TRANSPARENT })
        .border(1.0, if viewed { t.accent_fill } else { t.text3 })
        .motion(rune::tok::motion::POP)
        .help(if viewed { "Mark not viewed  v" } else { "Mark viewed  v" })
        .child(text(if viewed { "✓" } else { "" }).font(k.ty.small_medium).color(t.on_accent))
        .on_press(move |s: &mut State, tx: &mut Tx| s.toggle_viewed(file, tx))
}

// ---------- diff ----------

fn diff_pane(s: &State, k: &Kit, t: &Tokens) -> El {
    let pane = col().key("diff-pane").grow(1.0).shrink().h_full().min_w(480.0).fill(t.diff).child(toolbar(s, k, t));
    if s.changes.is_empty() {
        return pane; // The files list already says why it's empty.
    }
    let header_k = k.clone();
    let header_t = *t;
    let diff = DiffView::new(|s: &State| &s.diff, |s: &mut State| &mut s.diff)
        .look(theme::diff_look(k))
        .fold_row(FoldRow::Summary)
        .header_height(28.0)
        .file_header(move |s: &State, file, collapsed| file_header(s, &header_k, &header_t, file, collapsed))
        .build(s, k);
    pane.child(diff)
}

/// What the diff is showing, e.g. `Turn #3` or `Turns #2–#3`.
fn source_title(s: &State) -> String {
    match s.source {
        Source::Working => "Uncommitted".to_owned(),
        Source::Turns(a, b) if a == b => format!("Turn #{}", a + 1),
        Source::Turns(a, b) => format!("Turns #{}–#{}", a.min(b) + 1, a.max(b) + 1),
    }
}

fn toolbar(s: &State, k: &Kit, t: &Tokens) -> El {
    let mut bar = row().key("toolbar").w_full().h(size::TOOLBAR_H).px(12.0).gap(8.0).items_center().border_sides([0.0, 0.0, 1.0, 0.0], t.border);
    if s.session.is_some() {
        bar = bar.child(text(source_title(s)).font(k.ty.ui_medium).color(t.text));
        let (adds, dels) = s.changes.iter().fold((0, 0), |(a, d), c| (a + c.additions, d + c.deletions));
        bar = bar.child(counts(k, t, adds, dels));
    }
    bar = bar.child(spacer());
    if s.changes.is_empty() {
        return bar;
    }
    let arrow = |key: &str, glyph: &str, tip: &str, forward: bool| {
        el().key(key.to_owned())
            .role("button")
            .label(tip.to_owned())
            .help(tip.to_owned())
            .size(24.0, 24.0)
            .center()
            .radius(4.0)
            .hover_fill(t.hover)
            .child(text(glyph.to_owned()).font(k.ty.ui_medium).color(t.text2))
            .on_press(move |s: &mut State, tx: &mut Tx| _ = s.diff.next_file(forward, tx))
    };
    let position = format!("{}/{}", s.diff.visible_file() + 1, s.changes.len());
    let split = s.diff.mode() == DiffMode::Split;
    let modes = SegmentedControl::new(&["Unified", "Split"], Some(usize::from(split))).width(Some(140.0)).on_pick(|s: &mut State, i, tx: &mut Tx| {
        tx.motion(rune::tok::motion::SNAP);
        s.set_split(i == 1);
    });
    bar.child(arrow("prev-file", "‹", "Previous file  k", false))
        .child(tabular(text(position).font(k.ty.mono).color(t.text3)).help("File on screen"))
        .child(arrow("next-file", "›", "Next file  j", true))
        .child(el().w(8.0))
        .child(modes.build(k))
}

fn file_header(s: &State, k: &Kit, t: &Tokens, file: usize, collapsed: bool) -> El {
    let Some(change) = s.changes.get(file) else { return row() };
    let viewed = s.is_viewed(file);
    let mut header = row()
        .w_full()
        .h_full()
        .px(12.0)
        .gap(8.0)
        .items_center()
        .fill(t.raised)
        .child(text(if collapsed { "▸" } else { "▾" }).font(k.ty.small).color(t.text3).w(8.0))
        .child(status_glyph(k, t, change.status))
        .child(path_label(k, t, &change.file, true, viewed, false))
        .child(counts(k, t, change.additions, change.deletions));
    if change.truncated {
        header = header.child(text("Truncated").font(k.ty.small_medium).color(t.text2).px(4.0).radius(4.0).border(1.0, t.border).help("OpenCode sent part of this file"));
    }
    header.child(viewed_box(k, t, &format!("header-viewed-{file}"), file, viewed))
}

// ---------- keys ----------

fn key_chip(k: &Kit, t: &Tokens, keys: &str) -> El {
    text(keys.to_owned()).font(k.ty.mono).color(t.text2).px(4.0).radius(4.0).border(1.0, t.border)
}

fn hint_bar(s: &State, k: &Kit, t: &Tokens) -> El {
    let hint = |keys: &str, words: &str| row().gap(4.0).items_center().child(key_chip(k, t, keys)).child(text(words.to_owned()).font(k.ty.small).color(t.text3));
    let split_words = if s.diff.mode() == DiffMode::Split { "Unified" } else { "Split" };
    row()
        .key("hints")
        .w_full()
        .h(size::HINTS_H)
        .px(12.0)
        .gap(16.0)
        .items_center()
        .fill(t.nav)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(hint("j k", "File"))
        .child(hint("n p", "Hunk"))
        .child(hint("v", "Mark viewed"))
        .child(hint("s", split_words))
        .child(spacer())
        .child(hint("?", if s.keys_open { "Hide keys" } else { "All keys" }))
}

fn keys_panel(k: &Kit, t: &Tokens) -> El {
    let mut list = col().gap(8.0);
    for (keys, words) in KEYS {
        list = list.child(row().gap(12.0).items_center().child(key_chip(k, t, keys).w(56.0)).child(text(*words).font(k.ty.small).color(t.text2)));
    }
    col()
        .key("keys-panel")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .items_end()
        .justify_end()
        .pr(12.0)
        .pb(size::HINTS_H + 8.0)
        .child(col().padding(12.0).gap(8.0).radius(8.0).fill(t.raised).border(1.0, t.border).child(label(k, t, "Keys")).child(list))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_times() {
        let now = 1_000_000_000.0;
        assert_eq!(ago(now - 10_000.0, now), "now");
        assert_eq!(ago(now - 4.0 * 60_000.0, now), "4m");
        assert_eq!(ago(now - 3.0 * 3_600_000.0, now), "3h");
        assert_eq!(ago(now - 2.0 * 86_400_000.0, now), "2d");
        assert_eq!(ago(now - 35.0 * 86_400_000.0, now), "5w");
        assert_eq!(ago(now + 5_000.0, now), "now", "clock skew reads as now");
    }

    #[test]
    fn paths_split_into_folder_and_name() {
        assert_eq!(split_path("src/net/retry.rs"), ("src/net/", "retry.rs"));
        assert_eq!(split_path("README.md"), ("", "README.md"));
        assert_eq!(folder_name("/Users/me/code/app/"), "app");
    }
}
