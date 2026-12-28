//! Project, session and turn pickers above the Activity and Changes sidebar and the review area.
//! Layout follows `docs/design-system.md`.

use std::collections::HashSet;
use std::rc::Rc;

use rune::{Align, Color, Cursor, Cx, Cycle, El, GrowthSpec, Icon, Key, Orientation, Phase as DragPhase, ScrollSpec, Side, Tx, col, el, icon, row, text};
use rune_kit::diff::{DiffMode, DiffRowKind, DiffRowMeta, DiffView, Expand, FoldRow};
use rune_kit::syntax::{Highlighter, SyntaxTheme};
use rune_kit::{AnsiLog, AnsiPalette, Kit, Markdown, SegmentedControl};
use rune_theme_opencode::icons as ic;

use crate::activity::{self, Activity, Kind, Phase, Step};
use crate::model::{Change, Session, Status};
use crate::state::{ACTIVITY_ROWS, Conn, Context, JUMP_FADE, Jump, Picker, Preview, Source, State, View};
use crate::theme::{self, Tokens, size};
use crate::update::RELEASE_PAGE;

pub mod map;
mod symbols;

/// The running-session pulse: the only looping motion in the app (flair ①).
const PULSE: Cycle = Cycle { period: 1.6, phase: 0.0, stops: &[(0.0, 1.0), (0.5, 0.35), (1.0, 1.0)], still: 1.0, fps: Cycle::DISPLAY_RATE };

/// Every key, for the `?` list.
const KEYS: &[(&str, &str)] = &[
    ("j k", "Next / previous file or result"),
    ("n p", "Next / previous hunk"),
    ("v", "Mark viewed, go to next"),
    ("s", "Inline or side by side"),
    ("m", "Map: what changed and what uses it"),
    ("\\", "Map beside the diff, or on its own"),
    ("⇧ A", "API review: public signatures changed or removed"),
    ("⇧ M", "Changed symbols under each file"),
    ("f", "Show the current file in full, or fold it back"),
    ("b", "Show or hide Activity and Changes"),
    ("− =", "Less / more Activity space"),
    (", .", "Narrower / wider Changes (← / → on divider)"),
    ("↑ ↓", "Newer / older turn"),
    ("⇧ ↑ ↓", "Extend turn range"),
    ("a", "Select all turns"),
    ("t", "Pick a turn"),
    ("o", "Show or hide command output"),
    ("Esc", "Cancel resize, leave a step or return to all changes"),
    ("u", "Uncommitted changes"),
    ("r", "Reload"),
    ("?", "Show or hide keys"),
];

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = theme::kit();
    let t = theme::tokens();
    let mut root = col().w_full().h_full().fill(t.diff);
    if s.sessions.is_empty() && (s.sessions_loading() || !matches!(s.conn, Conn::Live(_) | Conn::Demo)) {
        root = root.child(not_connected(s, &k, &t));
        if let Some(notice) = update_notice(s, &k, &t) {
            root = root.child(notice);
        }
        return root;
    }
    let (width, height) = cx.window_size();
    let inset = cx.titlebar_inset();
    let list_width = s.list_width(width);
    let review_width = if s.sidebar_hidden { width } else { width - list_width - size::HANDLE };
    let mut preview = activity_preview(s, &k, &t);
    let beside = if s.view() == View::Both { preview.take() } else { None };
    // Keep the diff mounted so returning restores the scroll position and folds.
    let mut work = row().key("work").w_full().grow(1.0).shrink()
        .child(list_pane(s, &k, &t, height, list_width).hidden(s.sidebar_hidden))
        .child(changes_resize(&t, width).hidden(s.sidebar_hidden))
        .child(diff_pane(s, cx, &k, &t, review_width, beside).hidden(preview.is_some()));
    if let Some(preview) = preview {
        work = work.child(preview);
    }
    root = root.child(col().key("main").w_full().grow(1.0).shrink().fill(t.diff)
        .child(now_header(s, &k, &t, width, inset)).child(work));
    if let Some(why) = s.down() {
        root = root.child(down_notice(&k, &t, why));
    }
    if let Some(notice) = update_notice(s, &k, &t) {
        root = root.child(notice);
    }
    root = root.child(hint_bar(s, &k, &t));
    if let Some(picker) = s.picker {
        root = root.child(picker_menu(s, &k, &t, picker));
    }
    if s.keys_open {
        root = root.child(keys_panel(&k, &t));
    }
    root
}

// ---------- shared pieces ----------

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

/// What a file's row shows, said after its name: `, Modified, 3 added, 2 removed, API risk`.
fn spoken_facts(status: Status, additions: u32, deletions: u32, risk: bool) -> String {
    let word = match status {
        Status::Added => "Added",
        Status::Deleted => "Deleted",
        Status::Modified => "Modified",
    };
    let risk = if risk { ", API risk" } else { "" };
    format!(", {word}, {additions} added, {deletions} removed{risk}")
}

/// Arrows move among the controls inside the element keyed `scope`, and stop at its ends rather
/// than change turns.
fn arrows_within(el: El, scope: &'static str) -> El {
    el.on_key(move |_: &mut State, ev, tx| {
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.shift {
            return false;
        }
        match ev.key {
            Key::Up | Key::Left => tx.focus_previous_in(scope, true),
            Key::Down | Key::Right => tx.focus_next_in(scope, true),
            _ => return false,
        }
        true
    })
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
        .focus_ring(2.0, -2.0, t.accent)
        .child(bar)
}

fn pane_header(k: &Kit, t: &Tokens, title: &str) -> El {
    row().w_full().h(size::TOOLBAR_H).px(12.0).gap(8.0).items_center().child(label(k, t, title))
}

fn note(k: &Kit, t: &Tokens, words: &str) -> El {
    col().w_full().pt(24.0).px(12.0).items_center().child(text(words.to_owned()).font(k.ty.ui).color(t.text3))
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
    match path.rfind(['/', '\\']) {
        Some(i) => (&path[..=i], &path[i + 1..]),
        None => ("", path),
    }
}

fn folder_name(dir: &str) -> &str {
    dir.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|n| !n.is_empty()).unwrap_or(dir)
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
        .child(text(name.to_owned()).font(if strong { k.ty.ui_medium } else { k.ty.ui }).color(if dim { t.text3 } else { t.text })
            .max_lines(1).shrink())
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

fn update_notice(s: &State, k: &Kit, t: &Tokens) -> Option<El> {
    let update = s.update.as_ref()?;
    Some(row()
        .key("update-notice")
        .w_full()
        .px(12.0)
        .py(6.0)
        .gap(8.0)
        .items_center()
        .fill(t.nav)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .child(text(format!("Open Review {} is available", update.version)).font(k.ty.ui_medium).color(t.text))
        .child(spacer())
        .child(button(k, t, "download-update", "View release").href(RELEASE_PAGE))
        .child(button(k, t, "skip-update", "Skip this version").on_press(|s: &mut State| {
            if let Some(update) = s.update.take() {
                update.skip();
            }
        })))
}

/// A button that stays on (Agent reply): accent outline and words while on.
fn toggle_button(k: &Kit, t: &Tokens, key: &str, words: &str, on: bool) -> El {
    if !on {
        return button(k, t, key, words).checked(false);
    }
    row()
        .key(key.to_owned())
        .role("button")
        .label(words.to_owned())
        .checked(true)
        .focusable(true)
        .h(24.0)
        .px(8.0)
        .items_center()
        .radius(6.0)
        .fill(t.selected)
        .hover_fill(t.hover)
        .border(1.0, t.accent)
        .child(text(words.to_owned()).font(k.ty.small_medium).color(t.accent))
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

/// What to say where something hasn't arrived: nothing is loading while OpenCode is away.
fn loading(s: &State, words: &'static str) -> &'static str {
    if s.down().is_some() { "Waiting for OpenCode" } else { words }
}

fn down_title(why: &str) -> &'static str {
    // The plain "not running" reason would just repeat the title.
    if why == "OpenCode is not running" { "OpenCode not running" } else { "Can't reach OpenCode" }
}

/// Says the connection is gone while the sessions already loaded stay on screen.
fn down_notice(k: &Kit, t: &Tokens, why: &str) -> El {
    row()
        .key("down-notice")
        .w_full()
        .px(12.0)
        .py(6.0)
        .gap(8.0)
        .items_center()
        .fill(t.nav)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border)
        .help(why.to_owned())
        .child(icon(&ic::WARNING, 14.0).color(t.danger))
        .child(text(format!("{}, checking every 2s", down_title(why))).font(k.ty.small_medium).color(t.text2))
}

fn not_connected(s: &State, k: &Kit, t: &Tokens) -> El {
    let (title, detail) = match &s.conn {
        Conn::Searching => ("Looking for OpenCode", String::new()),
        Conn::Down(why) => {
            let title = down_title(why);
            (title, if title == "OpenCode not running" { String::new() } else { why.clone() })
        }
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
        .grow(1.0)
        .shrink()
        .pt(260.0)
        .gap(8.0)
        .items_center()
        .fill(t.diff)
        // There is no toolbar here, so this strip is what moves the window.
        .child(el().key("window-strip").absolute(0.0, 0.0).w_full().h(size::TOOLBAR_H).window_drag())
        .child(plug)
        .child(text(title).font(k.ty.ui_medium).color(t.text))
        .children((!s.sessions_loading()).then(|| text("Checking every 2s").font(k.ty.small).color(t.text3)))
        .child(text(detail).font(k.ty.mono).color(t.text3))
}

// ---------- turns + files ----------

/// A focusable separator to drag: a hairline with a grip, running across when `flat`.
fn separator(t: &Tokens, key: &str, flat: bool, label: &str, help: &str) -> El {
    let rule = el().fill(t.border);
    let grip = el().radius(2.0).fill(t.text3);
    let line = el().key(key.to_owned()).center()
        .role("separator").label(label.to_owned()).help(help.to_owned())
        .hover_fill(t.hover).focusable(true).focus_ring(2.0, -2.0, t.accent);
    if flat {
        line.w_full().h(size::HANDLE).cursor(Cursor::ResizeNs)
            .child(rule.w_full().h(1.0))
            .child(el().absolute(0.0, 5.0).w_full().h(3.0).center().child(grip.size(32.0, 3.0)))
    } else {
        line.w(size::HANDLE).h_full().orientation(Orientation::Vertical).cursor(Cursor::ResizeEw)
            .child(rule.w(1.0).h_full())
            .child(el().absolute(5.0, 0.0).w(3.0).h_full().center().child(grip.size(3.0, 32.0)))
    }
}

fn changes_resize(t: &Tokens, main_width: f32) -> El {
    separator(t, "changes-resize", false, "Resize Changes and diff", "Drag to resize Changes and diff  , .  or ← → when focused")
        .on_key(move |s: &mut State, ev, tx| {
            if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || !matches!(&ev.key, Key::Left | Key::Right) {
                return false;
            }
            s.step_list_width(ev.key == Key::Right, main_width, tx);
            true
        })
        .on_drag(move |s: &mut State, drag, tx| {
            match drag.phase {
                DragPhase::Down => drag.data = s.list_width(main_width),
                DragPhase::Move => s.preview_list_width(drag.data + drag.dx),
                DragPhase::Up => {
                    let width = (!drag.cancelled() && drag.dx != 0.0).then_some(drag.data + drag.dx);
                    s.finish_list_drag(width, main_width);
                    s.resized(tx);
                }
            }
            tx.instant();
        })
}

fn list_pane(s: &State, k: &Kit, t: &Tokens, height: f32, width: f32) -> El {
    // Reserve each pane's header and a few rows even at the smallest window size.
    let travel = (height - size::HEADER_H - size::HINTS_H - size::HANDLE - 160.0 - 120.0).max(1.0);
    let handle = el().key("activity-resize").w_full().h(size::HANDLE).center()
        .role("separator").label("Resize Activity and Changes").help("Drag to resize Activity and Changes  − =")
        .cursor(Cursor::ResizeNs).hover_fill(t.hover)
        .child(el().w_full().h(1.0).fill(t.border))
        .child(el().absolute((width - 32.0) / 2.0, 5.0).size(32.0, 3.0).radius(2.0).fill(t.text3))
        .on_drag(move |s: &mut State, drag, _| {
            if drag.phase == rune::Phase::Down {
                drag.data = s.activity_share;
            }
            s.activity_share = if drag.cancelled() { drag.data } else { (drag.data + drag.dy / travel).clamp(0.0, 1.0) };
        });
    col()
        .key("list-pane")
        .w(width)
        .h_full()
        .fill(t.list)
        .child(activity_section(s, k, t).h(160.0 + (travel * s.activity_share).round()))
        .child(handle)
        .child(files_section(s, k, t))
}

/// The turn list, opened from the breadcrumb (`t`): uncommitted changes, all turns, each turn.
fn turn_list(s: &State, k: &Kit, t: &Tokens) -> El {
    let close = |s: &mut State| s.picker = None;
    let mut list = col().key("turn-list").w_full().shrink().padding(4.0).scroll(ScrollSpec { stick_bottom: false });
    if s.working_available() {
        let working = s.source == Source::Working;
        list = list.child(
            list_row("source-working".into(), t, size::ROW_H, if working { Sel::Quiet } else { Sel::None }, false)
                .role("button")
                .focusable(true)
                .press_on_return()
                .checked(working)
                .label("Uncommitted changes")
                .help("Uncommitted Git changes  u")
                .child(el().size(16.0, 16.0).center().child(icon(&ic::BRANCH, 14.0).color(t.text2)))
                .child(text("Uncommitted").font(if working { k.ty.ui_medium } else { k.ty.ui }).color(t.text).grow(1.0))
                .on_press(move |s: &mut State| {
                    s.select_source(Source::Working);
                    close(s);
                }),
        );
    }
    if s.turns.len() > 1 {
        let all = matches!(s.source, Source::Turns(a, b) if a.min(b) == 0 && a.max(b) + 1 == s.turns.len());
        list = list.child(
            list_row("source-all".into(), t, size::ROW_H, if all { Sel::Quiet } else { Sel::None }, false)
                .role("button")
                .focusable(true)
                .press_on_return()
                .checked(all)
                .label("All turns")
                .help("Select all turns  a")
                .child(el().size(16.0, 16.0).center().child(icon(&ic::BULLET_LIST, 14.0).color(t.text2)))
                .child(text("All turns").font(if all { k.ty.ui_medium } else { k.ty.ui }).color(t.text).grow(1.0))
                .on_press(move |s: &mut State| {
                    s.select_all_turns();
                    close(s);
                }),
        );
    }
    if let Some(error) = &s.turns_error {
        list = list.child(error_note(k, t, "Couldn't load turns", error));
    } else if s.session.is_some() && !s.turns_ready() {
        list = list.child(note(k, t, loading(s, "Loading turns")));
    } else if s.session.is_some() && s.turns.is_empty() {
        list = list.child(note(k, t, "No turns yet"));
    }
    let now = s.now_ms;
    let range = matches!(s.source, Source::Turns(a, b) if a != b);
    // Newest first: the latest turn is the one you usually review.
    for (i, turn) in s.turns.iter().enumerate().rev() {
        let selected = s.source.contains(i);
        list = list.child(
            list_row(format!("turn-{}", turn.id), t, size::ROW_H, if selected { Sel::Quiet } else { Sel::None }, selected && range)
                .role("button")
                .focusable(true)
                .press_on_return()
                .checked(selected)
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
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    let extend = tx.mods().shift;
                    s.click_turn(i, extend);
                    // Shift keeps the list open to extend the range further.
                    s.picker = extend.then_some(Picker::Turn);
                }),
        );
    }
    list
}

impl Picker {
    fn key(self) -> &'static str {
        match self {
            Self::Project => "project-picker-button",
            Self::Session => "session-picker-button",
            Self::Turn => "turn-picker-button",
        }
    }
}

fn picker_menu(s: &State, k: &Kit, t: &Tokens, picker: Picker) -> El {
    let mut list = col().key("picker-list").w_full().shrink().padding(4.0).scroll(ScrollSpec { stick_bottom: false });
    if picker == Picker::Turn {
        list = turn_list(s, k, t);
    } else if let Some(selected) = s.selected() {
        if let Some(error) = &s.sessions_error {
            list = list.child(error_note(k, t, "Couldn't load sessions", error));
        }
        let project = picker == Picker::Project;
        // Keep OpenCode's order, using the first session to represent each other project.
        let mut folders = HashSet::new();
        // The current project is represented by the chat on screen.
        let current = s.sessions.iter().position(|item| item.id == selected.id);
        let shown: Rc<[usize]> = s.sessions.iter().enumerate()
            .filter(|(_, item)| if project { folders.insert(item.root.as_str()) } else { item.root == selected.root })
            .map(|(i, item)| current.filter(|_| project && item.root == selected.root).unwrap_or(i))
            .collect();
        let keys = shown.clone();
        let (row_k, row_t) = (k.clone(), *t);
        // Projects can hold thousands of chats, so only the rows near the view are built.
        list = list.child(col().key("picker-rows").w_full().growth(GrowthSpec::default()).virtual_rows(
            shown.len(),
            size::ROW_H,
            move |s: &State, i| keys.get(i).and_then(|&i| s.sessions.get(i))
                .map_or_else(|| format!("pick-gone-{i}"), |item| format!("pick-{}", item.id)).into(),
            move |s: &State, i| shown.get(i).and_then(|&i| s.sessions.get(i))
                .map_or_else(el, |item| picker_row(s, &row_k, &row_t, item, project)),
        ));
    }
    let backdrop = el().key("picker-backdrop").pin(Some(0.0), Some(size::TOOLBAR_H), Some(0.0), Some(0.0)).fill(Color::TRANSPARENT)
        .on_press(|s: &mut State| s.picker = None);
    let card = col()
        .key("picker-menu")
        .anchored_fit(picker.key(), Side::Bottom, Align::Start, 4.0)
        .w(if picker == Picker::Turn { 460.0 } else { 320.0 })
        .max_h(480.0)
        .radius(8.0)
        .fill(t.raised)
        .border(1.0, t.border)
        .child(list);
    // Keep focus in the menu, or Tab reaches the review's controls behind it. The Turn menu is
    // left open to the keys.
    let card = if picker == Picker::Turn { card } else { card.modal(true, |s: &mut State| s.picker = None) };
    col().key("picker-layer").absolute(0.0, 0.0).w_full().h_full().child(backdrop).child(card)
}

fn picker_row(s: &State, k: &Kit, t: &Tokens, item: &Session, project: bool) -> El {
    let id = item.id.clone();
    let name = if project { folder_name(&item.root) } else { &item.title };
    // A chat in a worktree (or a subfolder) says which one.
    let place = (!project && item.directory != item.root).then(|| folder_name(&item.directory));
    let detail = if project { item.root.clone() } else if place.is_some() { format!("{}\n{}", item.title, item.directory) } else { item.title.clone() };
    let current = s.session.as_ref() == Some(&id);
    list_row(format!("pick-{id}"), t, size::ROW_H, if current { Sel::Quiet } else { Sel::None }, false)
        .role("button").focusable(true).press_on_return().label(name.to_owned()).help(detail)
        .child(text(name.to_owned()).font(k.ty.ui).color(t.text).grow(1.0).shrink().max_lines(1))
        .children(place.map(|place| text(place.to_owned()).font(k.ty.small).color(t.text3).max_lines(1).max_w(110.0)))
        .child(text(if current { "✓" } else { "" }).font(k.ty.ui_medium).color(t.accent))
        .on_press(move |s: &mut State| s.select_session(id.clone()))
}

// ---------- now: what the agent is doing ----------

/// What a step is doing, said while it runs: `Running cargo test`, `Editing retry.rs`.
fn doing(step: &Step) -> String {
    match step.kind {
        Kind::Run => format!("Running {}", step.title),
        Kind::Read => step.title.replacen("Read", "Reading", 1),
        Kind::Search => step.title.replacen("Searched", "Searching", 1),
        Kind::Edit => step.title.replacen("Edited", "Editing", 1),
        Kind::Agent => format!("Delegating: {}", step.title),
        Kind::Web => format!("Browsing: {}", step.title),
        Kind::Prompt => "Starting".to_owned(),
        Kind::Other => step.title.clone(),
    }
}

/// The current action or result.
fn headline(a: &Activity, phase: Phase) -> String {
    match phase {
        Phase::Running => match (a.between, a.current()) {
            (Some(what), _) => what.to_owned(),
            (None, Some(step)) => doing(step),
            (None, None) => "Starting".to_owned(),
        },
        Phase::Failed if a.error.is_some() => "Agent stopped".to_owned(),
        Phase::Failed => match a.steps.iter().rev().find(|x| x.kind == Kind::Run) {
            Some(run) => format!("{} failed", run.title),
            None => "Failed".to_owned(),
        },
        Phase::Done => "Done".to_owned(),
        Phase::Unknown => "Last seen running".to_owned(),
    }
}

/// The phase to show: a turn that was running when OpenCode went away is neither live nor done.
fn phase_of(s: &State, a: &Activity) -> Phase {
    if s.down().is_some() && s.busy_on_latest() && a.end.is_none() { Phase::Unknown } else { a.phase(s.live_now()) }
}

/// When the timeline last moved, for a turn that stopped without an idle marker.
fn last_seen(a: &Activity) -> f64 {
    a.steps.iter().map(|x| x.end.unwrap_or(x.start)).fold(a.start, f64::max)
}

fn elapsed(a: &Activity, live: bool, now: f64) -> f64 {
    a.end.unwrap_or(if live { now } else { last_seen(a) }) - a.start
}

/// `12s`, `4m 12s`, `1h 4m`.
fn span(ms: f64) -> String {
    let secs = (ms / 1000.0).max(0.0).round() as u64;
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m {}s", s / 60, s % 60),
        s => format!("{}h {}m", s / 3600, s / 60 % 60),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Quiet,
    Soft,
    Live,
    Good,
    Bad,
}

/// The stage bar: where the time went, in phases (think, explore, edit, run…). Time between tool
/// calls is the model thinking or writing, so it counts as `Think`, not as the next tool.
fn stages(a: &Activity, live: bool, now: f64) -> Vec<(&'static str, f64, Tone)> {
    let end = a.end.unwrap_or(if live { now } else { last_seen(a) });
    let mut groups: Vec<(&'static str, f64, Tone)> = Vec::new();
    let mut add = |name: &'static str, ms: f64, tone: Tone| {
        if ms <= 0.0 {
            return;
        }
        let total = groups.iter().position(|g| g.0 == name).map(|i| groups.remove(i).1).unwrap_or_default();
        groups.push((name, total + ms, tone));
    };
    let mut free = a.start;
    for step in a.steps.iter().filter(|x| x.kind != Kind::Prompt) {
        add("Think", step.start - free, Tone::Quiet);
        let name = match step.kind {
            Kind::Read | Kind::Search | Kind::Web => "Explore",
            Kind::Edit => "Edit",
            Kind::Run => "Run",
            Kind::Agent => "Delegate",
            Kind::Prompt | Kind::Other => "Other",
        };
        let tone = match (step.kind, step.status) {
            (_, activity::Status::Failed) => Tone::Bad,
            (_, activity::Status::Running) if live => Tone::Live,
            (Kind::Run, _) => Tone::Good,
            (Kind::Edit, _) => Tone::Soft,
            _ => Tone::Quiet,
        };
        let stop = step.end.unwrap_or(end).max(step.start);
        add(name, stop - free.max(step.start), tone);
        free = free.max(stop);
    }
    add("Think", end - free, Tone::Quiet);
    if live && let Some(last) = groups.last_mut().filter(|g| g.2 != Tone::Bad) {
        last.2 = Tone::Live;
    }
    groups
}

fn stage_bar(k: &Kit, t: &Tokens, a: &Activity, live: bool, now: f64, width: f32) -> El {
    let mut bar = row().key("stages").w(width).gap(8.0).items_center();
    let groups = stages(a, live, now);
    let total: f64 = groups.iter().map(|g| g.1).sum();
    let show_times = width >= groups.len() as f32 * 80.0;
    for (i, (name, ms, tone)) in groups.into_iter().enumerate() {
        let color = match tone {
            Tone::Quiet => t.text3,
            Tone::Soft => t.text2,
            Tone::Live => t.accent,
            Tone::Good => t.added,
            Tone::Bad => t.deleted,
        };
        let mut segment = el().w_frac((ms / total) as f32).min_w(2.0).h_full().radius(2.0).fill(color);
        if tone == Tone::Live {
            segment = segment.cycle(PULSE);
        }
        let words = format!("{name}  {}", span(ms));
        let label = if show_times { words.clone() } else { name.to_owned() };
        let stage = col().key(format!("stage-{i}")).grow(1.0).gap(2.0).help(words)
            .child(tabular(text(label).font(k.ty.small_medium)
                .color(if tone == Tone::Quiet { t.text2 } else { color }).max_lines(1)));
        bar = bar.child(stage.child(el().w_full().h(4.0).radius(2.0).fill(t.track).child(segment)));
    }
    bar
}

fn status_glyph_for(t: &Tokens, phase: Phase, size: f32) -> El {
    let slot = el().size(size, size).center();
    match phase {
        Phase::Running => slot
            .child(el().size(size * 0.55, size * 0.55).radius(size).fill(t.accent).cycle(PULSE))
            .radius(size)
            .fill(t.selected)
            .help("Agent working"),
        Phase::Failed => slot.child(icon(&ic::CIRCLE_X, size).color(t.deleted)).help("Failed"),
        Phase::Done => slot.child(icon(&ic::CIRCLE_CHECK, size).color(t.added)).help("Done"),
        Phase::Unknown => slot.child(icon(&ic::WARNING, size).color(t.text3)).help("Status unknown"),
    }
}

fn crumb_button(t: &Tokens, key: &str, glyph: &'static Icon, tip: &str) -> El {
    el().key(key.to_owned())
        .role("button")
        .focusable(true)
        .label(tip.to_owned())
        .help(tip.to_owned())
        .size(24.0, 24.0)
        .center()
        .radius(4.0)
        .hover_fill(t.hover)
        .no_window_drag()
        .child(icon(glyph, 14.0).color(t.text2))
}

fn breadcrumb(s: &State, k: &Kit, t: &Tokens, inset: f32) -> El {
    let tip = if s.sidebar_hidden { "Show Activity and Changes  b" } else { "Hide Activity and Changes  b" };
    let mut crumb = row().key("breadcrumb").window_drag().w_full().h(size::TOOLBAR_H).gap(4.0).items_center().pl(inset)
        .child(crumb_button(t, "sidebar-toggle", &ic::SIDEBAR, tip).press_on_return()
            .on_press(|s: &mut State, tx: &mut Tx| s.toggle_sidebar(tx)));
    let Some(session) = s.selected() else { return crumb };
    let menu = |kind: Picker, name: &str, tip: &str| {
        let mut item = row().key(kind.key()).role("button").focusable(true).no_window_drag()
            .label(format!("{tip}: {name}")).help(format!("{tip}\n{name}"))
            .h(28.0).px(6.0).gap(4.0).items_center().radius(4.0)
            .fill(if s.picker == Some(kind) || kind == Picker::Turn { t.raised } else { Color::TRANSPARENT })
            .hover_fill(t.hover).on_press(move |s: &mut State| s.picker = (s.picker != Some(kind)).then_some(kind));
        if kind == Picker::Project {
            item = item.child(icon(&ic::FOLDER, 14.0).color(t.text3)).max_w(168.0);
        }
        if kind != Picker::Turn {
            item = item.shrink().min_w(82.0);
        }
        item.child(text(name.to_owned()).font(k.ty.ui_medium).color(if kind == Picker::Project { t.text2 } else { t.text }).max_lines(1).shrink())
            .child(icon(&ic::CHEVRON_DOWN, 14.0).color(t.text2))
    };
    crumb = crumb
        .child(menu(Picker::Project, folder_name(&session.root), "Switch project"))
        .child(menu(Picker::Session, &session.title, "Switch session"))
        .child(menu(Picker::Turn, &source_title(s), "Choose turn  t"));
    if s.turn_pinned || matches!(s.source, Source::Turns(a, b) if a == b && b + 1 == s.turns.len()) {
        let (title, help) = if s.turn_pinned {
            ("Follow latest", "Turn pinned. Jump to the newest turn and follow new turns")
        } else {
            ("Pin turn", "Stay on this turn when a new one starts")
        };
        crumb = crumb.child(button(k, t, "pin-turn", title).no_window_drag().help(help)
            .fill(if s.turn_pinned { t.selected } else { t.raised })
            .on_press(State::toggle_pin));
    }
    crumb = crumb.child(spacer());
    if let Source::Turns(_, cursor) = s.source && s.turns.len() > 1 {
        let nav = |key: &str, title: &str, tip: &str, newer: bool, disabled: bool| {
            let mut control = row().key(key.to_owned()).role("button").focusable(true).no_window_drag()
                .label(title.to_owned()).help(tip.to_owned()).disabled(disabled)
                .h(28.0).px(8.0).gap(4.0).items_center().radius(4.0).hover_fill(t.hover)
                .on_press(move |s: &mut State| {
                    s.picker = None;
                    s.step_turn(newer, false);
                });
            let color = if disabled { t.text3 } else { t.text };
            if !newer {
                control = control.child(icon(&ic::CHEVRON_LEFT, 14.0).color(color));
            }
            control = control.child(text(title.to_owned()).font(k.ty.small_medium).color(color));
            if newer {
                control = control.child(icon(&ic::CHEVRON_RIGHT, 14.0).color(color));
            }
            control
        };
        crumb = crumb.child(row().radius(6.0).fill(t.raised).items_center()
            .child(nav("older-turn", "Older turn", "Older turn  ↓", false, cursor == 0))
            .child(el().size(1.0, 14.0).fill(t.border))
            .child(nav("newer-turn", "Newer turn", "Newer turn  ↑", true, cursor + 1 == s.turns.len())));
    }
    crumb
}

/// The top of the work area: where you are, what the agent is doing, and how the time went.
fn now_header(s: &State, k: &Kit, t: &Tokens, width: f32, inset: f32) -> El {
    let header = col().key("now").w_full().h(size::HEADER_H).px(12.0).fill(t.list)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border).child(breadcrumb(s, k, t, inset));
    if s.session.is_none() { return header; }
    let Some(a) = s.shown_activity() else {
        if let Some(error) = s.turns_failed() {
            return header.child(row().w_full().h(30.0).gap(8.0).items_center()
                .child(text("Couldn't load turns").font(k.ty.small_medium).color(t.danger).help(error.to_owned()))
                .child(button(k, t, "header-retry", "Retry").help("Retry  r").on_press(|s: &mut State| s.reload())));
        }
        let words = if s.activity_error.is_some() { "Couldn't load activity" }
            else if s.turns_ready() && s.turns.is_empty() { "No turns yet" }
            else { loading(s, "Loading activity") };
        return header.child(label(k, t, words));
    };
    let live = s.live_now();
    let phase = phase_of(s, a);
    let facts = [a.agent.as_str(), a.model.as_str()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("  ·  ");
    let mut title = k.ty.ui_medium;
    title.size = 15.0;
    title.weight = 600.0;
    let action = headline(a, phase);
    let mut status = row().w_full().h(30.0).pl(4.0).gap(10.0).items_center()
        .child(status_glyph_for(t, phase, 16.0))
        .child(text(action.clone()).font(title).color(t.text).max_lines(1).shrink().help(a.error.clone().unwrap_or(action)))
        .child(text(activity::clock(elapsed(a, live, s.now_ms))).font(k.ty.mono).color(t.text2).help(match phase { Phase::Running => "Elapsed", Phase::Unknown => "Time at the last update", _ => "Total time" }))
        .child(text(facts.clone()).font(k.ty.small).color(t.text3).max_lines(1).shrink().help(facts));
    if a.worktree_history_limited && matches!(s.source, Source::Turns(..)) {
        status = status.child(text("Worktree history incomplete").key("worktree-history-limited").font(k.ty.small_medium).color(t.text2)
            .help("Some worktree changes exceeded the history limit. A smaller turn range may show more."));
    }
    header.child(status.child(spacer())
        .children(s.refresh_error().map(|error| text("Out of date").font(k.ty.small_medium).color(t.danger)
            .key("out-of-date").help(format!("Refresh failed, r retries\n{error}"))))
        .child(stage_bar(k, t, a, live, s.now_ms, (width * 0.4).min(480.0))))
}

// ---------- activity ----------

fn step_icon(step: &Step) -> &'static Icon {
    if step.status == activity::Status::Failed {
        return &ic::CIRCLE_X;
    }
    match step.kind {
        Kind::Prompt => &ic::SPEECH_BUBBLE,
        Kind::Read => &ic::GLASSES,
        Kind::Search => &ic::MAGNIFYING_GLASS,
        Kind::Edit => &ic::PENCIL_LINE,
        Kind::Run => &ic::CONSOLE,
        Kind::Agent => &ic::TASK,
        Kind::Web => &ic::GLOBE,
        Kind::Other => &ic::CUBE,
    }
}

/// The step the timeline emphasizes: the running one, the failed check, or the final passing one.
fn focus_step(a: &Activity, phase: Phase) -> Option<usize> {
    match phase {
        Phase::Running => a.steps.iter().rposition(|x| x.status == activity::Status::Running),
        Phase::Failed => a.steps.iter().rposition(|x| x.kind == Kind::Run && x.status == activity::Status::Failed),
        Phase::Done => a.last_run().filter(|&i| a.steps[i + 1..].iter().all(|x| x.kind != Kind::Edit)),
        Phase::Unknown => None,
    }
}

/// The changed file a step touched, to jump to in the diff.
fn change_for(changes: &[Change], step: &Step) -> Option<usize> {
    step.files.iter().find_map(|f| changes.iter().position(|c| c.file == *f))
}

/// A timeline row, and one with a second line of detail.
const STEP_H: f32 = 36.0;
const STEP2_H: f32 = 48.0;

fn step_height(step: &Step) -> f32 {
    if step.detail.is_empty() { STEP_H } else { STEP2_H }
}

#[allow(clippy::too_many_arguments)]
fn step_row(s: &State, k: &Kit, t: &Tokens, a: &Activity, i: usize, step: &Step, focus: bool, phase: Phase, last: bool) -> El {
    let picked = match s.preview {
        Some(Preview::Reply) => false,
        Some(Preview::Step(row, _)) => row == i,
        None => s.edit_pick == Some(i),
    };
    let focus = focus && s.preview.is_none() && s.edit_pick.is_none();
    let failed = step.status == activity::Status::Failed;
    let (fill, ink) = match (focus, step.status) {
        _ if picked => (Some(t.selected), t.accent),
        (true, activity::Status::Running) => (Some(t.selected), t.accent),
        (true, activity::Status::Failed) => (Some(t.deleted_bg), t.deleted),
        (true, _) if phase == Phase::Done => (Some(t.added_bg), t.added),
        _ if failed => (None, t.deleted),
        _ => (None, t.text),
    };
    let tint = if failed { t.deleted } else if focus || picked { ink } else if step.kind == Kind::Prompt { t.text2 } else { t.text3 };
    let glyph = if focus && phase == Phase::Done && step.kind == Kind::Run { &ic::CIRCLE_CHECK } else { step_icon(step) };
    let mut glyph = icon(glyph, 14.0).color(tint);
    if step.status == activity::Status::Running && s.down().is_none() {
        glyph = glyph.cycle(PULSE);
    }
    let rail = col()
        .w(16.0)
        .h_full()
        .pt(3.0)
        .gap(5.0)
        .items_center()
        .child(glyph)
        .child(if last { el() } else { el().w(1.0).grow(1.0).fill(t.text3).opacity(0.4) });
    let title = if step.kind == Kind::Run {
        code(k, &step.title, "bash", ink)
    } else {
        text(step.title.clone()).font(k.ty.ui_medium).color(ink)
    };
    let mut words = col().grow(1.0).shrink().child(title.max_lines(1));
    if !step.detail.is_empty() {
        words = words.child(text(step.detail.clone()).font(k.ty.small).color(if failed { t.deleted } else { t.text3 }).max_lines(1));
    }
    let when = tabular(text(activity::clock(step.start - a.start)).font(k.ty.mono).color(if focus { ink } else { t.text3 }));
    let help = match step.kind {
        Kind::Prompt | Kind::Run | Kind::Web => step.title.clone(),
        _ if step.files.is_empty() => step.title.clone(),
        _ => step.files.iter().take(12).cloned().collect::<Vec<_>>().join("\n"),
    };
    let row_el = row()
        .key(format!("step-{i}"))
        .w_full()
        .h(step_height(step))
        .px(8.0)
        .pt(7.0)
        .gap(10.0)
        .items_start()
        .radius(6.0)
        .fill(fill.unwrap_or(Color::TRANSPARENT))
        .hover_fill(if picked { t.selected } else { t.hover })
        .child(rail)
        .child(words)
        .child(when);
    if s.activity_is_stale() {
        return row_el; // A held timeline, about to be replaced: nothing to pick.
    }
    let row_el = if picked { row_el } else { row_el.help(help) };
    let row_el = row_el.role("button").focusable(true).press_on_return().cursor(Cursor::Pointer);
    match step.kind {
        // A command shows its output; what it changed is under Changes.
        _ if !step.patches.is_empty() && step.kind != Kind::Run => row_el
            .label(format!("Show saved edits: {}", step.title))
            .on_press(move |s: &mut State| s.pick_edit(Some(i))),
        Kind::Edit if step.files.len() == 1 && step.status == activity::Status::Done
            && let Some(file) = change_for(&s.changes, step) =>
            row_el.label(format!("Show {} in the diff", step.title))
                .on_press(move |s: &mut State, tx: &mut Tx| s.go_to_file(file, tx)),
        _ => row_el.label(format!("Inspect {}", step.title)).on_press(move |s: &mut State| s.inspect(i)),
    }
}

/// A last row that isn't a tool call: what the agent does between calls, or why it stopped.
fn trailing_row(k: &Kit, key: &str, glyph: &'static Icon, words: &str, color: Color, fill: Color, pulse: bool) -> El {
    let mut glyph = icon(glyph, 14.0).color(color);
    if pulse {
        glyph = glyph.cycle(PULSE);
    }
    row()
        .key(key.to_owned())
        .w_full()
        .h(STEP_H)
        .px(8.0)
        .pt(7.0)
        .gap(10.0)
        .items_start()
        .radius(6.0)
        .fill(fill)
        .help(words.to_owned())
        .child(col().w(16.0).pt(3.0).items_center().child(glyph))
        .child(text(words.to_owned()).font(k.ty.ui_medium).color(color).max_lines(1).grow(1.0).shrink())
}

fn activity_section(s: &State, k: &Kit, t: &Tokens) -> El {
    let a = s.shown_activity();
    let mut header = pane_header(k, t, "Activity");
    if let Some(a) = a {
        let n = a.steps.iter().filter(|x| x.kind != Kind::Prompt).count();
        header = header.child(tabular(text(format!("{n} steps")).font(k.ty.small).color(t.text3)));
        if !a.said.is_empty() {
            let open = s.preview == Some(Preview::Reply);
            header = header.child(spacer()).child(toggle_button(k, t, "agent-reply", "Agent reply", open)
                .disabled(s.activity_is_stale()).press_on_return()
                .on_press(|s: &mut State| s.preview = (s.preview != Some(Preview::Reply)).then_some(Preview::Reply)));
        }
    }
    // Sticks to the bottom so a live timeline follows the newest step.
    let mut list = col().key("activity-list").w_full().grow(1.0).shrink().px(4.0).pb(8.0).scroll(ScrollSpec { stick_bottom: true });
    match (a, &s.activity_error) {
        (None, _) if s.turns_failed().is_some() => {
            let note = error_note(k, t, "Couldn't load turns", s.turns_failed().unwrap_or_default());
            list = list.child(col().key("activity-turns-error").w_full().child(note));
        }
        (None, Some(error)) => list = list.child(error_note(k, t, "Couldn't load activity", error)),
        (None, None) if s.act_key().is_some() => list = list.child(note(k, t, loading(s, "Loading activity"))),
        (None, None) if s.session.is_some() && s.turns_ready() => list = list.child(note(k, t, "No turns yet")),
        (None, None) => {}
        (Some(a), _) => {
            let live = s.live_now();
            let phase = phase_of(s, a);
            let focus = focus_step(a, phase);
            let between = a.between.filter(|_| live);
            let stopped = a.error.as_deref().filter(|_| !live);
            let n = a.steps.len();
            let total = n + usize::from(between.is_some()) + usize::from(stopped.is_some());
            let (row_k, row_t) = (k.clone(), *t);
            // A growth stack: steps that arrive live grow in at the bottom (`State::apply_activity`
            // asks for it) and the pinned bottom glides with them instead of jumping.
            list = list.child(col().key(ACTIVITY_ROWS).w_full().growth(GrowthSpec::default())
                .virtual_rows(
                    total,
                    STEP_H,
                    move |_: &State, i| if i < n { format!("step-{i}").into() } else if i == n && between.is_some() { "between".into() } else { "stopped".into() },
                    move |s: &State, i| {
                        let Some(a) = s.shown_activity() else { return el() };
                        if let Some(step) = a.steps.get(i) {
                            return step_row(s, &row_k, &row_t, a, i, step, focus == Some(i), phase, i + 1 == total);
                        }
                        match (between, &a.error) {
                            (Some(what), _) if i == n => trailing_row(&row_k, "between", &ic::BRAIN, what, row_t.accent, row_t.selected, true),
                            (_, Some(why)) => trailing_row(&row_k, "stopped", &ic::WARNING, why, row_t.deleted, row_t.deleted_bg, false),
                            _ => el(),
                        }
                    },
                )
                .virtual_row_heights(|s: &State, i| s.shown_activity().and_then(|a| a.steps.get(i)).map_or(STEP_H, step_height)));
        }
    }
    // A new turn's timeline can't arrive while OpenCode is away: say whose this still is.
    let held = (s.down().is_some() && s.activity_is_stale()).then(|| row().key("activity-held").w_full().px(12.0).pb(4.0)
        .child(text("Earlier timeline, waiting for OpenCode").font(k.ty.small).color(t.text3).max_lines(1).shrink()));
    let stale = s.refresh_error().map(|error| row().key("activity-stale").w_full().px(12.0).pb(4.0).gap(8.0).items_center()
        .child(text("Refresh failed, may be out of date").font(k.ty.small).color(t.danger).help(error.to_owned()).max_lines(1).grow(1.0).shrink())
        .child(button(k, t, "activity-retry", "Retry").help("Retry  r").on_press(|s: &mut State| s.reload())));
    col().key("activity").w_full().child(header).children(held).children(stale).child(list)
}

fn files_section(s: &State, k: &Kit, t: &Tokens) -> El {
    let total = s.changes.len();
    let mut header = if s.edit_pick.is_some() {
        row().w_full().h(size::TOOLBAR_H).px(8.0).gap(8.0).items_center()
            .child(button(k, t, "all-changes", "All changes").help("Return to all changes  Esc").on_press(|s: &mut State| s.pick_edit(None)))
    } else if s.using_history() {
        pane_header(k, t, "Saved edits").help("Recorded patches in edit order. Shell changes can be missing.")
    } else {
        pane_header(k, t, "Changes")
    };
    if total > 0 {
        let (adds, dels) = s.changes.iter().fold((0u32, 0u32), |(a, d), c| (a.saturating_add(c.additions), d.saturating_add(c.deletions)));
        // One edit's patches are few, and the toolbar counts them.
        if s.edit_pick.is_none() {
            let mut words = match (s.using_history(), total - s.extra) {
                (true, n) => n.to_string(), // "Saved edits 53"
                (false, 1) => "1 file".to_owned(),
                (false, n) => format!("{n} files"),
            };
            if s.extra > 0 {
                words.push_str(&format!(" + {} saved", s.extra));
            }
            header = header.child(tabular(text(words).font(k.ty.small).color(t.text3).max_lines(1)).key("file-count")
                .help(match s.extra {
                    0 => format!("{} of {total} viewed", s.viewed_count()),
                    _ => format!("{} of {total} viewed\nSaved: edits outside this turn's snapshot, such as in a worktree or by a subagent that kept working", s.viewed_count()),
                }));
        }
        header = header
            .child(counts(k, t, adds, dels).help("Total lines added and removed"))
            .child(spacer())
            .child(symbols_button(s, t));
    }

    let mut list = col().key(format!("file-list-{:?}", s.edit_pick)).w_full().grow(1.0).shrink().px(4.0).pb(8.0).scroll(ScrollSpec { stick_bottom: false });
    // Uncommitted files can load while the turns don't, so this sits above them too.
    if let Some(error) = s.turns_failed() {
        list = list.child(col().key("changes-turns-error").w_full().child(error_note(k, t, "Couldn't load turns", error)));
    }
    if let Some(step) = s.edit_pick.and_then(|i| s.current_activity()?.steps.get(i)) {
        for file in &step.files {
            if !step.patches.iter().any(|c| &c.file == file) {
                list = list.child(row().h(28.0).px(8.0).items_center().gap(8.0).help(file.clone())
                    .child(path_label(k, t, file, false, false, true)).child(label(k, t, "No saved diff")));
            }
        }
    } else if s.diff_error.is_some() || total == 0 && s.turns_failed().is_none() {
        list = list.child(changes_status(s, k, t));
    }
    if s.symbol_map && total > 0 && s.symbols.iter().all(Vec::is_empty) {
        list = list.child(symbols::none_found(k, t));
    }
    if total > 0 {
        let largest = s.changes.iter().map(|c| c.additions as f32 + c.deletions as f32).fold(1.0, f32::max);
        let (row_k, row_t) = (k.clone(), *t);
        let outline = Rc::new(symbols::Outline::new(&s.changes, |i| if s.symbol_map { file_symbols(s, i) } else { &[] }));
        let at = s.current_line().filter(|_| s.preview.is_none());
        let on = at.and_then(|(file, _)| Some((file, symbols::selected(at, file, file_symbols(s, file))?))).filter(|_| s.symbol_map);
        let (keys, heights) = (outline.clone(), outline.clone());
        // One row per file and per symbol. Only the rows near the view are built.
        list = list.child(col().key("file-rows").w_full().growth(GrowthSpec::default())
            .virtual_rows(
                outline.rows(),
                size::FILE_ROW_H,
                move |_: &State, i| match keys.line(i) {
                    symbols::Line::File(file) => format!("file-group-{file}"),
                    symbols::Line::Note(file) => format!("symbol-note-{file}"),
                    symbols::Line::Symbol(file, n) => format!("symbol-{file}-{n}"),
                }.into(),
                move |s: &State, i| match outline.line(i) {
                    symbols::Line::File(file) => s.changes.get(file).map_or_else(el, |change| file_group(s, &row_k, &row_t, file, change, on, largest)),
                    symbols::Line::Note(_) => symbols::note_row(&row_k, &row_t),
                    symbols::Line::Symbol(file, n) => {
                        let list = file_symbols(s, file);
                        s.changes.get(file).zip(list.get(n)).map_or_else(el, |(change, c)| {
                            symbols::symbol_row(&row_k, &row_t, file, n, change, c, on == Some((file, n)), n + 1 == list.len(), outline.digits(file))
                        })
                    }
                },
            )
            .virtual_row_heights(move |s: &State, i| match heights.line(i) {
                symbols::Line::File(_) => size::FILE_ROW_H,
                symbols::Line::Note(_) => symbols::note_height(),
                symbols::Line::Symbol(file, n) => s.changes.get(file).zip(file_symbols(s, file).get(n))
                    .map_or(0.0, |(change, c)| symbols::Shape::of(c, change.status == Status::Added).height()),
            }));
    }
    let mut pane = col().key("files").w_full().grow(1.0).shrink().min_h(120.0).child(header);
    if let Some(repo) = s.working_repo().filter(|_| s.edit_pick.is_none()) {
        pane = pane.child(text(format!("Git · {}", folder_name(repo))).font(k.ty.small_medium).color(t.text2).px(12.0).max_lines(1).help(repo.to_owned()));
    }
    pane.child(list)
}

fn changes_status(s: &State, k: &Kit, t: &Tokens) -> El {
    if let Some(error) = &s.diff_error {
        return error_note(k, t, "Couldn't load changes", error);
    }
    if let Some(error) = s.turns_failed() {
        return error_note(k, t, "Couldn't load turns", error);
    }
    // Without local Git, a session with no turns has nothing to ask for.
    if s.turns_ready() && s.turns.is_empty() && !s.working_available() {
        return note(k, t, "No turns yet");
    }
    let waiting = matches!(s.source, Source::Turns(..)) && s.current_activity().is_none() && s.activity_error.is_none();
    let words = match (s.diff_loading || s.merging || waiting || s.changes_for.is_none(), s.source) {
        _ if s.session.is_none() => "Select a session",
        (true, _) => loading(s, "Loading changes"),
        (false, Source::Working) => "No uncommitted changes",
        (false, Source::Turns(a, b)) if a == b => "No recorded changes in this turn",
        (false, Source::Turns(..)) => "No recorded changes in these turns",
    };
    note(k, t, words)
}

/// A file's row in Changes. `on` is the symbol row holding the selection.
fn file_group(s: &State, k: &Kit, t: &Tokens, i: usize, change: &Change, on: Option<(usize, usize)>, largest: f32) -> El {
    let current = s.preview.is_none() && i == s.current_file();
    let children = s.symbol_map && !file_symbols(s, i).is_empty();
    // Only the target is filled: a selected symbol takes it, and its file keeps medium weight.
    let sel = if current && on.is_none_or(|(file, _)| file != i) { Sel::Strong } else { Sel::None };
    col().w_full().child(col().key("file-head").w_full().child(file_row(s, k, t, i, change, sel, current, children, largest)))
}

fn file_row_key(i: usize, path: &str) -> String {
    format!("file-{i}-{path}")
}

/// A file in Changes. `current` keeps its name medium even when one of its symbols holds the
/// selection; `children` starts the outline's guide under its status glyph.
#[allow(clippy::too_many_arguments)]
fn file_row(s: &State, k: &Kit, t: &Tokens, i: usize, change: &Change, sel: Sel, current: bool, children: bool, largest: f32) -> El {
    let viewed = s.is_viewed(i);
    // Hover brightens the folder instead of filling the row; only the target is filled.
    let (dir, name) = split_path(&change.file);
    let label = row().grow(1.0).shrink().pl(2.0).gap(8.0).items_center()
        .child(text(name.to_owned()).font(if current { k.ty.ui_medium } else { k.ty.ui }).color(if viewed { t.text2 } else { t.text }).max_lines(1))
        .child(text(dir.to_owned()).font(k.ty.small).color(t.text3).group_color(t.text).max_lines(1).shrink().elide_middle());
    let mut scale = row().w(32.0).h(3.0).radius(1.5).fill(t.track);
    for (lines, color) in [(change.additions, t.added), (change.deletions, t.deleted)] {
        if lines > 0 {
            scale = scale.child(el().w_frac(lines as f32 / largest).h_full().fill(color));
        }
    }
    let risk = file_symbols(s, i).iter().any(|c| c.breaking());
    let mut spoken = change.file.clone() + &spoken_facts(change.status, change.additions, change.deletions, risk);
    if viewed {
        spoken.push_str(", viewed");
    }
    let mut r = list_row(file_row_key(i, &change.file), t, size::FILE_ROW_H, sel, false)
        .hover_fill(if sel == Sel::None { Color::TRANSPARENT } else { t.selected })
        .hover_group_pointer()
        .role("button")
        .focusable(true)
        .press_on_return()
        .label(spoken)
        .help(change.file.clone())
        .child(status_glyph(k, t, change.status))
        .child(label)
        .children(viewed.then(|| icon(&ic::CHECK_SMALL, 14.0).color(t.text2).help("Viewed")))
        .child(api_risk(k, t, file_symbols(s, i)))
        .child(col().items_end().child(counts(k, t, change.additions, change.deletions)).child(scale))
        .on_press(move |s: &mut State, tx: &mut Tx| s.go_to_file(i, tx));
    if children && sel == Sel::None {
        r = r.child(symbols::guide_start(t, size::FILE_ROW_H));
    }
    r
}

/// After the path in the diff's file header while a symbol jump landed there: `:17 · Backoff::next`.
fn symbol_note(s: &State, k: &Kit, t: &Tokens, file: usize) -> El {
    let symbols = file_symbols(s, file);
    let Some(c) = symbols::selected(s.current_line(), file, symbols).map(|i| &symbols[i]) else { return el() };
    let path = s.changes.get(file).map_or("", |c| c.file.as_str());
    // In a narrow pane the name elides; the line number stays.
    let (at, name) = symbols::header_note(c);
    row().gap(4.0).items_center().shrink().help(symbols::spoken(path, c))
        .child(tabular(text(at).font(k.ty.small).color(t.text3)))
        .child(text(format!("· {name}")).font(k.ty.small).color(t.text3).max_lines(1).shrink())
}

fn file_symbols(s: &State, file: usize) -> &[crate::symbols::SymbolChange] {
    s.symbols.get(file).map_or(&[][..], Vec::as_slice)
}

/// The "API risk" tag on a file that removes or re-signs public API; nothing otherwise.
fn api_risk(k: &Kit, t: &Tokens, symbols: &[crate::symbols::SymbolChange]) -> El {
    match symbols.iter().filter(|c| c.breaking()).count() {
        0 => el(),
        1 => symbols::risk_tag(k, t, "1 change may break callers".to_owned()),
        n => symbols::risk_tag(k, t, format!("{n} changes may break callers")),
    }
}

/// "Show full file" or "Changes only" at the right of a file header (also `f` on the current file).
fn context_button(k: &Kit, t: &Tokens, file: usize, action: Context, hidden: u32) -> El {
    let (words, tip) = match action {
        Context::ShowAll => ("Show full file", format!("Show {} unchanged {}  f", hidden, if hidden == 1 { "line" } else { "lines" })),
        Context::ChangesOnly => ("Changes only", "Fold the unchanged lines again  f".to_owned()),
    };
    row().key(format!("context-{file}"))
        .role("button")
        .focusable(true)
        .label(words)
        .help(tip)
        .h(24.0)
        .px(8.0)
        .gap(6.0)
        .items_center()
        .radius(6.0)
        .hover_fill(t.hover)
        .child(icon(if action == Context::ShowAll { &ic::EXPAND } else { &ic::COLLAPSE }, 14.0).color(t.text2))
        .child(text(words).font(k.ty.small_medium).color(t.text2))
        .on_press(move |s: &mut State, tx: &mut Tx| s.toggle_context(file, tx))
}

/// A folded range the reader can open: the whole bar is one button, "Show N unchanged lines".
/// Ranges without the file's full text (truncated patches) keep Rune's plain count.
fn gap_bar(s: &State, k: &Kit, t: &Tokens, meta: DiffRowMeta, plain: El) -> El {
    let DiffRowKind::Gap(gap) = meta.kind else { return plain };
    let file = meta.file;
    let hidden = s.diff.hidden(file, gap).unwrap_or(0);
    if hidden == 0 || !s.diff.can_expand(file) {
        return plain;
    }
    let words = format!("Show {hidden} unchanged {}", if hidden == 1 { "line" } else { "lines" });
    let mut bar = row()
        .w_full()
        .h(32.0)
        .pl(12.0)
        .gap(8.0)
        .items_center()
        .fill(t.gap)
        .hover_fill(t.hover)
        .cursor(Cursor::Pointer)
        .role("button")
        .focusable(true)
        .press_on_return()
        .focus_ring(2.0, -2.0, t.accent)
        .label(words.clone())
        .child(icon(&ic::EXPAND, 14.0).color(t.text2))
        .child(text(words).font(k.ty.small_medium).color(t.text2));
    if let Some(h) = s.diff.files().get(file).and_then(|f| f.hunks.get(gap)) {
        bar = bar.child(text(h.header()).font(k.ty.small).color(t.text3).max_lines(1).shrink());
    }
    bar.on_press(move |s: &mut State| s.diff.expand(file, gap, Expand::All))
}

// ---------- diff ----------

/// The review area: the diff, the Map, or both. `details` takes the diff's place beside the Map.
fn diff_pane(s: &State, cx: &mut Cx<State>, k: &Kit, t: &Tokens, width: f32, details: Option<El>) -> El {
    let pane = col().key("diff-pane").grow(1.0).shrink().h_full().fill(t.diff).child(toolbar(s, k, t, width));
    if s.changes.is_empty() {
        return if s.sessions.is_empty() {
            pane.child(match &s.sessions_error {
                Some(error) => error_note(k, t, "Couldn't load sessions", error),
                None => note(k, t, "No sessions yet"),
            })
        } else if s.sidebar_hidden {
            pane.child(changes_status(s, k, t))
        } else {
            pane
        };
    }
    let header_k = k.clone();
    let header_t = *t;
    let (gap_k, gap_t) = (k.clone(), *t);
    // The line a symbol jump landed on keeps a mark until you scroll away from it.
    let at = s.current_line();
    let fade = !cx.is_reduced_motion();
    let rows = s.jump_rows();
    let pane_w = cx.layout_size("diff-side").map_or(width, |[w, _]| w);
    let diff = DiffView::new(|s: &State| &s.diff, |s: &mut State| &mut s.diff)
        .marked_line(move |_: &State, file, side, line| at.is_some_and(|(f, at)| f == file && at.side == side && at.line == line))
        .key(s.edit_pick.map_or_else(|| "diff".to_owned(), |i| format!("edit-diff-{i}")))
        .look(theme::diff_look(k))
        .fold_row(FoldRow::Summary)
        .header_height(crate::place::HEADER_H)
        .file_header(move |s: &State, file, collapsed| file_header(s, &header_k, &header_t, file, collapsed, fade))
        .decorate_row(move |s: &State, meta, row| {
            let row = gap_bar(s, &gap_k, &gap_t, meta, row);
            if meta.kind == DiffRowKind::FileHeader { return row }
            let Some(jump) = jump_for(s, meta.file) else { return row };
            if jump.end.is_some() {
                let Some(rows) = rows.as_ref().filter(|r| r.contains(&meta.index)) else { return row };
                let (first, last) = (meta.index == *rows.start(), meta.index == *rows.end());
                let edge = |on: bool| if on { 3.0 } else { 0.0 };
                // One frame around the symbol, drawn a row at a time, and a band on its first line.
                let mut frame = el().grow(1.0).h_full().border_sides([edge(first), 3.0, edge(last), 6.0], gap_t.accent);
                if first { frame = frame.fill(gap_t.accent.alpha(0.35)) }
                let frame = rune::row().w_full().h_full().pl(3.0).child(frame);
                let mark = if first { jump_start(jump, fade, frame) } else { jump_layer(jump, fade).key("jump-frame").w_full().h_full().child(frame) };
                return el().w_full().h_full().child(row.key("jump-content")).child(pinned(mark, pane_w));
            }
            // Leave the 3 px addition/deletion bar exposed.
            let rail = rune::row().w_full().h_full().pl(3.0).child(el().w(5.0).h_full().fill(gap_t.accent));
            el().w_full().h_full().child(row.key("jump-content"))
                .child(pinned(jump_layer(jump, fade).key("jump-rail").w_full().h_full().child(rail), pane_w))
        })
        .on_visible_rows(|s: &mut State, _| s.on_visible_rows())
        .build(s, k);
    let view = s.view();
    let height = cx.layout_size("diff-pane").map_or_else(|| cx.window_size().1 - size::HEADER_H - size::HINTS_H, |[_, h]| h);
    let area = [width, height];
    let split = map::split_now(s, area);
    let stacked = view == View::Both && split.stacked;
    let mut body = if stacked { col() } else { row() }.key("review").w_full().grow(1.0).shrink();
    if view == View::Both {
        let map = map::pane(s, area, k, t);
        body = body.child(if stacked { map.w_full().h(split.map) } else { map.w(split.map).h_full() }).child(map::resize(t, &split));
    } else if view == View::Map {
        body = body.child(map::pane(s, area, k, t).grow(1.0).h_full());
    }
    // Keep the diff mounted so returning restores its scroll position and folds.
    let file = col().key("diff-side").grow(1.0).shrink();
    let file = if stacked { file.w_full() } else { file.h_full() };
    body = body.child(file.child(diff).hidden(view == View::Map || details.is_some()));
    if let Some(details) = details {
        body = body.child(details);
    }
    pane.child(body)
}

/// The last `max` lines of `text`.
fn last_lines(text: &str, max: usize) -> &str {
    let mut seen = 0;
    for (i, b) in text.bytes().enumerate().rev() {
        if b == b'\n' && i + 1 < text.len() {
            seen += 1;
            if seen == max {
                return &text[i + 1..];
            }
        }
    }
    text
}

fn activity_preview(s: &State, k: &Kit, t: &Tokens) -> Option<El> {
    let preview = s.preview?;
    let activity = s.current_activity()?;
    let mut panel = col().key("activity-preview").grow(1.0).shrink().h_full().fill(t.diff);
    let mut bar = row().w_full().h(size::TOOLBAR_H).px(8.0).gap(6.0).items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border);
    let back = if s.changes.is_empty() { "Close" } else { "Back to changes" };
    let close = button(k, t, "close-preview", back).help("Close details  Esc").press_on_return()
        .on_press(|s: &mut State| s.preview = None);
    let Preview::Step(i, index) = preview else {
        bar = bar.child(icon(&ic::SPEECH_BUBBLE, 14.0).color(t.text2))
            .child(text("Agent reply").font(k.ty.ui_medium).color(t.text)).child(spacer()).child(close);
        return Some(panel.child(bar).child(col().key("reply-body").w_full().grow(1.0).shrink().padding(16.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(Markdown::new(&activity.said).selectable(true).wrap_anywhere(true).build(k))));
    };
    let step = activity.steps.get(i)?;
    let count = step.previews.len().max(1);
    let index = index.min(count - 1);
    let result = step.previews.get(index);
    let input = result.map_or("", |r| r.input.as_str());
    let run = step.kind == Kind::Run;
    let git = run && step.title.split_whitespace().next() == Some("git");
    let output = if run { last_lines(&step.output, 400).trim_end() } else { result.map_or("", |r| r.text.as_str()) };
    let (status, color, fill) = match step.status {
        activity::Status::Running => ("Running", t.accent, t.selected),
        activity::Status::Failed => ("Failed", t.deleted, t.deleted_bg),
        activity::Status::Done => ("Done", t.added, t.added_bg),
    };
    let title = match step.kind {
        Kind::Prompt => "Prompt",
        Kind::Read => "Read",
        Kind::Search => "Search",
        Kind::Web => "Web",
        Kind::Run if git => "Git",
        Kind::Run => "Shell",
        _ => &step.title,
    };
    if count > 1 {
        let position = format!("{title} {} of {count}", index + 1);
        bar = bar.child(crumb_button(t, "prev-result", &ic::CHEVRON_LEFT, "Previous result  k").disabled(index == 0)
                .on_press(|s: &mut State| s.step_result(false)))
            .child(tabular(text(position).font(k.ty.small_medium).color(t.text2)))
            .child(crumb_button(t, "next-result", &ic::CHEVRON_RIGHT, "Next result  j").disabled(index + 1 == count)
                .on_press(|s: &mut State| s.step_result(true)));
    } else {
        bar = bar.child(icon(step_icon(step), 14.0).color(t.text2))
            .child(text(title.to_owned()).font(k.ty.ui_medium).color(t.text).max_lines(1).shrink());
    }
    bar = bar.child(spacer());
    if step.kind != Kind::Prompt {
        let status = step.exit.map_or_else(|| status.to_owned(), |code| format!("{status} · Exit {code}"));
        bar = bar.child(text(status).font(k.ty.small_medium).color(color).px(6.0).py(2.0).radius(4.0).fill(fill))
            .child(text(span(step.end.unwrap_or(s.now_ms) - step.start)).font(k.ty.mono).color(t.text3));
    }
    panel = panel.child(bar.child(close));
    if run {
        panel = panel.child(col().key(format!("command-{i}")).w_full().max_h(140.0).px(12.0).py(8.0)
            .fill(t.raised).scroll(ScrollSpec { stick_bottom: false })
            .child(code(k, &step.command, "bash", t.text).wrap().selectable(true)));
    } else if !input.is_empty() && input != title {
        let context_label = if step.kind == Kind::Read {
            row().grow(1.0).shrink().items_center().gap(6.0)
                .child(icon(rune_kit::file_icon(input), 14.0).color(t.text2))
                .child(path_label(k, t, input, true, false, true))
        } else {
            text(input.to_owned()).font(k.ty.mono).color(t.text).grow(1.0).shrink().selectable(true).max_lines(2)
        };
        let mut context = row().w_full().fill(t.raised).px(12.0).py(6.0).gap(8.0).items_center()
            .child(context_label.help(input.to_owned()));
        if let Some(r) = result.filter(|r| !r.range.is_empty()) {
            context = context.child(text(r.range.clone()).font(k.ty.small).color(t.text2));
        }
        if step.kind == Kind::Read && let Some(file) = s.changes.iter().position(|c| c.file == input) {
            context = context.child(button(k, t, "preview-diff", "Show diff")
                .on_press(move |s: &mut State, tx: &mut Tx| s.go_to_file(file, tx)));
        }
        panel = panel.child(context);
    }
    let body = if output.trim().is_empty() {
        let reason = match step.status {
            activity::Status::Running => "Waiting for the tool to return…",
            _ if run => "No output",
            _ if step.kind == Kind::Read => "File contents weren’t recorded for this read.",
            _ if !step.detail.is_empty() => &step.detail,
            _ => "No result was recorded for this step.",
        };
        text(reason.to_owned()).font(k.ty.ui).color(t.text2)
    } else if run && output.contains('\x1b') {
        let mut log = AnsiLog::new();
        log.push(output);
        log.finish();
        let (plain, style) = log.resolve(&AnsiPalette::from_kit(k));
        text(plain).font(k.ty.mono).color(t.text).spans(style.spans)
    } else if git && output.lines().any(|line| line.starts_with("diff --git ")) {
        code(k, output, "diff", t.text)
    } else if step.kind == Kind::Read {
        code(k, output, rune_kit::syntax::lang_for_path(input).unwrap_or("text"), t.text)
    } else {
        text(output.to_owned()).font(if run || step.kind == Kind::Search { k.ty.mono } else { k.ty.ui }).color(t.text)
    };
    Some(panel.child(col().key(format!("result-{i}-{index}")).w_full().grow(1.0).shrink().padding(12.0)
        .scroll(ScrollSpec { stick_bottom: run && step.status == activity::Status::Running })
        .child(body.wrap().selectable(true))))
}

fn code(k: &Kit, source: &str, lang: &str, ink: Color) -> El {
    let highlights = Highlighter::builtin().highlight(Some(lang), source);
    text(source.to_owned()).font(k.ty.mono).color(ink).spans(SyntaxTheme::from_kit(k).spans(&highlights, 0))
}

/// The current diff source, shown once in the turn selector.
fn source_title(s: &State) -> String {
    match s.source {
        Source::Working => "Uncommitted".to_owned(),
        Source::Turns(a, b) if a == b => format!("Turn {}", a + 1),
        Source::Turns(a, b) => format!("Turns {}–{}", a.min(b) + 1, a.max(b) + 1),
    }
}

fn toolbar(s: &State, k: &Kit, t: &Tokens, width: f32) -> El {
    if s.changes.is_empty() {
        return el();
    }
    const VIEWS: [View; 3] = [View::Diff, View::Map, View::Both];
    let view = s.view();
    let current = s.current_file() + 1;
    let unit = if s.using_history() { "Patch" } else { "File" };
    let position = format!("{unit} {current} of {}", s.changes.len());
    let split = s.diff.mode() == DiffMode::Split;
    let modes = SegmentedControl::new(&["Inline", "Side by side"], Some(usize::from(split)))
        .fit().label("Diff layout").help(0, "Show changes in one column").help(1, "Compare old and new code in two columns")
        .on_pick(|s: &mut State, i, tx: &mut Tx| {
            tx.motion(rune::tok::motion::SNAP);
            s.set_split(i == 1);
        });
    let back = s.map.back && view == View::Diff;
    let back = back.then(|| button(k, t, "map-back", if s.map.is_api() { "Back to API review" } else { "Back to Map" }).help("Return to where you were  Esc")
        .press_on_return().on_press(|s: &mut State, tx: &mut Tx| s.back_to_map(tx)));
    // On a narrow toolbar only one control fits; `s` still works.
    let modes_fit = width >= if back.is_some() { size::DIFF_MIN_W + 140.0 } else { size::DIFF_MIN_W };
    row().key("toolbar").w_full().h(size::TOOLBAR_H).px(8.0).gap(4.0).items_center().border_sides([0.0, 0.0, 1.0, 0.0], t.border)
        .children(back)
        .child(crumb_button(t, "prev-file", &ic::CHEVRON_LEFT, "Previous file  k").disabled(current == 1)
            .on_press(|s: &mut State, tx: &mut Tx| s.step_file(false, tx)))
        .child(tabular(text(position).font(k.ty.small_medium).color(t.text2)))
        .child(crumb_button(t, "next-file", &ic::CHEVRON_RIGHT, "Next file  j").disabled(current == s.changes.len())
            .on_press(|s: &mut State, tx: &mut Tx| s.step_file(true, tx)))
        .child(spacer())
        .child(if view == View::Map || !modes_fit { el() } else { modes.build(k) })
        .child(SegmentedControl::new(&["Diff", "Map", "Both"], VIEWS.iter().position(|v| *v == view)).fit().label("View")
            .segment_key(0, "view-diff").segment_key(1, "view-map")
            .help(0, "Read the changed lines with Activity and Changes  m").help(1, "See what changed and what uses it  m").help(2, "Show the Map beside the diff  \\")
            .on_pick(|s: &mut State, i, tx: &mut Tx| s.show(VIEWS[i], tx)).build(k))
}

/// Lists each file's changed symbols under it, or hides them. Icon only: the header is narrow, so
/// the tooltip says how many there are.
fn symbols_button(s: &State, t: &Tokens) -> El {
    let tally = crate::symbols::Tally::of(s.symbols.iter().flatten());
    let on = s.symbol_map;
    let verb = if on { "Hide" } else { "Show" };
    let words = if tally.total() == 1 { "function or type" } else { "functions and types" };
    let count = if tally.total() > 0 { format!("{} ", tally.total()) } else { String::new() };
    let mut b = el().key("symbols").role("button").label("Symbols").checked(on).focusable(true)
        .size(24.0, 24.0).center().radius(6.0)
        .fill(if on { t.selected } else { Color::TRANSPARENT }).hover_fill(t.hover)
        .border(1.0, if on { t.accent } else { Color::TRANSPARENT })
        .child(icon(&ic::OUTLINE_CODE_BRACKETS, 14.0).color(if on { t.accent } else { t.text2 }))
        .help(format!("{verb} {count}changed {words}  ⇧M"))
        .on_press(|s: &mut State| s.symbol_map = !s.symbol_map);
    match tally.breaking {
        0 => {}
        1 => b = b.help_row("1 API risk"),
        n => b = b.help_row(format!("{n} API risks")),
    }
    b
}

fn jump_for(s: &State, file: usize) -> Option<&Jump> {
    s.jump.as_ref().filter(|_| s.target.is_some_and(|at| at.file == file))
}

fn jump_layer(jump: &Jump, fade: bool) -> El {
    let exit = if fade { rune::Curve::tween(JUMP_FADE as f32, rune::Easing::EASE_OUT).into() } else { rune::Anim::INSTANT };
    el().live_opacity(jump.opacity.smooth_with(exit))
}

/// `mark` over a diff row, across the pane however far the code is scrolled sideways. It needs
/// the paint order: Side by side rows are sticky, so they'd cover it.
fn pinned(mark: El, width: f32) -> El {
    el().absolute(0.0, 0.0).w_full().h_full().paint_order(1).child(el().w(width).h_full().sticky_left(0.0).child(mark))
}

/// `mark` over the row a jump lands on. Its hold starts when that row is on screen.
fn jump_start(jump: &Jump, fade: bool, mark: El) -> El {
    // Virtual rows mount before they're visible. A fresh key also fires on a repeat click.
    let id = jump.id;
    jump_layer(jump, fade).key("jump-mark").w_full().h_full().child(mark.key(format!("jump-{id}"))
        .on_visible(move |s: &mut State, on, tx| {
            if on {
                s.hold_jump(id, if fade { 0.5 } else { 1.15 }, tx);
            }
            tx.live_only();
        }))
}

fn file_header(s: &State, k: &Kit, t: &Tokens, file: usize, collapsed: bool, fade: bool) -> El {
    let Some(change) = s.changes.get(file) else { return row() };
    let viewed = s.is_viewed(file);
    let mut header = row()
        .w_full()
        .h_full()
        .px(12.0)
        .gap(8.0)
        .items_center()
        .fill(t.raised);
    let note = if let Some(jump) = jump_for(s, file).filter(|j| j.end.is_none()) {
        let frame = el().w_full().h_full().border_sides([4.0, 4.0, 4.0, 8.0], t.accent);
        header = header.child(jump_start(jump, fade, frame).absolute(0.0, 0.0));
        jump_layer(jump, fade).grow(1.0).h(28.0).fill(t.accent)
    } else {
        symbol_note(s, k, t, file)
    };
    header = header
        .child(text(if collapsed { "▸" } else { "▾" }).font(k.ty.small).color(t.text3).w(8.0))
        .child(status_glyph(k, t, change.status))
        .child(path_label(k, t, &change.file, true, viewed, false).child(note))
        .child(counts(k, t, change.additions, change.deletions));
    if change.truncated {
        header = header.child(text("Truncated").font(k.ty.small_medium).color(t.text2).px(4.0).radius(4.0).border(1.0, t.border).help("The full change is unavailable"));
    } else if change.additions > 0 && change.additions == change.deletions && crate::work::line_endings_only(&change.patch) {
        header = header.child(text("Line endings only").key(format!("line-endings-{file}")).font(k.ty.small_medium).color(t.text2).px(4.0).radius(4.0).border(1.0, t.border));
    }
    if let Some(step) = s.current_activity().and_then(|a| a.steps.iter().find(|step| step.shared.contains(&change.file))) {
        header = header.child(text("Unclear author").font(k.ty.small_medium).color(t.text2).px(4.0).radius(4.0).border(1.0, t.border)
            .help(format!("Nothing shows for sure which command changed this. It's under “{}”", step.title)));
    }
    if let Some(action) = s.context_action(file).filter(|_| !collapsed) {
        header = header.child(spacer()).child(context_button(k, t, file, action, s.hidden_lines(file)));
    }
    header
}

// ---------- keys ----------

fn key_chip(k: &Kit, t: &Tokens, keys: &str) -> El {
    text(keys.to_owned()).font(k.ty.mono).color(t.text2).px(4.0).radius(4.0).border(1.0, t.border)
}

fn hint_bar(s: &State, k: &Kit, t: &Tokens) -> El {
    let hint = |keys: &str, words: &str| row().gap(4.0).items_center().child(key_chip(k, t, keys)).child(text(words.to_owned()).font(k.ty.small).color(t.text3));
    let split_words = if s.diff.mode() == DiffMode::Split { "Inline" } else { "Side by side" };
    let mut bar = row()
        .key("hints")
        .w_full()
        .h(size::HINTS_H)
        .px(12.0)
        .gap(16.0)
        .items_center()
        .fill(t.nav)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border);
    if let Some(preview) = s.preview {
        bar = bar.child(hint("Esc", "Back"));
        if let Preview::Step(i, _) = preview
            && s.current_activity().and_then(|a| a.steps.get(i)).is_some_and(|step| step.previews.len() > 1) {
            bar = bar.child(hint("j k", "Result"));
        }
    } else if s.view() == View::Map {
        bar = bar.child(hint("m", "Diff")).child(hint("\\", "Both")).child(hint("⇧ A", "API review")).child(hint("⇧ M", "Symbols"));
        if s.map.pick.is_some() {
            bar = bar.child(hint("Esc", "Close details"));
        } else if s.map.focus.is_some() {
            bar = bar.child(hint("Esc", "All files"));
        }
    } else {
        bar = bar.child(hint("j k", "File"))
            .child(hint("n p", "Hunk"))
            .child(hint("v", "Mark viewed"))
            .child(hint("s", split_words))
            .children(if s.view() == View::Both {
                [hint("m", "Diff"), hint("\\", "Map only")]
            } else {
                [hint("m", "Map"), hint("⇧ M", "Symbols")]
            })
            .child(hint("f", if s.context_action(s.current_file()) == Some(Context::ChangesOnly) { "Changes only" } else { "Full file" }));
    }
    if s.current_activity().and_then(Activity::last_run).is_some() {
        bar = bar.child(hint("o", "Output"));
    }
    bar = bar.child(hint("t", "Turns"));
    if !s.sidebar_hidden {
        bar = bar.child(hint(", .", "Width"));
    }
    bar.child(spacer())
        .child(hint("?", if s.keys_open { "Hide keys" } else { "All keys" }))
}

fn keys_panel(k: &Kit, t: &Tokens) -> El {
    let mut list = col().gap(7.0);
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
    fn laid_out(s: State) -> rune::Runtime<State> {
        let mut rt = rune::Runtime::new(s, view, (1360.0, 860.0), rune::Env { system_dark: false, scale: 1.0 });
        rt.frame(1.0 / 60.0);
        rt
    }

    fn demo() -> State {
        let mut s = State::new(crate::viewed::Viewed::in_memory());
        crate::fixture::demo(&mut s);
        s
    }

    #[test]
    fn sessions_still_on_their_way_show_as_loading_on_a_movable_window() {
        let mut s = State::new(crate::viewed::Viewed::in_memory());
        s.conn = Conn::Live(crate::client::Endpoint::local("http://127.0.0.1:1".into()));
        assert!(laid_out(s).find("not-connected").is_some());
        let mut s = State::new(crate::viewed::Viewed::in_memory());
        s.conn = Conn::Live(crate::client::Endpoint::local("http://127.0.0.1:1".into()));
        s.sessions_loaded = true;
        assert!(laid_out(s).find("not-connected").is_none(), "an empty list that arrived");
    }

    #[test]
    fn the_top_of_a_screen_without_a_toolbar_drags_the_window() {
        for conn in [Conn::Searching, Conn::Down("OpenCode is not running".into())] {
            let mut s = State::new(crate::viewed::Viewed::in_memory());
            s.conn = conn;
            let mut rt = laid_out(s);
            rt.pointer_down(600.0, size::TOOLBAR_H / 2.0);
            rt.pointer_move(640.0, size::TOOLBAR_H);
            assert!(rt.take_titlebar_action().is_some());
        }
    }

    #[test]
    fn a_lost_connection_is_shown_over_what_was_loaded() {
        assert!(laid_out(demo()).find("down-notice").is_none());
        let mut s = demo();
        s.conn = Conn::Down("OpenCode is not running".into());
        assert!(phase_of(&s, s.shown_activity().unwrap()) == Phase::Unknown, "neither running nor done");
        let rt = laid_out(s);
        assert!(rt.find("down-notice").is_some() && rt.find("activity-list").is_some());
    }

    #[test]
    fn failed_turns_offer_retry_outside_the_turn_menu() {
        let mut s = demo();
        s.turns_for = None;
        s.turns.clear();
        s.source = Source::Working;
        // The uncommitted diff loaded fine, so there are still files to list.
        assert!(!s.changes.is_empty());
        s.turns_error = Some("timed out".into());
        let rt = laid_out(s);
        for key in ["header-retry", "activity-turns-error", "changes-turns-error"] {
            assert!(rt.find(key).is_some(), "{key}");
        }
    }

    #[test]
    fn a_long_chat_picker_builds_a_window_and_its_last_chat_works() {
        let mut s = demo();
        let first = s.selected().unwrap().clone();
        s.sessions = (0..10_000).map(|i| crate::model::Session { id: format!("ses_{i}"), ..first.clone() }).collect();
        s.session = Some("ses_0".into());
        s.picker = Some(Picker::Session);
        let mut rt = laid_out(s);
        settle(&mut rt);
        assert!(rt.find("pick-ses_0").is_some() && rt.find("pick-ses_200").is_none());
        let (x, y) = rt.find("pick-ses_0").unwrap();
        rt.wheel(x, y, -1_000_000.0);
        settle(&mut rt);
        click(&mut rt, "pick-ses_9999");
        assert_eq!(rt.state.session.as_deref(), Some("ses_9999"));
    }

    #[test]
    fn the_project_picker_shows_the_current_project_as_the_chat_on_screen() {
        let mut s = demo();
        let first = s.selected().unwrap().clone();
        s.sessions = (0..3).map(|i| crate::model::Session { id: format!("ses_{i}"), ..first.clone() }).collect();
        s.session = Some("ses_2".into());
        s.picker = Some(Picker::Project);
        let rt = laid_out(s);
        assert!(rt.find("pick-ses_2").is_some() && rt.find("pick-ses_0").is_none());
    }

    #[test]
    fn a_remote_session_with_no_turns_does_not_claim_to_load() {
        let mut s = demo();
        let id = s.session.clone();
        s.sessions.iter_mut().filter(|x| Some(&x.id) == id.as_ref()).for_each(|x| x.workspace = Some("wrk_1".into()));
        s.turns.clear();
        s.source = Source::Working;
        s.changes.clear();
        s.changes_for = None;
        s.activity = None;
        s.activity_for = None;
        s.sidebar_hidden = true;
        let shown = format!("{:?}", laid_out(s).accessibility_tree());
        assert!(shown.contains("No turns yet") && !shown.contains("Loading changes"));
    }

    #[test]
    fn a_failed_load_of_a_new_turn_replaces_the_held_timeline_with_retry() {
        let mut s = demo();
        s.source = Source::Turns(1, 1);
        assert!(s.activity_is_stale(), "the old timeline is held while the next loads");
        s.activity_error = Some("timed out".into());
        assert!(s.shown_activity().is_none());
        assert!(laid_out(s).find("retry").is_some());
    }

    #[test]
    fn nothing_claims_to_load_while_disconnected() {
        let mut s = demo();
        s.source = Source::Turns(1, 1);
        s.conn = Conn::Down("OpenCode is not running".into());
        assert_eq!(loading(&s, "Loading activity"), "Waiting for OpenCode");
        s.activity_error = Some("refused".into());
        assert!(s.shown_activity().is_some(), "what was on screen stays");
        let rt = laid_out(s);
        assert!(rt.find("activity-held").is_some() && rt.find("step-0").is_some());
    }

    #[test]
    fn a_failed_refresh_marks_the_timeline_still_on_screen() {
        let mut s = demo();
        assert!(s.refresh_error().is_none());
        s.activity_error = Some("timed out".into());
        let rt = laid_out(s);
        assert!(rt.find("out-of-date").is_some() && rt.find("activity-retry").is_some());
    }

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
    fn spans_and_tails() {
        assert_eq!(span(12_000.0), "12s");
        assert_eq!(span(252_000.0), "4m 12s");
        assert_eq!(span(3_840_000.0), "1h 4m");
        assert_eq!(last_lines("a\nb\nc\n", 2), "b\nc\n");
        assert_eq!(last_lines("a", 5), "a");
    }

    #[test]
    fn stages_total_each_category_and_show_the_live_one() {
        use activity::{Status as S, made_up};
        let a = Activity {
            start: 0.0,
            steps: vec![
                made_up(Kind::Prompt, "Go", "", S::Done, 0.0, &[]),
                made_up(Kind::Read, "Read a", "", S::Done, 1_000.0, &["a"]),
                made_up(Kind::Search, "Searched", "", S::Done, 3_000.0, &[]),
                made_up(Kind::Edit, "Edited a", "", S::Done, 5_000.0, &["a"]),
                made_up(Kind::Run, "cargo test", "", S::Running, 9_000.0, &[]),
            ],
            ..Activity::default()
        };
        // Each made-up step takes 2 s; the gaps between them are thinking.
        let got: Vec<(&str, f64)> = stages(&a, true, 12_000.0).iter().map(|g| (g.0, g.1)).collect();
        assert_eq!(got, [("Explore", 4_000.0), ("Edit", 2_000.0), ("Think", 3_000.0), ("Run", 3_000.0)]);
        assert!(stages(&a, true, 12_000.0)[3].2 == Tone::Live);
        assert_eq!(headline(&a, Phase::Running), "Running cargo test");
    }

    #[test]
    fn paths_split_into_folder_and_name() {
        assert_eq!(split_path("src/net/retry.rs"), ("src/net/", "retry.rs"));
        assert_eq!(split_path("README.md"), ("", "README.md"));
        assert_eq!(folder_name("/Users/me/code/app/"), "app");
    }

    // ---- long lists build only the rows near the view ----

    const FRAME: f64 = 1.0 / 60.0;

    fn patch(old: &str, new: &str) -> String {
        format!("--- a/f.rs\n+++ b/f.rs\n@@ -1,3 +1,3 @@\n pub fn run() {{\n-    {old}\n+    {new}\n }}\n")
    }

    /// The demo with `files` changed files (one changed function each) and `steps` finished steps.
    fn long_lists(files: usize, steps: usize, outline: bool) -> rune::Runtime<State> {
        use crate::model::Status;
        let mut s = State::new(crate::viewed::Viewed::in_memory());
        crate::fixture::demo(&mut s);
        let changes = (0..files)
            .map(|i| Change { file: format!("src/f{i}.rs"), patch: patch("old()", "new()").into(), additions: 1, deletions: 1, status: Status::Modified, truncated: false })
            .collect();
        s.show_changes(s.diff_key().expect("the demo has a turn"), changes);
        s.show_activity(timeline(steps));
        s.symbol_map = outline;
        let mut rt = rune::Runtime::new(s, view, (1360.0, 860.0), rune::Env { system_dark: false, scale: 1.0 });
        settle(&mut rt);
        rt
    }

    /// Every other step has a second line, so rows differ in height.
    fn timeline(steps: usize) -> Activity {
        let row = |i: usize| activity::made_up(Kind::Search, &format!("Step {i}"), if i.is_multiple_of(2) { "" } else { "src/" }, activity::Status::Done, i as f64, &[]);
        Activity { steps: (0..steps).map(row).collect(), ..Activity::default() }
    }

    fn settle(rt: &mut rune::Runtime<State>) {
        rt.frame(0.0);
        for _ in 0..30 {
            rt.frame(FRAME);
        }
    }

    fn built(rt: &rune::Runtime<State>, count: usize, key: impl Fn(usize) -> String) -> Vec<usize> {
        (0..count).filter(|&i| rt.find(&key(i)).is_some()).collect()
    }

    fn file_key(i: usize) -> String {
        file_row_key(i, &format!("src/f{i}.rs"))
    }

    fn click(rt: &mut rune::Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} isn't built"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }

    #[test]
    fn clicking_the_same_file_restarts_the_jump() {
        let mut s = State::new(crate::viewed::Viewed::in_memory());
        crate::fixture::linked(&mut s);
        let mut rt = rune::Runtime::new(s, view, (1360.0, 860.0), rune::Env { system_dark: false, scale: 1.0 });
        rt.poll = Some(|s, _, tx| s.poll(tx));
        settle(&mut rt);
        let opacity = |rt: &rune::Runtime<State>| rt.presented("jump-mark").map_or(0.0, |(_, opacity)| opacity);
        assert_eq!(opacity(&rt), 0.0);
        for _ in 0..2 {
            let (x, y) = rt.find("file-2-src/api/orders.rs").unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            for _ in 0..3 { rt.frame(FRAME); }
            assert_eq!(opacity(&rt), 1.0);
            for _ in 0..24 { rt.frame(FRAME); }
            assert_eq!(opacity(&rt), 1.0);
            for _ in 0..18 { rt.frame(FRAME); }
            assert!((0.1..0.9).contains(&opacity(&rt)));
        }
        for _ in 0..2 { settle(&mut rt); }
        assert_eq!(opacity(&rt), 0.0);
        assert!(rt.state.jump.is_none());
        assert!(!rt.animating());
        rt.set_system_reduced_motion(true);
        click(&mut rt, "file-1-docs/retry.md");
        assert_eq!(opacity(&rt), 1.0);
        settle(&mut rt);
        assert_eq!(opacity(&rt), 1.0);
        for _ in 0..15 { rt.frame(FRAME); }
        assert_eq!(opacity(&rt), 0.0);
        for _ in 0..2 { settle(&mut rt); } // The invisible overlay and rail go too.
        assert!(rt.state.jump.is_none());
        assert!(!rt.animating());
    }

    #[test]
    fn labels_changes_that_only_convert_line_endings() {
        let mut rt = long_lists(1, 1, false);
        assert!(rt.find("line-endings-0").is_none());
        let change = crate::work::change("src/f0.rs", Some("same\r\n"), Some("same\n")).unwrap();
        rt.state.show_changes(rt.state.diff_key().unwrap(), vec![change]);
        rt.invalidate();
        settle(&mut rt);
        assert!(rt.find("line-endings-0").is_some());
    }

    #[test]
    fn shows_when_worktree_history_is_incomplete() {
        let mut rt = long_lists(1, 1, false);
        assert!(rt.find("worktree-history-limited").is_none());
        rt.state.show_activity(Activity { worktree_history_limited: true, ..timeline(1) });
        rt.invalidate();
        settle(&mut rt);
        assert!(rt.find("worktree-history-limited").is_some());
    }

    #[test]
    fn a_long_change_list_builds_a_window_and_its_last_row_works() {
        for outline in [false, true] {
            let mut rt = long_lists(300, 1, outline);
            let top = built(&rt, 300, file_key);
            assert!(top.first() == Some(&0) && top.len() < 100, "outline {outline}: built {} rows", top.len());
            let (x, y) = rt.find(&file_key(0)).expect("the first row");
            rt.wheel(x, y, -1_000_000.0);
            settle(&mut rt);
            let end = built(&rt, 300, file_key);
            assert!(end.last() == Some(&299) && end.len() < 100, "outline {outline}: built {} rows", end.len());
            click(&mut rt, &file_key(298));
            assert_eq!(rt.state.current_file(), 298);
            assert_eq!(rt.presented("jump-mark").unwrap().1, 1.0);
            if outline {
                click(&mut rt, "symbol-299-0");
                assert_eq!(rt.state.current_line().map(|(file, _)| file), Some(299));
            }
        }
    }

    /// The heights given for rows that aren't built must match the ones they get.
    #[test]
    fn rows_are_as_tall_as_the_list_was_told() {
        let mut rt = long_lists(3, 4, true);
        rt.state.changes[1].truncated = true;
        rt.invalidate();
        settle(&mut rt);
        let s = &rt.state;
        let height = |key: String| rt.presented(&key).map(|p| p.0[3]);
        assert_eq!(height("symbol-note-1".into()), Some(symbols::note_height()));
        for i in 0..3 {
            assert_eq!(height(format!("file-group-{i}")), Some(size::FILE_ROW_H), "file {i}");
            for (n, c) in file_symbols(s, i).iter().enumerate() {
                let want = symbols::Shape::of(c, s.changes[i].status == crate::model::Status::Added).height();
                assert_eq!(height(format!("symbol-{i}-{n}")), Some(want), "symbol {i} {n}");
            }
        }
        for (i, step) in s.activity.iter().flat_map(|a| &a.steps).enumerate() {
            assert_eq!(rt.presented(&format!("step-{i}")).map(|p| p.0[3]), Some(step_height(step)), "step {i}");
        }
    }

    #[test]
    fn a_long_timeline_builds_a_window_and_follows_new_steps() {
        let mut rt = long_lists(1, 300, false);
        let key = |i: usize| format!("step-{i}");
        let rows = built(&rt, 300, key);
        assert!(rows.last() == Some(&299) && rows.len() < 100, "opens on the newest step; built {}", rows.len());
        let bottom = rt.find("step-299").map(|p| p.1);
        rt.state.show_activity(timeline(303));
        rt.invalidate();
        settle(&mut rt);
        assert!(rt.find("step-302").map(|p| p.1).zip(bottom).is_some_and(|(now, was)| (now - was).abs() < 13.0), "still at the bottom");
        // Scrolled up, it stays where the reader is.
        let (x, y) = rt.find("step-302").expect("the newest row");
        rt.wheel(x, y, 1_000_000.0);
        settle(&mut rt);
        let first = rt.find("step-0");
        assert!(first.is_some());
        rt.state.show_activity(timeline(305));
        rt.invalidate();
        settle(&mut rt);
        assert_eq!(rt.find("step-0"), first);
    }

    #[test]
    fn a_file_with_thousands_of_symbols_builds_only_those_in_view() {
        let mut rt = long_lists(2, 1, true);
        let n = 3000;
        let body: String = (0..n).map(|i| format!("+pub fn f_{i}() {{}}\n")).collect();
        let change = Change { file: "src/big.rs".into(), patch: format!("@@ -0,0 +1,{n} @@\n{body}").into(), additions: n, deletions: 0, status: crate::model::Status::Added, truncated: false };
        rt.state.show_changes(rt.state.diff_key().expect("a turn"), vec![change]);
        rt.invalidate();
        settle(&mut rt);
        let key = |i: usize| format!("symbol-0-{i}");
        let rows = built(&rt, n as usize, key);
        assert!(rows.first() == Some(&0) && rows.len() < 100, "built {}", rows.len());
        let (x, y) = rt.find(&key(3)).expect("a row");
        rt.wheel(x, y, -1_000_000.0);
        settle(&mut rt);
        let rows = built(&rt, n as usize, key);
        assert!(rows.last() == Some(&(n as usize - 1)) && rows.len() < 100, "built {}", rows.len());
        click(&mut rt, &key(n as usize - 1));
        assert_eq!(rt.state.current_line().map(|(_, at)| at.line), Some(n));
        // Its file's row is thousands of rows up: the pressed row wins.
        assert!(rt.find(&key(n as usize - 1)).is_some() && rt.presented("files").zip(rt.presented(&key(n as usize - 1))).is_some_and(|(pane, row)| row.0[1] >= pane.0[1] && row.0[1] + row.0[3] <= pane.0[1] + pane.0[3] + 0.5));
    }

    /// Tab reaches symbol rows that weren't built when it started.
    #[test]
    fn tab_walks_past_the_built_rows() {
        let mut rt = long_lists(200, 1, true);
        assert!(rt.find("symbol-60-0").is_none());
        let press = |key: rune::Key| rune::KeyEvent { key, mods: rune::Mods::default() };
        for _ in 0..150 {
            rt.key(press(rune::Key::Tab));
            rt.frame(FRAME);
        }
        settle(&mut rt);
        rt.key(press(rune::Key::Enter));
        settle(&mut rt);
        assert!(rt.state.current_line().is_some_and(|(file, _)| file > 60), "pressed {:?}", rt.state.current_line());
    }

    fn press(rt: &mut rune::Runtime<State>, key: rune::Key) {
        rt.key(rune::KeyEvent { key, mods: rune::Mods::default() });
        settle(rt);
    }

    fn type_key(rt: &mut rune::Runtime<State>, key: &str) {
        press(rt, rune::Key::Text(key.into()));
    }

    /// The label of the control with keyboard focus, which is what a screen reader says.
    fn focused_label(rt: &rune::Runtime<State>) -> Option<String> {
        let tree = rt.accessibility_tree();
        tree.nodes.iter().find(|(id, _)| *id == tree.focus).and_then(|(_, n)| n.label().map(str::to_owned))
    }

    fn tab_stops(rt: &mut rune::Runtime<State>) -> Vec<String> {
        (0..120).filter_map(|_| {
            press(rt, rune::Key::Tab);
            focused_label(rt)
        }).collect()
    }

    fn labels(rt: &rune::Runtime<State>) -> Vec<(String, Option<rune::a11y::Toggled>)> {
        rt.accessibility_tree().nodes.iter().filter_map(|(_, n)| Some((n.label()?.to_owned(), n.toggled()))).collect()
    }

    #[test]
    fn tab_reaches_file_rows_turn_rows_and_folded_lines() {
        let mut rt = long_lists(3, 1, false);
        rt.on_key = Some(|s, ev, tx| s.on_key(ev, tx));
        let stops = tab_stops(&mut rt);
        assert!(stops.iter().any(|k| k.starts_with("src/f1.rs,")), "{stops:?}");

        let mut s = State::new(crate::viewed::Viewed::in_memory());
        crate::fixture::linked(&mut s);
        let mut rt = laid_out(s);
        settle(&mut rt);
        rt.on_key = Some(|s, ev, tx| s.on_key(ev, tx));
        type_key(&mut rt, "t");
        let turn = format!("Turn 1: {}", rt.state.turns[0].prompt);
        let stops = tab_stops(&mut rt);
        assert!(stops.contains(&turn), "{stops:?}");

        // A folded bar opens from the keyboard.
        press(&mut rt, rune::Key::Escape);
        let bar = "Show 5 unchanged lines";
        assert!((0..120).any(|_| {
            press(&mut rt, rune::Key::Tab);
            focused_label(&rt).as_deref() == Some(bar)
        }));
        press(&mut rt, rune::Key::Enter);
        assert!(!labels(&rt).iter().any(|l| l.0 == bar));
    }

    #[test]
    fn viewed_files_and_the_selected_turn_are_spoken() {
        let mut rt = long_lists(3, 1, false);
        rt.state.mark_viewed_quietly(1);
        rt.invalidate();
        settle(&mut rt);
        let files: Vec<_> = labels(&rt).into_iter().map(|l| l.0).filter(|l| l.starts_with("src/f")).collect();
        assert!(files.contains(&"src/f0.rs, Modified, 1 added, 1 removed".to_owned()));
        assert!(files.contains(&"src/f1.rs, Modified, 1 added, 1 removed, viewed".to_owned()));
        click(&mut rt, "turn-picker-button");
        let turns: Vec<_> = labels(&rt).into_iter().filter(|l| l.0.starts_with("Turn ")).collect();
        assert!(turns.iter().any(|l| l.1 == Some(rune::a11y::Toggled::True)), "{turns:?}");
    }

    /// The whole file row is inside the Changes pane.
    fn listed(rt: &rune::Runtime<State>, i: usize) -> bool {
        let rect = |key: &str| rt.presented(key).map(|p| p.0);
        rect(&file_key(i)).zip(rect("files")).is_some_and(|([_, y, _, h], [_, top, _, height])| {
            y >= top && y + h <= top + height + 0.5
        })
    }

    #[test]
    fn moving_between_files_keeps_the_current_row_in_view() {
        for outline in [false, true] {
            let mut rt = long_lists(100, 1, outline);
            rt.on_key = Some(|s, ev, tx| s.on_key(ev, tx));
            for i in 1..40 {
                type_key(&mut rt, "j");
                assert!(rt.state.current_file() == i && listed(&rt, i), "outline {outline}: j to {i}");
            }
            for i in (30..39).rev() {
                type_key(&mut rt, "k");
                assert!(listed(&rt, i), "outline {outline}: k to {i}");
            }
            // Past the built rows, as when `v` skips a long run of viewed files.
            rt.update(|s, tx| s.go_to_file(90, tx));
            settle(&mut rt);
            assert!(listed(&rt, 90), "outline {outline}: an unbuilt row");
            type_key(&mut rt, "v");
            assert!(rt.state.current_file() == 91 && listed(&rt, 91), "outline {outline}: v");
        }
    }

    /// A file of `n` numbered lines with `added` lines inserted after the given ones, as OpenCode
    /// sends it: one patch with the whole text.
    fn edited(file: &str, n: u32, added: &[(u32, &str)]) -> Change {
        let mut body = String::new();
        for line in 1..=n {
            body.push_str(&format!(" line {line}\n"));
            for (_, text) in added.iter().filter(|(after, _)| *after == line) {
                body.push_str(&format!("+{text}\n"));
            }
        }
        let new = n + added.len() as u32;
        let patch = format!("--- a/{file}\n+++ b/{file}\n@@ -1,{n} +1,{new} @@\n{body}");
        Change { file: file.into(), patch: patch.into(), additions: added.len() as u32, deletions: 0, status: crate::model::Status::Modified, truncated: false }
    }

    /// The old-side number of each line on screen.
    fn on_screen(rt: &rune::Runtime<State>) -> Vec<Option<u32>> {
        rt.state.diff.visible_rows().map(|r| rt.state.diff.row_meta(r).and_then(|m| m.old_line)).collect()
    }

    #[test]
    fn a_live_refresh_keeps_the_readers_place() {
        use rune_kit::diff::{Expand, LineRange, LineRef, Side};
        let changes = |added: &[(u32, &str)], other: &str| {
            vec![edited("a.rs", 400, added), edited("b.rs", 40, &[(20, other)])]
        };
        let first: &[(u32, &str)] = &[(20, "one"), (200, "two"), (380, "three")];
        let mut s = demo();
        s.show_changes(s.diff_key().unwrap(), changes(first, "x"));
        let mut rt = rune::Runtime::new(s, view, (1360.0, 860.0), rune::Env { system_dark: false, scale: 1.0 });
        settle(&mut rt);
        // As the app does it: the new diff is drawn, then the next frames poll.
        let refresh = |rt: &mut rune::Runtime<State>, changes: Vec<Change>| {
            rt.poll = None;
            rt.update(|s, tx| s.refresh_changes(changes, tx));
            rt.frame(FRAME);
            rt.poll = Some(|s, _, tx| s.poll(tx));
            settle(rt);
        };
        // Open twenty lines of the range between the first two changes, read down there, and
        // select two lines.
        let line = |n| LineRef::new(Side::Old, n);
        rt.update(|s, _| s.diff.expand(0, 1, Expand::Down));
        settle(&mut rt);
        rt.update(|s, tx| s.diff.scroll_to_line(0, line(36), tx));
        settle(&mut rt);
        rt.update(|s, _| s.diff.set_selection(Some(LineRange { file: 0, start: line(37), end: line(38) })));
        settle(&mut rt);
        let (before, hidden) = (on_screen(&rt), rt.state.hidden_lines(0));
        assert!(before.contains(&Some(36)), "{before:?}");

        // Another file changes, then lines are added above, then again with no frame drawn between.
        let more: &[(u32, &str)] = &[(5, "zero"), (20, "one"), (200, "two"), (380, "three")];
        for (added, other) in [(first, "y"), (more, "y"), (more, "z")] {
            refresh(&mut rt, changes(added, other));
            assert_eq!(on_screen(&rt), before, "{other}");
            let selected = rt.state.diff.selection().map(|r| (r.file, r.start, r.end));
            assert_eq!(selected, Some((0, line(37), line(38))));
            assert_eq!(rt.state.current_file(), 0);
        }
        // The new change at the top folds more of the file; what was opened is still open.
        assert!(rt.state.diff.row_of_line(0, Side::Old, 40).is_some());
        assert!(rt.state.hidden_lines(0) <= hidden, "{} {hidden}", rt.state.hidden_lines(0));

        // The diff and the activity can both replace the files before the next frame.
        let newer: &[(u32, &str)] = &[(3, "early"), (5, "zero"), (20, "one"), (200, "two"), (380, "three")];
        rt.poll = None;
        rt.update(|s, tx| {
            s.refresh_changes(changes(newer, "z"), tx);
            s.refresh_changes(changes(newer, "w"), tx);
        });
        rt.frame(FRAME);
        rt.poll = Some(|s, _, tx| s.poll(tx));
        settle(&mut rt);
        assert_eq!(on_screen(&rt), before);

        // The line itself is gone: back to the header.
        refresh(&mut rt, vec![edited("a.rs", 10, &[(5, "short")]), edited("b.rs", 40, &[(20, "z")])]);
        assert_eq!(rt.state.diff.visible_rows().start, 0);
    }

    /// Undoing the middle of three edits merges the folded ranges on both sides of it.
    #[test]
    fn a_line_in_a_merged_range_stays_under_the_reader() {
        use rune_kit::diff::{Expand, LineRef, Side};
        let changes = |middle: bool, other: &str| {
            let added: &[(u32, &str)] = if middle { &[(20, "one"), (1500, "two"), (2980, "three")] } else { &[(20, "one"), (2980, "three")] };
            let more: Vec<(u32, &str)> = (1..60).map(|i| (i, other)).collect();
            vec![edited("a.rs", 3000, added), edited("b.rs", 60, &more)]
        };
        // Twenty lines after the middle change (read there), then the lines of that change itself.
        for (opened, at) in [(true, 1510), (false, 1499)] {
            let mut s = demo();
            s.show_changes(s.diff_key().unwrap(), changes(true, "x"));
            let mut rt = rune::Runtime::new(s, view, (1360.0, 860.0), rune::Env { system_dark: false, scale: 1.0 });
            rt.poll = Some(|s, _, tx| s.poll(tx));
            settle(&mut rt);
            if opened {
                rt.update(|s, _| s.diff.expand(0, 2, Expand::Down));
                settle(&mut rt);
            }
            rt.update(|s, tx| s.diff.scroll_to_line(0, LineRef::new(Side::Old, at), tx));
            settle(&mut rt);
            let row = |rt: &rune::Runtime<State>| on_screen(rt).iter().position(|&l| l == Some(at));
            let before = row(&rt);
            assert!(before.is_some(), "{at}");
            // The second changes no line numbers in the file being read.
            for other in ["x", "y"] {
                rt.update(|s, tx| s.refresh_changes(changes(false, other), tx));
                settle(&mut rt);
                // Within a row: the fold bar that was above it is gone.
                assert!(row(&rt).zip(before).is_some_and(|(a, b)| a.abs_diff(b) <= 1), "{at} {other} {:?} {before:?}", row(&rt));
            }
        }
    }

    #[test]
    fn a_whole_range_opened_stays_open() {
        use rune_kit::diff::Expand;
        let changes = |other: &str| vec![edited("a.rs", 3000, &[(20, "one"), (1500, "two")]), edited("b.rs", 9, &[(3, other)])];
        let mut s = demo();
        s.show_changes(s.diff_key().unwrap(), changes("x"));
        let mut rt = rune::Runtime::new(s, view, (1360.0, 860.0), rune::Env { system_dark: false, scale: 1.0 });
        rt.poll = Some(|s, _, tx| s.poll(tx));
        settle(&mut rt);
        rt.update(|s, _| s.diff.expand(0, 1, Expand::All));
        settle(&mut rt);
        let rows = rt.state.diff.row_count();
        rt.update(|s, tx| s.refresh_changes(changes("y"), tx));
        settle(&mut rt);
        assert_eq!((rt.state.diff.row_count(), rt.state.diff.hidden(0, 1)), (rows, Some(0)));
    }

    /// Edits below the view change how many rows there are, but none on screen.
    #[test]
    fn edits_below_the_view_one_after_another_keep_the_readers_place() {
        use rune_kit::diff::{LineRef, Side};
        let changes = |below: u32| {
            let a: Vec<(u32, &str)> = (1..8).map(|i| (i * 40, "a")).collect();
            let b: Vec<(u32, &str)> = (1..below).map(|i| (i, "b")).collect();
            vec![edited("a.rs", 400, &a), edited("b.rs", 40, &b)]
        };
        let mut s = demo();
        s.show_changes(s.diff_key().unwrap(), changes(6));
        let mut rt = rune::Runtime::new(s, view, (1360.0, 860.0), rune::Env { system_dark: false, scale: 1.0 });
        settle(&mut rt);
        rt.update(|s, tx| s.diff.scroll_to_line(0, LineRef::new(Side::Old, 80), tx));
        settle(&mut rt);
        let before = on_screen(&rt);
        assert!(!before.is_empty());
        // The last adds a file at the very end, the only way the rows before it all stay.
        let mut added = changes(7);
        added.push(edited("c.rs", 9, &[(3, "c")]));
        for (step, list) in [changes(8), changes(10), changes(7), added, changes(7)].into_iter().enumerate() {
            rt.poll = None;
            rt.update(|s, tx| s.refresh_changes(list, tx));
            rt.frame(FRAME);
            rt.poll = Some(|s, _, tx| s.poll(tx));
            settle(&mut rt);
            assert_eq!(on_screen(&rt), before, "{step}");
        }
    }

    #[test]
    fn an_open_session_menu_takes_the_review_keys() {
        for (picker, opener, second) in [
            (Picker::Project, "project-picker-button", "ses_demo4"),
            (Picker::Session, "session-picker-button", "ses_demo2"),
        ] {
            let mut rt = long_lists(3, 1, false);
            rt.on_key = Some(|s, ev, tx| s.on_key(ev, tx));
            click(&mut rt, opener);
            assert_eq!(rt.state.picker, Some(picker));
            let (source, session) = (rt.state.source, rt.state.session.clone());
            for key in ["v", "j", "a", "m", "b"] {
                type_key(&mut rt, key);
            }
            // The menu opens on its first row; Down, Down, Up ends on the second.
            for key in [rune::Key::Down, rune::Key::Down, rune::Key::Up] {
                press(&mut rt, key);
            }
            assert_eq!((rt.state.source, rt.state.current_file(), rt.state.viewed_count()), (source, 0, 0));
            assert_eq!((rt.state.picker, rt.state.sidebar_hidden), (Some(picker), false));
            assert_eq!(rt.state.session, session);
            press(&mut rt, rune::Key::Enter);
            assert_eq!(rt.state.picker, None, "{picker:?}: Enter picks");
            assert_eq!(rt.state.session.as_deref(), Some(second));
        }
    }

    #[test]
    fn tab_stays_in_an_open_session_menu() {
        let shift_tab = |rt: &mut rune::Runtime<State>, shift: bool| {
            rt.key(rune::KeyEvent { key: rune::Key::Tab, mods: rune::Mods { shift, ..rune::Mods::default() } });
            settle(rt);
        };
        for opener in ["project-picker-button", "session-picker-button"] {
            for shift in [false, true] {
                for presses in 1..8 {
                    let mut rt = long_lists(3, 1, false);
                    rt.on_key = Some(|s, ev, tx| s.on_key(ev, tx));
                    click(&mut rt, opener);
                    let source = rt.state.source;
                    for _ in 0..presses {
                        shift_tab(&mut rt, shift);
                    }
                    press(&mut rt, rune::Key::Enter);
                    // Enter picked a row of the menu, so it closed; nothing behind it was pressed.
                    assert_eq!(rt.state.picker, None, "{opener}, shift {shift}, {presses} tabs");
                    // Another session opens on its uncommitted changes; a turn step would be neither.
                    assert!(!rt.state.sidebar_hidden);
                    assert!(rt.state.source == source || rt.state.source == Source::Working);
                }
            }
        }
        let mut rt = long_lists(3, 1, false);
        rt.on_key = Some(|s, ev, tx| s.on_key(ev, tx));
        click(&mut rt, "session-picker-button");
        press(&mut rt, rune::Key::Escape);
        assert_eq!(rt.state.picker, None);
    }

    #[test]
    fn hunk_steps_and_a_reopened_list_keep_the_current_row_in_view() {
        let mut rt = long_lists(100, 1, false);
        rt.on_key = Some(|s, ev, tx| s.on_key(ev, tx));
        for (key, end) in [("n", 39), ("p", 10)] {
            for _ in 0..100 {
                if rt.state.current_file() == end {
                    break;
                }
                type_key(&mut rt, key);
                let at = rt.state.current_file();
                assert!(listed(&rt, at), "{key}: at {at}");
            }
            assert_eq!(rt.state.current_file(), end, "{key}");
        }
        for reopen in ["b", "m"] {
            type_key(&mut rt, "b");
            for _ in 0..30 {
                type_key(&mut rt, "j");
            }
            if reopen == "m" {
                // Opening the Map and closing it brings the list back too.
                type_key(&mut rt, "m");
            }
            type_key(&mut rt, reopen);
            let at = rt.state.current_file();
            assert!(!rt.state.sidebar_hidden && listed(&rt, at), "reopened with {reopen} at {at}");
        }
    }

    #[test]
    fn arrows_walk_a_long_chat_picker_past_the_built_rows() {
        let mut s = demo();
        let first = s.selected().unwrap().clone();
        s.sessions = (0..10_000).map(|i| crate::model::Session { id: format!("ses_{i}"), ..first.clone() }).collect();
        s.session = Some("ses_0".into());
        let mut rt = laid_out(s);
        rt.on_key = Some(|s, ev, tx| s.on_key(ev, tx));
        click(&mut rt, "session-picker-button");
        for _ in 0..100 {
            press(&mut rt, rune::Key::Down);
        }
        press(&mut rt, rune::Key::Enter);
        assert_eq!(rt.state.session.as_deref(), Some("ses_100"));
    }
}
