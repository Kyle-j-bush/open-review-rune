//! What the app knows and how it reacts: connection, loads, live updates, selection and keys.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use rune::{Key, KeyEvent, Latest, Tx, Waker};
use rune_kit::diff::{DiffMode, DiffState, FileDiff, parse_folded};

use crate::client::{self, Endpoint, Event};
use crate::model::{self, Change, Session, Turn};
use crate::viewed::{self, Viewed};

/// Live event kinds the app listens for.
const EVENT_KINDS: &[&str] = &["session.created", "session.deleted", "session.status", "session.idle", "session.step.ended"];

/// Unchanged lines kept around each change; the rest fold into an expandable row.
const CONTEXT_LINES: u32 = 3;

/// The event stream reconnects this often, so a server that stalls silently is noticed.
const STREAM_LIFETIME: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq)]
pub enum Conn {
    /// Made-up data (scenes): looks connected, never makes requests.
    Demo,
    Searching,
    Live(Endpoint),
    Down(String),
}

/// What the diff shows: the folder's uncommitted changes, or turns `a..=b` (oldest-first indices).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Working,
    Turns(usize, usize),
}

impl Source {
    pub fn contains(self, turn: usize) -> bool {
        matches!(self, Source::Turns(a, b) if (a.min(b)..=a.max(b)).contains(&turn))
    }
}

/// Exactly which diff a request is for, so late answers for old selections are dropped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffKey {
    Working { session: String, directory: String },
    Turns { session: String, from: String, to: String },
}

impl DiffKey {
    /// Scope for viewed marks.
    fn scope(&self) -> String {
        match self {
            DiffKey::Working { directory, .. } => format!("git:{directory}"),
            DiffKey::Turns { session, .. } => session.clone(),
        }
    }
}

/// A diff ready to show: parsed and marked off the UI thread.
pub struct Loaded {
    pub changes: Vec<Change>,
    pub files: Vec<FileDiff>,
    pub marks: Vec<String>,
}

enum Live {
    Up(Endpoint),
    Down(String),
    Event(Event),
}

type Answer<T> = Result<T, String>;

/// Refreshes asked for by live events; each runs once the previous one has finished.
#[derive(Default)]
struct Dirty {
    sessions: bool,
    turns: bool,
    diff: bool,
}

pub struct State {
    pub conn: Conn,
    pub sessions: Vec<Session>,
    pub sessions_error: Option<String>,
    pub session: Option<String>,
    pub turns: Vec<Turn>,
    /// Which session `turns` belong to; differs from `session` while its turns load.
    pub turns_for: Option<String>,
    pub turns_error: Option<String>,
    pub source: Source,
    /// The fixed end of a Shift-extended range.
    pub anchor: usize,
    pub changes: Vec<Change>,
    /// Each change's viewed mark, computed once per load.
    marks: Vec<String>,
    pub changes_for: Option<DiffKey>,
    pub diff_loading: bool,
    pub diff_error: Option<String>,
    pub diff: DiffState,
    pub viewed: Viewed,
    /// The full key list is open.
    pub keys_open: bool,
    dirty: Dirty,
    sessions_job: Latest<Answer<Vec<Session>>>,
    turns_job: Latest<(String, Answer<Vec<Turn>>)>,
    diff_job: Latest<(DiffKey, Answer<Loaded>)>,
    live: Option<Receiver<Live>>,
}

impl State {
    pub fn new(viewed: Viewed) -> State {
        State {
            conn: Conn::Searching,
            sessions: Vec::new(),
            sessions_error: None,
            session: None,
            turns: Vec::new(),
            turns_for: None,
            turns_error: None,
            source: Source::Working,
            anchor: 0,
            changes: Vec::new(),
            marks: Vec::new(),
            changes_for: None,
            diff_loading: false,
            diff_error: None,
            diff: DiffState::new(Vec::new()),
            viewed,
            keys_open: false,
            dirty: Dirty::default(),
            sessions_job: Latest::default(),
            turns_job: Latest::default(),
            diff_job: Latest::default(),
            live: None,
        }
    }

    /// Hands background jobs the waker and starts watching for OpenCode.
    pub fn connect(&mut self, waker: Waker) {
        self.sessions_job.set_waker(waker.clone());
        self.turns_job.set_waker(waker.clone());
        self.diff_job.set_waker(waker.clone());
        let (tx, rx) = channel();
        self.live = Some(rx);
        spawn_watcher(tx, waker);
    }

    pub fn endpoint(&self) -> Option<&Endpoint> {
        match &self.conn {
            Conn::Live(ep) => Some(ep),
            _ => None,
        }
    }

    pub fn selected(&self) -> Option<&Session> {
        let id = self.session.as_deref()?;
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn turns_ready(&self) -> bool {
        self.turns_for.is_some() && self.turns_for == self.session
    }

    /// Uncommitted changes need the session's folder on this machine.
    pub fn working_available(&self) -> bool {
        self.selected().is_some_and(|s| s.workspace.is_none())
    }

    // ---- loading ----

    fn request_sessions(&mut self) {
        let Some(ep) = self.endpoint().cloned() else { return };
        self.dirty.sessions = false;
        self.sessions_job.request(ep, |ep| model::load_sessions(&ep));
    }

    fn request_turns(&mut self) {
        let (Some(ep), Some(id)) = (self.endpoint().cloned(), self.session.clone()) else { return };
        self.dirty.turns = false;
        self.turns_job.request((ep, id), |(ep, id)| {
            let turns = model::load_turns(&ep, &id);
            (id, turns)
        });
    }

    pub fn diff_key(&self) -> Option<DiffKey> {
        let session = self.selected()?;
        match self.source {
            Source::Working if self.working_available() => {
                Some(DiffKey::Working { session: session.id.clone(), directory: session.directory.clone() })
            }
            Source::Working => None,
            Source::Turns(a, b) if self.turns_ready() => {
                let (lo, hi) = (a.min(b), a.max(b));
                Some(DiffKey::Turns {
                    session: session.id.clone(),
                    from: self.turns.get(lo)?.id.clone(),
                    to: self.turns.get(hi)?.id.clone(),
                })
            }
            Source::Turns(..) => None,
        }
    }

    fn request_diff(&mut self) {
        self.dirty.diff = false;
        let (Some(ep), Some(key)) = (self.endpoint().cloned(), self.diff_key()) else {
            self.diff_loading = false;
            return;
        };
        self.diff_loading = true;
        self.diff_job.request((ep, key), |(ep, key)| {
            let changes = match &key {
                DiffKey::Working { directory, .. } => model::load_working_diff(&ep, directory),
                DiffKey::Turns { session, from, to } => model::load_turn_diff(&ep, session, from, to),
            };
            let loaded = changes.map(|changes| prepare(&key, changes));
            (key, loaded)
        });
    }

    /// Reloads everything (the `r` key, and each time the connection comes up).
    pub fn reload(&mut self) {
        self.dirty = Dirty { sessions: true, turns: true, diff: true };
    }

    /// Starts the refreshes events asked for, one at a time per kind.
    fn pump(&mut self) {
        if self.dirty.sessions && !self.sessions_job.is_busy() {
            self.request_sessions();
        }
        if self.dirty.turns && !self.turns_job.is_busy() {
            self.request_turns();
        }
        if self.dirty.diff && !self.diff_job.is_busy() {
            self.request_diff();
        }
    }

    // ---- selection ----

    pub fn select_session(&mut self, id: String) {
        if self.session.as_deref() == Some(id.as_str()) {
            return;
        }
        self.session = Some(id);
        self.turns.clear();
        self.turns_for = None;
        self.turns_error = None;
        self.source = Source::Working;
        self.clear_changes();
        self.request_turns();
    }

    fn clear_session(&mut self) {
        self.session = None;
        self.turns.clear();
        self.turns_for = None;
        self.turns_error = None;
        self.source = Source::Working;
        self.turns_job.cancel();
        self.clear_changes();
    }

    pub fn select_source(&mut self, source: Source) {
        if self.source == source {
            return;
        }
        self.source = source;
        self.clear_changes();
        self.request_diff();
    }

    /// Plain click picks one turn; Shift-click extends a turn range from its anchor.
    pub fn click_turn(&mut self, turn: usize, extend: bool) {
        let extending = extend && matches!(self.source, Source::Turns(..));
        let anchor = if extending { self.anchor } else { turn };
        self.select_source(Source::Turns(anchor, turn));
        self.anchor = anchor;
    }

    pub fn select_all_turns(&mut self) {
        if let Some(last) = self.turns.len().checked_sub(1) {
            self.select_source(Source::Turns(0, last));
            self.anchor = 0;
        }
    }

    /// Up/Down walk the turns list (shown newest first). Shift extends the range.
    fn step_turn(&mut self, newer: bool, extend: bool) {
        let Some(last) = self.turns.len().checked_sub(1) else { return };
        let Source::Turns(_, cursor) = self.source else {
            return self.click_turn(last, false);
        };
        let next = if newer { (cursor + 1).min(last) } else { cursor.saturating_sub(1) };
        self.click_turn(next, extend);
    }

    fn clear_changes(&mut self) {
        self.changes.clear();
        self.marks.clear();
        self.changes_for = None;
        self.diff_error = None;
        self.diff_loading = false;
        self.diff_job.cancel();
        let mode = self.diff.mode();
        self.diff = DiffState::new(Vec::new());
        self.diff.set_mode(mode);
    }

    // ---- viewed ----

    pub fn is_viewed(&self, file: usize) -> bool {
        self.marks.get(file).is_some_and(|m| self.viewed.contains(m))
    }

    pub fn viewed_count(&self) -> usize {
        self.marks.iter().filter(|m| self.viewed.contains(m)).count()
    }

    /// Flips a file's viewed mark, folds it away when viewed, and moves to the next unviewed file.
    pub fn toggle_viewed(&mut self, file: usize, tx: &mut Tx) {
        let Some(mark) = self.marks.get(file).cloned() else { return };
        let now = self.viewed.toggle(mark);
        self.diff.set_collapsed(file, now);
        if now {
            let count = self.changes.len();
            if let Some(next) = (1..count).map(|d| (file + d) % count).find(|&i| !self.is_viewed(i)) {
                self.diff.scroll_to_file(next, tx);
            }
        }
    }

    pub fn set_split(&mut self, split: bool) {
        self.diff.set_mode(if split { DiffMode::Split } else { DiffMode::Unified });
    }

    // ---- per frame ----

    /// Applies whatever arrived since the last frame. Returns whether anything changed.
    pub fn poll(&mut self, tx: &mut Tx) -> bool {
        let mut changed = self.drain_live();
        if let Some(answer) = self.sessions_job.take() {
            changed = true;
            self.apply_sessions(answer);
        }
        if let Some((id, answer)) = self.turns_job.take() {
            changed = true;
            self.apply_turns(&id, answer);
        }
        if let Some((key, answer)) = self.diff_job.take() {
            changed = true;
            self.apply_diff(key, answer, Some(tx));
        }
        self.pump();
        changed
    }

    fn drain_live(&mut self) -> bool {
        let Some(rx) = &self.live else { return false };
        let messages: Vec<Live> = rx.try_iter().collect();
        let changed = !messages.is_empty();
        for message in messages {
            match message {
                Live::Up(ep) => {
                    self.conn = Conn::Live(ep);
                    self.reload();
                }
                Live::Down(why) => self.conn = Conn::Down(why),
                Live::Event(event) => self.on_event(&event),
            }
        }
        changed
    }

    fn on_event(&mut self, event: &Event) {
        self.dirty.sessions = true;
        let Some(selected) = self.selected() else { return };
        let event_session = event.session.as_deref();
        let same_session = event_session == Some(selected.id.as_str());
        let same_folder = event_session
            .and_then(|id| self.sessions.iter().find(|s| s.id == id))
            .is_some_and(|s| s.directory == selected.directory);
        let touches_diff = match self.source {
            Source::Working => same_folder,
            Source::Turns(..) => same_session,
        };
        self.dirty.turns |= same_session;
        self.dirty.diff |= touches_diff && matches!(event.kind.as_str(), "session.step.ended" | "session.idle");
    }

    fn apply_sessions(&mut self, answer: Answer<Vec<Session>>) {
        match answer {
            Ok(sessions) => {
                self.sessions = sessions;
                self.sessions_error = None;
                if self.selected().is_none() {
                    self.clear_session();
                    if let Some(first) = self.sessions.first().map(|s| s.id.clone()) {
                        self.select_session(first);
                    }
                }
            }
            Err(e) => self.sessions_error = Some(e),
        }
    }

    fn apply_turns(&mut self, id: &str, answer: Answer<Vec<Turn>>) {
        if self.session.as_deref() != Some(id) {
            return;
        }
        let turns = match answer {
            Ok(turns) => turns,
            Err(e) => {
                self.turns_error = Some(e);
                return;
            }
        };
        self.turns_error = None;
        let first_load = !self.turns_ready();
        let before = self.diff_key();
        // Where the selection's ends were, by message ID, so it survives reordering.
        let ends = match self.source {
            Source::Turns(a, b) => Some((self.turns.get(a).map(|t| t.id.clone()), self.turns.get(b).map(|t| t.id.clone()))),
            Source::Working => None,
        };
        let was_on_latest = matches!(self.source, Source::Turns(a, b) if a == b && b + 1 == self.turns.len());
        self.turns = turns;
        self.turns_for = Some(id.to_owned());
        let find = |id: &Option<String>| id.as_ref().and_then(|id| self.turns.iter().position(|t| &t.id == id));
        let latest = self.turns.len().checked_sub(1);
        self.source = match (first_load || was_on_latest, latest, ends) {
            (true, Some(last), _) => Source::Turns(last, last),
            (true, None, _) => Source::Working,
            (false, _, Some((a, b))) => match (find(&a), find(&b)) {
                (Some(a), Some(b)) => Source::Turns(a, b),
                _ => latest.map_or(Source::Working, |last| Source::Turns(last, last)),
            },
            (false, _, None) => Source::Working,
        };
        if let Source::Turns(a, _) = self.source {
            self.anchor = a;
        }
        let after = self.diff_key();
        if first_load || after != before {
            self.clear_changes();
            self.request_diff();
        }
    }

    /// Shows `changes` as if they had just loaded for `key` (fixtures and tests).
    pub fn show_changes(&mut self, key: DiffKey, changes: Vec<Change>) {
        self.changes_for = None;
        let loaded = prepare(&key, changes);
        self.apply_diff(key, Ok(loaded), None);
    }

    /// Marks `file` viewed without scrolling (fixtures and tests).
    pub fn mark_viewed_quietly(&mut self, file: usize) {
        if let Some(mark) = self.marks.get(file).cloned()
            && self.viewed.toggle(mark)
        {
            self.diff.set_collapsed(file, true);
        }
    }

    fn apply_diff(&mut self, key: DiffKey, answer: Answer<Loaded>, tx: Option<&mut Tx>) {
        if self.diff_key().as_ref() != Some(&key) {
            return;
        }
        self.diff_loading = false;
        let loaded = match answer {
            Ok(loaded) => loaded,
            Err(e) => {
                self.diff_error = Some(e);
                return;
            }
        };
        self.diff_error = None;
        let same_source = self.changes_for.as_ref() == Some(&key);
        if same_source && loaded.changes == self.changes {
            return; // Nothing new: keep scroll, folds and selection exactly as they are.
        }
        let current = same_source.then(|| self.changes.get(self.diff.visible_file()).map(|c| c.file.clone())).flatten();
        let mode = self.diff.mode();
        self.diff = DiffState::new(loaded.files);
        self.diff.set_mode(mode);
        self.changes = loaded.changes;
        self.marks = loaded.marks;
        self.changes_for = Some(key);
        for i in 0..self.changes.len() {
            if self.is_viewed(i) {
                self.diff.set_collapsed(i, true);
            }
        }
        // A live refresh keeps you on the file you were reading.
        if let (Some(file), Some(tx)) = (current, tx)
            && let Some(i) = self.changes.iter().position(|c| c.file == file)
        {
            self.diff.scroll_to_file(i, tx);
        }
    }

    // ---- keys ----

    pub fn on_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
            return self.diff.key(ev, tx);
        }
        match &ev.key {
            Key::Up => self.step_turn(true, ev.mods.shift),
            Key::Down => self.step_turn(false, ev.mods.shift),
            Key::Escape if self.keys_open => self.keys_open = false,
            Key::Text(t) => match t.as_str() {
                "j" => _ = self.diff.next_file(true, tx),
                "k" => _ = self.diff.next_file(false, tx),
                "n" | "]" => _ = self.diff.next_hunk(true, tx),
                "p" | "[" => _ = self.diff.next_hunk(false, tx),
                "v" => {
                    let file = self.diff.visible_file();
                    self.toggle_viewed(file, tx);
                }
                "s" => self.set_split(self.diff.mode() != DiffMode::Split),
                "u" if self.working_available() => self.select_source(Source::Working),
                "a" => self.select_all_turns(),
                "r" => self.reload(),
                "?" => self.keys_open = !self.keys_open,
                _ => return self.diff.key(ev, tx),
            },
            _ => return self.diff.key(ev, tx),
        }
        true
    }
}

/// Parses and folds each patch and computes its viewed mark. Runs on a worker thread.
fn prepare(key: &DiffKey, changes: Vec<Change>) -> Loaded {
    let scope = key.scope();
    let files = changes
        .iter()
        .map(|c| match parse_folded(&c.patch, CONTEXT_LINES).into_iter().next() {
            Some(file) => file,
            None => FileDiff::between(Some(c.file.clone()), Some(c.file.clone()), "", ""),
        })
        .collect();
    let marks = changes.iter().map(|c| viewed::mark(&scope, &c.file, &c.patch)).collect();
    Loaded { changes, files, marks }
}

/// Watches for OpenCode until the app quits: finds it, streams its events, and retries when it goes away.
fn spawn_watcher(tx: Sender<Live>, wake: Waker) {
    let spawned = std::thread::Builder::new().name("opencode-watch".into()).spawn(move || {
        let send = |message: Live| {
            let ok = tx.send(message).is_ok();
            wake();
            ok
        };
        let mut last_down: Option<String> = None;
        let mut announced: Option<Endpoint> = None;
        loop {
            let started = Instant::now();
            let why = match client::discover() {
                Ok(ep) => {
                    let mut alive = true;
                    let mut connected = false;
                    let why = ep.stream_events(EVENT_KINDS, STREAM_LIFETIME, |event| {
                        if event.kind == "server.connected" {
                            connected = true;
                            last_down = None;
                            // A routine reconnect to the same server doesn't need a full reload.
                            if announced.as_ref() != Some(&ep) {
                                announced = Some(ep.clone());
                                alive = send(Live::Up(ep.clone()));
                            }
                        } else {
                            alive = send(Live::Event(event));
                        }
                        alive
                    });
                    if !alive {
                        return; // The app has quit.
                    }
                    if connected && started.elapsed() > Duration::from_secs(5) {
                        continue; // The stream ran its course; reconnect quietly.
                    }
                    why
                }
                Err(why) => why,
            };
            announced = None;
            if last_down.as_deref() != Some(why.as_str()) {
                if !send(Live::Down(why.clone())) {
                    return;
                }
                last_down = Some(why);
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
    if let Err(e) = spawned {
        eprintln!("open-review: couldn't start the OpenCode watcher: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turns(n: usize) -> Vec<Turn> {
        (0..n).map(|i| Turn { id: format!("msg_{i}"), created: i as f64, prompt: format!("turn {i}") }).collect()
    }

    fn session(id: &str) -> Session {
        Session { id: id.into(), title: "t".into(), directory: "/r".into(), workspace: None, updated: 0.0, busy: false }
    }

    fn with_session() -> State {
        let mut s = State::new(Viewed::in_memory());
        s.sessions = vec![session("ses_1")];
        s.session = Some("ses_1".into());
        s
    }

    fn change(file: &str) -> Change {
        Change {
            file: file.into(),
            patch: format!("--- a/{file}\n+++ b/{file}\n@@ -1 +1 @@\n-a\n+b\n").into(),
            additions: 1,
            deletions: 1,
            status: model::Status::Modified,
            truncated: false,
        }
    }

    #[test]
    fn first_turns_load_selects_the_latest_turn() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(3)));
        assert_eq!(s.source, Source::Turns(2, 2));
        assert_eq!(s.diff_key(), Some(DiffKey::Turns { session: "ses_1".into(), from: "msg_2".into(), to: "msg_2".into() }));
    }

    #[test]
    fn following_a_new_turn_drops_the_old_diff() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(3)));
        let key = s.diff_key().unwrap();
        s.show_changes(key, vec![change("a.rs")]);
        s.apply_turns("ses_1", Ok(turns(4)));
        assert_eq!(s.source, Source::Turns(3, 3), "was on the latest, so it follows");
        assert!(s.changes.is_empty() && s.changes_for.is_none(), "the old turn's files are gone");
    }

    #[test]
    fn an_older_pick_stays_put_by_message_id() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(5)));
        s.click_turn(1, false);
        let mut moved = turns(6);
        moved.remove(0); // msg_1 is now at index 0
        s.apply_turns("ses_1", Ok(moved));
        assert_eq!(s.source, Source::Turns(0, 0));
        assert_eq!(s.diff_key(), Some(DiffKey::Turns { session: "ses_1".into(), from: "msg_1".into(), to: "msg_1".into() }));
    }

    #[test]
    fn shift_click_extends_from_the_anchor() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(5)));
        s.click_turn(1, false);
        s.click_turn(3, true);
        assert_eq!(s.source, Source::Turns(1, 3));
        s.click_turn(0, true);
        assert_eq!(s.source, Source::Turns(1, 0));
        assert!(s.source.contains(0) && s.source.contains(1) && !s.source.contains(2));
    }

    #[test]
    fn shift_click_from_uncommitted_starts_a_new_range() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(5)));
        s.click_turn(4, false);
        s.select_source(Source::Working);
        s.click_turn(2, true);
        assert_eq!(s.source, Source::Turns(2, 2));
        assert_eq!(s.anchor, 2);
    }

    #[test]
    fn a_failed_turns_load_is_reported_not_hidden() {
        let mut s = with_session();
        s.apply_turns("ses_1", Err("boom".into()));
        assert_eq!(s.turns_error.as_deref(), Some("boom"));
        assert!(!s.turns_ready());
    }

    #[test]
    fn late_answers_for_an_old_selection_are_dropped() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(3)));
        let stale = DiffKey::Turns { session: "ses_1".into(), from: "msg_0".into(), to: "msg_0".into() };
        s.show_changes(stale, vec![change("a.rs")]);
        assert!(s.changes_for.is_none());
        s.apply_turns("ses_other", Ok(turns(9)));
        assert_eq!(s.turns.len(), 3);
    }

    #[test]
    fn losing_the_last_session_clears_everything() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(2)));
        s.apply_sessions(Ok(vec![]));
        assert!(s.session.is_none() && s.turns.is_empty() && s.changes.is_empty());
    }

    #[test]
    fn viewed_marks_follow_the_file_and_fold_it() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(1)));
        let key = s.diff_key().unwrap();
        s.show_changes(key.clone(), vec![change("a.rs"), change("b.rs")]);
        s.mark_viewed_quietly(1);
        assert!(!s.is_viewed(0) && s.is_viewed(1));
        assert!(s.diff.collapsed(1));
        assert_eq!(s.viewed_count(), 1);
        // The same files reloaded keep their marks; a new file order still maps by mark.
        s.show_changes(key, vec![change("b.rs"), change("c.rs")]);
        assert!(s.is_viewed(0) && !s.is_viewed(1));
    }

    #[test]
    fn remote_workspaces_have_no_uncommitted_source() {
        let mut s = with_session();
        s.sessions[0].workspace = Some("wrk_1".into());
        assert!(!s.working_available());
        assert_eq!(s.diff_key(), None);
    }

    /// Talks to the OpenCode running on this machine: `cargo test -- --ignored live`.
    #[test]
    #[ignore]
    fn live_loads_sessions_turns_and_a_diff() {
        let mut s = State::new(Viewed::in_memory());
        s.connect(std::sync::Arc::new(|| {}));
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(15) && s.changes_for.is_none() && s.diff_error.is_none() {
            s.drain_live();
            if let Some(a) = s.sessions_job.take() {
                s.apply_sessions(a);
            }
            if let Some((id, a)) = s.turns_job.take() {
                s.apply_turns(&id, a);
            }
            if let Some((key, a)) = s.diff_job.take() {
                s.apply_diff(key, a, None);
            }
            s.pump();
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(matches!(s.conn, Conn::Live(_)), "connected");
        assert!(!s.sessions.is_empty(), "sessions loaded");
        assert!(s.turns_ready(), "turns loaded");
        assert!(s.diff_error.is_none(), "diff loaded without error: {:?}", s.diff_error);
        println!("sessions {}, turns {}, files {}, source {:?}", s.sessions.len(), s.turns.len(), s.changes.len(), s.source);
    }
}
