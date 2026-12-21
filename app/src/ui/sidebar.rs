//! The sessions sidebar: projects (folders) that fold and rows in two densities. It mirrors
//! OpenCode's order: sessions as the server lists them, projects in order of first appearance.
//! Folds and density live in memory and survive live refreshes.

use std::collections::HashSet;

use super::*;
use crate::model::Session;

const ROOMY_ROW_H: f32 = 30.0;
const COMPACT_ROW_H: f32 = 24.0;

pub struct Sidebar {
    /// The pane is hidden (the app shows a restore button); hidden by default.
    pub hidden: bool,
    /// 24 pt rows instead of 30 pt.
    pub compact: bool,
    /// Folders whose sessions are folded away.
    collapsed: HashSet<String>,
}

impl Default for Sidebar {
    fn default() -> Self {
        Sidebar { hidden: true, compact: false, collapsed: HashSet::new() }
    }
}

impl Sidebar {
    /// Folders in display order: order of first appearance in the server's list.
    pub fn folders<'a>(&self, sessions: &'a [Session]) -> Vec<&'a str> {
        let mut out: Vec<&str> = Vec::new();
        for s in sessions {
            if !out.contains(&s.directory.as_str()) {
                out.push(&s.directory);
            }
        }
        out
    }

    /// `folder`'s sessions in server order.
    pub fn in_folder<'a>(&self, sessions: &'a [Session], folder: &str) -> Vec<&'a Session> {
        sessions.iter().filter(|s| s.directory == folder).collect()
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

    fn row_h(&self) -> f32 {
        if self.compact { COMPACT_ROW_H } else { ROOMY_ROW_H }
    }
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
    let h = if s.sidebar.compact { size::GROUP_H } else { size::ROW_H };
    let mut header = row()
        .key(format!("folder-{folder}"))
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
    let toggle = folder.to_owned();
    header.on_press(move |s: &mut State| s.sidebar.toggle_folder(&toggle))
}

fn session_row(s: &State, k: &Kit, t: &Tokens, session: &Session) -> El {
    let selected = s.session.as_deref() == Some(session.id.as_str());
    let h = s.sidebar.row_h();
    let id = session.id.clone();
    // A running session shows the pulse where its time would be: it's happening now.
    let trailing = if session.busy { busy_mark(t) } else { tabular(text(ago(session.updated, s.now_ms)).font(k.ty.small).color(t.text3)) };
    row()
        .key(format!("ses-{}", session.id))
        .role("button")
        .focusable(true)
        .label(session.title.clone())
        .help(session.title.clone())
        .w_full()
        .h(h)
        // Titles line up under the project name, past the chevron.
        .pl(24.0)
        .pr(8.0)
        .gap(6.0)
        .items_center()
        .radius(4.0)
        .fill(if selected { t.hover } else { Color::TRANSPARENT })
        .hover_fill(t.hover)
        .child(
            text(session.title.clone())
                .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                .color(if selected || session.busy { t.text } else { t.text2 })
                .grow(1.0)
                .shrink()
                .max_lines(1),
        )
        .child(trailing)
        .on_press(move |s: &mut State| s.select_session(id.clone()))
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
    fn mirrors_server_order() {
        let bar = Sidebar::default();
        let mut s = sample();
        assert_eq!(bar.folders(&s), vec!["/a", "/b"]);
        assert_eq!(ids(&bar.in_folder(&s, "/a")), ["a1", "a2", "a3"]);
        // A live refresh: whatever order the server sends is the order shown.
        s = vec![session("c1", "/c"), session("a3", "/a"), session("b1", "/b"), session("a1", "/a")];
        assert_eq!(bar.folders(&s), vec!["/c", "/a", "/b"]);
        assert_eq!(ids(&bar.in_folder(&s, "/a")), ["a3", "a1"]);
    }

    #[test]
    fn starts_hidden() {
        let bar = Sidebar::default();
        assert!(bar.hidden && !bar.compact);
    }

    #[test]
    fn projects_fold() {
        let mut bar = Sidebar::default();
        bar.toggle_folder("/a");
        assert!(bar.is_collapsed("/a"));
        bar.toggle_folder("/a");
        assert!(!bar.is_collapsed("/a"));
        bar.toggle_folder("/a");
        bar.expand("/a");
        assert!(!bar.is_collapsed("/a"));
    }
}
