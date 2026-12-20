//! The sessions sidebar: projects (folders) that fold, rows in two densities, and drag to reorder
//! projects and the sessions within a project. Order, folds and density live in memory and
//! survive live refreshes: new projects and sessions appear on top, the rest keep their place.

use std::collections::{HashMap, HashSet};

use rune::{DragPayload, PayloadHover, PointerEvent};

use super::*;
use crate::model::Session;

const ROOMY_ROW_H: f32 = 30.0;
const COMPACT_ROW_H: f32 = 24.0;

#[derive(Default)]
pub struct Sidebar {
    /// The pane is hidden (the app shows a restore button).
    pub hidden: bool,
    /// 24 pt rows instead of 30 pt.
    pub compact: bool,
    /// Folders whose sessions are folded away.
    collapsed: HashSet<String>,
    /// Folder order the user set by dragging; empty until the first move.
    folder_order: Vec<String>,
    /// Per folder, the session order the user set by dragging.
    session_order: HashMap<String, Vec<String>>,
    /// Where a drop would land: the target row's key, and whether it goes before it.
    drop_hint: Option<(String, bool)>,
}

/// A session being dragged; it only drops among sessions of the same folder.
struct SessionDrag {
    id: String,
    folder: String,
}

/// A project (folder) being dragged.
struct FolderDrag(String);

/// `present` in the user's order: items the user hasn't placed (new ones) first, in server
/// order, then placed ones in their saved order. Placed items that went away are skipped.
fn arrange<'a>(present: Vec<&'a str>, saved: Option<&Vec<String>>) -> Vec<&'a str> {
    let Some(saved) = saved.filter(|s| !s.is_empty()) else { return present };
    let mut out: Vec<&str> = present.iter().copied().filter(|p| !saved.iter().any(|s| s == p)).collect();
    out.extend(saved.iter().filter_map(|s| present.iter().copied().find(|p| p == s)));
    out
}

/// Moves `id` next to `target` within `current` and saves the result as the order.
fn place(order: &mut Vec<String>, current: &[&str], id: &str, target: &str, before: bool) -> bool {
    if id == target || !current.contains(&id) || !current.contains(&target) {
        return false;
    }
    let mut next: Vec<String> = current.iter().filter(|c| **c != id).map(|c| (*c).to_owned()).collect();
    let Some(at) = next.iter().position(|c| c == target) else { return false };
    next.insert(if before { at } else { at + 1 }, id.to_owned());
    *order = next;
    true
}

impl Sidebar {
    /// Folders in display order.
    pub fn folders<'a>(&self, sessions: &'a [Session]) -> Vec<&'a str> {
        let mut present: Vec<&str> = Vec::new();
        for s in sessions {
            if !present.contains(&s.directory.as_str()) {
                present.push(&s.directory);
            }
        }
        arrange(present, Some(&self.folder_order))
    }

    /// `folder`'s sessions in display order.
    pub fn in_folder<'a>(&self, sessions: &'a [Session], folder: &str) -> Vec<&'a Session> {
        let present: Vec<&str> = sessions.iter().filter(|s| s.directory == folder).map(|s| s.id.as_str()).collect();
        arrange(present, self.session_order.get(folder))
            .into_iter()
            .filter_map(|id| sessions.iter().find(|s| s.id == id))
            .collect()
    }

    pub fn expand(&mut self, folder: &str) {
        self.collapsed.remove(folder);
    }

    pub fn is_collapsed(&self, folder: &str) -> bool {
        self.collapsed.contains(folder)
    }

    pub fn toggle_folder(&mut self, folder: &str) {
        if !self.collapsed.remove(folder) {
            self.collapsed.insert(folder.to_owned());
        }
    }

    /// Moves session `id` before or after `target`; both must be in the same folder.
    pub fn move_session(&mut self, sessions: &[Session], id: &str, target: &str, before: bool) -> bool {
        let folder = |id: &str| sessions.iter().find(|s| s.id == id).map(|s| s.directory.clone());
        let (Some(from), Some(to)) = (folder(id), folder(target)) else { return false };
        if from != to {
            return false;
        }
        let current: Vec<&str> = self.in_folder(sessions, &from).iter().map(|s| s.id.as_str()).collect();
        let mut order = self.session_order.get(&from).cloned().unwrap_or_default();
        let moved = place(&mut order, &current, id, target, before);
        if moved {
            self.session_order.insert(from, order);
        }
        moved
    }

    /// Moves project `folder` before or after `target`.
    pub fn move_folder(&mut self, sessions: &[Session], folder: &str, target: &str, before: bool) -> bool {
        let current = self.folders(sessions);
        place(&mut self.folder_order, &current, folder, target, before)
    }

    fn row_h(&self) -> f32 {
        if self.compact { COMPACT_ROW_H } else { ROOMY_ROW_H }
    }

    fn hint_for(&self, key: &str) -> Option<bool> {
        self.drop_hint.as_ref().filter(|(k, _)| k == key).map(|(_, before)| *before)
    }
}

/// Tracks where a drag would drop over the row keyed `key`.
fn hover_hint(sidebar: &mut Sidebar, key: &str, hover: &PayloadHover) {
    if hover.left() {
        if sidebar.hint_for(key).is_some() {
            sidebar.drop_hint = None;
        }
        return;
    }
    let before = hover.point().is_none_or(|p| p.y < p.h / 2.0);
    sidebar.drop_hint = Some((key.to_owned(), before));
}

fn before_point(p: &PointerEvent) -> bool {
    p.y < p.h / 2.0
}

/// A 2 pt accent line along the top or bottom edge, where the drop lands.
fn drop_line(t: &Tokens, h: f32, before: bool) -> El {
    el().absolute(0.0, if before { 0.0 } else { h - 2.0 }).w_full().h(2.0).radius(1.0).fill(t.accent)
}

/// Six dots: the row can be dragged.
fn grip(t: &Tokens) -> El {
    let dots = || row().gap(2.0).child(el().size(2.0, 2.0).radius(1.0).fill(t.text3)).child(el().size(2.0, 2.0).radius(1.0).fill(t.text3));
    el().size(12.0, 16.0).center().child(col().gap(2.0).child(dots()).child(dots()).child(dots()))
}

fn busy_mark(t: &Tokens) -> El {
    el().size(12.0, 12.0)
        .center()
        .radius(6.0)
        .border(1.5, t.accent)
        .child(el().size(6.0, 6.0).radius(3.0).fill(t.accent).cycle(PULSE))
        .help("Agent working")
}

fn density_button(s: &State, k: &Kit, t: &Tokens) -> El {
    let (words, tip) = if s.sidebar.compact { ("Roomy", "Show roomy rows") } else { ("Compact", "Show compact rows") };
    row()
        .key("sidebar-density")
        .role("button")
        .label(tip.to_owned())
        .help(tip.to_owned())
        .focusable(true)
        .no_window_drag()
        .h(24.0)
        .px(8.0)
        .gap(6.0)
        .items_center()
        .radius(6.0)
        .fill(t.raised)
        .hover_fill(t.hover)
        .child(icon(&ic::BULLET_LIST, 14.0).color(t.text2))
        .child(text(words).font(k.ty.small_medium).color(t.text))
        .on_press(|s: &mut State| s.sidebar.compact = !s.sidebar.compact)
}

fn folder_header(s: &State, k: &Kit, t: &Tokens, folder: &str, sessions: &[&Session]) -> El {
    let collapsed = s.sidebar.is_collapsed(folder);
    let key = format!("folder-{folder}");
    let h = if s.sidebar.compact { size::GROUP_H } else { size::ROW_H };
    let mut header = row()
        .key(key.clone())
        .role("button")
        .focusable(true)
        .label(format!("{}, {} sessions", folder_name(folder), sessions.len()))
        .help(folder.to_owned())
        .w_full()
        .h(h)
        .pl(4.0)
        .pr(8.0)
        .gap(4.0)
        .items_center()
        .radius(4.0)
        .hover_fill(t.hover)
        .child(el().size(16.0, 16.0).center().child(icon(if collapsed { &ic::CHEVRON_RIGHT } else { &ic::CHEVRON_DOWN }, 12.0).color(t.text3)))
        .child(text(folder_name(folder).to_owned()).font(k.ty.small_medium).color(t.text2).grow(1.0).shrink().max_lines(1));
    if collapsed && sessions.iter().any(|x| x.busy) {
        header = header.child(el().size(6.0, 6.0).radius(3.0).fill(t.accent).cycle(PULSE).help("Agent working"));
    }
    header = header.child(tabular(text(sessions.len().to_string()).font(k.ty.small).color(t.text3)));
    if let Some(before) = s.sidebar.hint_for(&key) {
        header = header.child(drop_line(t, h, before));
    }
    let toggle = folder.to_owned();
    let drag = folder.to_owned();
    let (hover_key, drop_target) = (key, folder.to_owned());
    header
        .on_press(move |s: &mut State| s.sidebar.toggle_folder(&toggle))
        .drag_payload(FolderDrag(drag))
        .on_payload_drag_end(|s: &mut State, _, _: &mut Tx| s.sidebar.drop_hint = None)
        .accepts_payload(|_: &State, p: &DragPayload| p.is::<FolderDrag>())
        .on_payload_hover(move |s: &mut State, hover: &PayloadHover, _: &mut Tx| hover_hint(&mut s.sidebar, &hover_key, hover))
        .on_payload_drop_as(move |s: &mut State, d: &FolderDrag, p: PointerEvent, tx: &mut Tx| {
            s.sidebar.move_folder(&s.sessions, &d.0, &drop_target, before_point(&p));
            s.sidebar.drop_hint = None;
            tx.instant();
        })
}

fn session_row(s: &State, k: &Kit, t: &Tokens, session: &Session) -> El {
    let selected = s.session.as_deref() == Some(session.id.as_str());
    let key = format!("ses-{}", session.id);
    let h = s.sidebar.row_h();
    // A running session shows the pulse where its time would be: it's happening now.
    let trailing = if session.busy { busy_mark(t) } else { tabular(text(ago(session.updated, s.now_ms)).font(k.ty.small).color(t.text3)) };
    let mut r = row()
        .key(key.clone())
        .role("button")
        .focusable(true)
        .label(session.title.clone())
        .help(session.title.clone())
        .w_full()
        .h(h)
        .pl(4.0)
        .pr(8.0)
        .gap(6.0)
        .items_center()
        .radius(4.0)
        .fill(if selected { t.hover } else { Color::TRANSPARENT })
        .hover_fill(t.hover)
        .child(grip(t))
        .child(
            text(session.title.clone())
                .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                .color(if selected || session.busy { t.text } else { t.text2 })
                .grow(1.0)
                .shrink()
                .max_lines(1),
        )
        .child(trailing);
    if let Some(before) = s.sidebar.hint_for(&key) {
        r = r.child(drop_line(t, h, before));
    }
    let id = session.id.clone();
    let payload = SessionDrag { id: session.id.clone(), folder: session.directory.clone() };
    let folder = session.directory.clone();
    let (hover_key, target) = (key, session.id.clone());
    r.on_press(move |s: &mut State| s.select_session(id.clone()))
        .drag_payload(payload)
        .on_payload_drag_end(|s: &mut State, _, _: &mut Tx| s.sidebar.drop_hint = None)
        .accepts_payload(move |_: &State, p: &DragPayload| p.downcast_ref::<SessionDrag>().is_some_and(|d| d.folder == folder))
        .on_payload_hover(move |s: &mut State, hover: &PayloadHover, _: &mut Tx| hover_hint(&mut s.sidebar, &hover_key, hover))
        .on_payload_drop_as(move |s: &mut State, d: &SessionDrag, p: PointerEvent, tx: &mut Tx| {
            s.sidebar.move_session(&s.sessions, &d.id, &target, before_point(&p));
            s.sidebar.drop_hint = None;
            tx.instant();
        })
}

pub(super) fn sessions_pane(s: &State, k: &Kit, t: &Tokens, under_lights: bool) -> El {
    let mut header = row()
        .key("sessions-header")
        .w_full()
        .h(size::TOOLBAR_H)
        .pl(12.0)
        .pr(8.0)
        .gap(8.0)
        .items_center();
    if matches!(s.conn, Conn::Down(_) | Conn::Searching) {
        header = header.child(text("Offline").font(k.ty.small_medium).color(t.danger).help("Can't reach OpenCode; retrying"));
    } else {
        header = header.child(text("Sessions").font(k.ty.ui_medium).color(t.text));
    }
    header = header.child(spacer()).child(density_button(s, k, t)).child(super::sidebar_button(k, t, false));

    let mut list = col().key("session-list").w_full().grow(1.0).shrink().px(4.0).pb(8.0).scroll(ScrollSpec { stick_bottom: false });
    if let Some(error) = &s.sessions_error {
        list = list.child(error_note(k, t, "Couldn't load sessions", error));
    }
    let gap = if s.sidebar.compact { 4.0 } else { 8.0 };
    for (i, folder) in s.sidebar.folders(&s.sessions).into_iter().enumerate() {
        let sessions = s.sidebar.in_folder(&s.sessions, folder);
        if i > 0 {
            list = list.child(el().h(gap));
        }
        list = list.child(folder_header(s, k, t, folder, &sessions));
        if s.sidebar.is_collapsed(folder) {
            continue;
        }
        for session in sessions {
            list = list.child(session_row(s, k, t, session));
        }
    }
    if s.sessions.is_empty() && s.sessions_error.is_none() && matches!(s.conn, Conn::Live(_)) {
        list = list.child(note(k, t, "No sessions yet"));
    }
    let mut pane = col().key("sessions-pane").w(size::NAV_W).h_full().fill(t.nav);
    if under_lights {
        // Room for the traffic lights, and somewhere to drag the window by.
        pane = pane.child(el().key("titlebar").w_full().h(size::TITLEBAR_H).window_drag());
    }
    pane.child(header).child(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, dir: &str) -> Session {
        Session { id: id.into(), title: id.into(), directory: dir.into(), workspace: None, updated: 0.0, busy: false }
    }

    fn ids(list: &[&Session]) -> Vec<String> {
        list.iter().map(|s| s.id.clone()).collect()
    }

    fn sample() -> Vec<Session> {
        vec![session("a1", "/a"), session("b1", "/b"), session("a2", "/a"), session("a3", "/a")]
    }

    #[test]
    fn server_order_until_moved() {
        let bar = Sidebar::default();
        let s = sample();
        assert_eq!(bar.folders(&s), vec!["/a", "/b"]);
        assert_eq!(ids(&bar.in_folder(&s, "/a")), ["a1", "a2", "a3"]);
    }

    #[test]
    fn session_moves_stick_and_new_sessions_go_on_top() {
        let mut bar = Sidebar::default();
        let mut s = sample();
        assert!(bar.move_session(&s, "a3", "a1", true));
        assert_eq!(ids(&bar.in_folder(&s, "/a")), ["a3", "a1", "a2"]);
        assert!(bar.move_session(&s, "a3", "a2", false));
        assert_eq!(ids(&bar.in_folder(&s, "/a")), ["a1", "a2", "a3"]);
        // A live refresh: new session first from the server, a2 gone.
        s = vec![session("a4", "/a"), session("a3", "/a"), session("a1", "/a"), session("b1", "/b")];
        assert_eq!(ids(&bar.in_folder(&s, "/a")), ["a4", "a1", "a3"]);
    }

    #[test]
    fn sessions_stay_in_their_project() {
        let mut bar = Sidebar::default();
        let s = sample();
        assert!(!bar.move_session(&s, "a1", "b1", true));
        assert!(!bar.move_session(&s, "a1", "a1", true));
        assert_eq!(ids(&bar.in_folder(&s, "/a")), ["a1", "a2", "a3"]);
    }

    #[test]
    fn projects_reorder_and_fold() {
        let mut bar = Sidebar::default();
        let mut s = sample();
        assert!(bar.move_folder(&s, "/b", "/a", true));
        assert_eq!(bar.folders(&s), vec!["/b", "/a"]);
        s.insert(0, session("c1", "/c"));
        assert_eq!(bar.folders(&s), vec!["/c", "/b", "/a"]);
        bar.toggle_folder("/a");
        assert!(bar.is_collapsed("/a"));
        bar.expand("/a");
        assert!(!bar.is_collapsed("/a"));
    }
}
