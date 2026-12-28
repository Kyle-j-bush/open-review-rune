//! What the app knows and how it reacts: connection, loads, live updates, selection and keys.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use rune::{Key, KeyEvent, Latest, Tx, WakeKey, Waker};
use rune_kit::diff::{DiffMode, DiffState, Expand, FileDiff, LineRef, Side, parse_folded};

use crate::activity::{self, Activity, Kind};
use crate::client::{self, Endpoint, Event};
use crate::model::{self, Change, Listed, Session, Turn};
use crate::place::{self, Place, Top};
use crate::shell_edits::{git, git_root, is_scratch};
use crate::symbols::{self, SymbolChange};
use crate::theme::size;
use crate::update::Update;
use crate::viewed::{self, Saver, Viewed};
use crate::work;

/// Live event kinds the app listens for.
const EVENT_KINDS: &[&str] = &[
    "session.created",
    "session.deleted",
    "session.moved",
    "session.renamed",
    "session.inbox.delivered",
    "session.status",
    "session.idle",
    "session.execution.started",
    "session.execution.succeeded",
    "session.execution.failed",
    "session.execution.interrupted",
    "session.step.ended",
    "session.step.failed",
    "session.shell.ended",
    "session.revert.staged",
    "session.revert.cleared",
    "session.revert.committed",
    "session.tool.called",
    "session.tool.success",
    "session.tool.failed",
];

/// Wakes `poll` so the elapsed clock and "4m ago" times move on their own.
const CLOCK_WAKE: WakeKey = WakeKey::new(1);
const JUMP_WAKE: WakeKey = WakeKey::new(2);
const REFRESH_WAKE: WakeKey = WakeKey::new(3);
/// How long a jump's highlight takes to fade, in seconds.
pub const JUMP_FADE: f64 = 0.65;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picker {
    Project,
    Session,
    Turn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preview {
    Reply,
    /// Timeline row and result within a group of reads or searches.
    Step(usize, usize),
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

/// What fills the review area (the toolbar's Diff / Map / Both).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Diff,
    Map,
    /// The Map beside the file view, each following the other.
    Both,
}

/// What a file header's context button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Context {
    /// Show the unchanged lines folded away ("Show full file").
    ShowAll,
    /// Fold them back ("Changes only").
    ChangesOnly,
}

/// Where navigation last put the reader. `seen` turns on once it has been on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub file: usize,
    pub line: Option<LineRef>,
    pub seen: bool,
}

/// The one pulse that shows where a deliberate jump landed.
pub struct Jump {
    pub id: u64,
    /// A symbol's last line, on the side of [`Target::line`]; `None` marks the whole file.
    pub end: Option<u32>,
    /// Full until the fade. Not a `Live::pulse`: rows built after one starts would miss it.
    pub opacity: rune::Live<f32>,
    /// When it fades, on Rune's clock; set once the place is on screen.
    pub fade_at: Option<f64>,
}

/// Which timeline a request is for: user message `from` up to `until` (the next turn's prompt).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActKey {
    pub session: String,
    pub from: String,
    pub until: Option<String>,
    pub root: String,
}

/// The Activity list's growth stack, named for `Tx::grow_visible_tail`.
pub const ACTIVITY_ROWS: &str = "activity-rows";

/// The timeline gained rows or changed its trailing row: a live arrival to animate.
fn grew(old: &Activity, new: &Activity) -> bool {
    new.steps.len() > old.steps.len() || new.between != old.between || new.error != old.error
        || new.steps.iter().zip(&old.steps).any(|(a, b)| a.detail.is_empty() != b.detail.is_empty())
}

/// A diff ready to show: parsed and marked off the UI thread.
#[derive(Default)]
struct Loaded<F = Vec<FileDiff>> {
    pub changes: Vec<Change>,
    pub files: F,
    pub marks: Vec<Option<String>>,
    /// Each change's changed functions and types, read from its patch.
    pub symbols: Vec<Vec<SymbolChange>>,
    repo: Option<String>,
    /// Saved edits (by index) that no snapshot of the turn holds, and whether they came after it.
    extra: Vec<(usize, bool)>,
}

// Workers send owned files; the UI and Rune can share them without copying hunks.
impl Loaded {
    fn shared(self) -> Loaded<Rc<Vec<FileDiff>>> {
        Loaded { files: Rc::new(self.files), changes: self.changes, marks: self.marks, symbols: self.symbols, repo: self.repo, extra: self.extra }
    }
}

/// Adds the saved edits the snapshot can't see: a file it already has goes on from there, others
/// come after. Runs on a worker, and prepares every file again rather than have the UI thread copy
/// what's parsed. `extra` says which of `saved` those are, as in [`Loaded::extra`].
fn merge_saved(scope: &str, own: Vec<Change>, saved: Vec<Change>, extra: Vec<(usize, bool)>) -> Loaded {
    let mut changes = own;
    let mut undone = Vec::new();
    let mut added = Vec::new();
    // The row of each file that its next saved edit goes on from.
    let mut rows: HashMap<String, usize> = changes.iter().enumerate().map(|(i, c)| (c.file.clone(), i)).collect();
    for (i, late) in extra {
        let c = &saved[i];
        if let Some(&at) = rows.get(&c.file) {
            match work::net([(&changes[at], false), (c, false)]).as_slice() {
                [] => {
                    // Put back later on.
                    undone.push(at);
                    rows.remove(&c.file);
                    continue;
                }
                [(joined, _)] => {
                    changes[at] = joined.clone();
                    continue;
                }
                // Changed in between by something else, or too big: it gets a row of its own.
                _ => {}
            }
        }
        rows.insert(c.file.clone(), changes.len());
        added.push((changes.len(), late));
        changes.push(c.clone());
    }
    added.retain(|(at, _)| !undone.contains(at));
    undone.sort_unstable();
    for at in undone.into_iter().rev() {
        changes.remove(at);
    }
    Loaded { extra: added, ..prepare(scope, changes) }
}

fn parse(c: &Change) -> FileDiff {
    parse_folded(&c.patch, CONTEXT_LINES).into_iter().next()
        .unwrap_or_else(|| FileDiff::between(Some(c.file.clone()), Some(c.file.clone()), "", ""))
}

enum Live {
    Up(Endpoint),
    /// The same server again, after a routine reconnect.
    Resync,
    Down(String),
    Event(Event),
}

type Answer<T> = Result<T, String>;

/// Rune's list only says which rows show when that range changes, and new files make the diff
/// forget it. A live refresh that leaves the range as it was is followed by these scrolls, a
/// frame each, until the list speaks.
const NUDGES: [f32; 2] = [-40.0, 40.0];

/// Refreshes asked for by live events; each runs once the previous one has finished.
#[derive(Default)]
struct Dirty {
    sessions: bool,
    turns: bool,
    diff: bool,
    activity: bool,
}

pub struct State {
    pub conn: Conn,
    pub sessions: Vec<Session>,
    pub sessions_error: Option<String>,
    /// A session list has arrived since connecting with nothing to show, so an empty one is real.
    pub sessions_loaded: bool,
    pub session: Option<String>,
    pub turns: Vec<Turn>,
    /// Which session `turns` belong to; differs from `session` while its turns load.
    pub turns_for: Option<String>,
    pub turns_error: Option<String>,
    pub source: Source,
    /// The fixed end of a Shift-extended range.
    pub anchor: usize,
    pub turn_pinned: bool,
    pub changes: Vec<Change>,
    /// Each change's viewed mark, computed once per load.
    marks: Vec<Option<String>>,
    /// Each change's changed symbols, parallel to `changes`.
    pub symbols: Vec<Vec<SymbolChange>>,
    /// Changes lists each file's changed symbols under it, as an outline (`⇧ M`).
    pub symbol_map: bool,
    /// The Map view of the same changes (`m`).
    pub map: crate::ui::map::MapView,
    /// Where navigation last put the reader; see [`State::current_file`].
    pub target: Option<Target>,
    /// Only a deliberate jump to a file or symbol gets one.
    pub jump: Option<Jump>,
    /// Paths shown in full from their file headers (or `f`); kept across live refreshes.
    full_files: HashSet<String>,
    /// Unchanged lines each file folded away when it loaded; 0 means nothing to show or fold.
    folded_at_load: Vec<u32>,
    pub changes_for: Option<DiffKey>,
    snapshot: Loaded<Rc<Vec<FileDiff>>>,
    /// Each step's saved edits, step after step.
    history: Loaded<Rc<Vec<FileDiff>>>,
    /// The turn's saved edits, one per file.
    saved: Loaded<Rc<Vec<FileDiff>>>,
    /// The snapshot with the saved edits it can't see, when there are any.
    merged: Option<Loaded<Rc<Vec<FileDiff>>>>,
    /// Builds `merged` off the UI thread once `connect` hands it a waker; scenes and tests merge at once.
    merge_job: Latest<Loaded>,
    merge_on_worker: bool,
    /// The worker is merging.
    pub merging: bool,
    /// How many of `changes`, counted from the end, are saved edits added to the snapshot's.
    pub extra: usize,
    pub edit_pick: Option<usize>,
    pub diff_loading: bool,
    pub diff_error: Option<String>,
    pub diff: DiffState,
    /// Where the last live refresh put the reader, in the files now shown.
    top: Option<Top>,
    /// A live refresh the list hasn't caught up with: how many of `NUDGES` were tried.
    settling: Option<usize>,
    pub viewed: Viewed,
    /// The full key list is open.
    pub keys_open: bool,
    pub picker: Option<Picker>,
    pub sidebar_hidden: bool,
    pub activity_share: f32,
    list_width: f32,
    list_width_preview: Option<f32>,
    list_width_saver: Option<Saver<String>>,
    /// Command to reopen with `o`; defaults to the latest command.
    run_pick: Option<usize>,
    pub preview: Option<Preview>,
    /// The selected turns' timeline, once it has loaded for `activity_for`.
    pub activity: Option<Activity>,
    pub activity_for: Option<ActKey>,
    pub activity_error: Option<String>,
    activity_asked: Option<ActKey>,
    /// Wall-clock time the view uses for "4m ago" and the elapsed clock, in ms; updated in `poll`.
    pub now_ms: f64,
    pub(crate) update: Option<Update>,
    update_job: Latest<Option<Update>>,
    dirty: Dirty,
    /// The selected session, and when it last changed and last stopped, as of the live stream's
    /// last reconnect, until a new session list says whether that moved meanwhile.
    before_gap: Option<(String, f64, f64)>,
    /// The answer comes with the selection it was asked to keep.
    sessions_job: Latest<(Option<String>, Answer<Listed>)>,
    turns_job: Latest<(String, Answer<Vec<Turn>>)>,
    diff_job: Latest<(DiffKey, Answer<Loaded>)>,
    activity_job: Latest<(ActKey, Answer<History>)>,
    live: Option<Receiver<Live>>,
    /// Asks the watcher to try the connection now.
    nudge: Option<Sender<()>>,
}

impl State {
    pub fn new(viewed: Viewed) -> State {
        State {
            conn: Conn::Searching,
            sessions: Vec::new(),
            sessions_error: None,
            sessions_loaded: false,
            session: None,
            turns: Vec::new(),
            turns_for: None,
            turns_error: None,
            source: Source::Working,
            anchor: 0,
            turn_pinned: false,
            changes: Vec::new(),
            marks: Vec::new(),
            symbols: Vec::new(),
            symbol_map: false,
            map: Default::default(),
            target: None,
            jump: None,
            full_files: HashSet::new(),
            folded_at_load: Vec::new(),
            changes_for: None,
            snapshot: Loaded::default(),
            history: Loaded::default(),
            saved: Loaded::default(),
            merged: None,
            merge_job: Latest::default(),
            merge_on_worker: false,
            merging: false,
            extra: 0,
            edit_pick: None,
            diff_loading: false,
            diff_error: None,
            diff: DiffState::new(Vec::new()),
            top: None,
            settling: None,
            viewed,
            keys_open: false,
            picker: None,
            sidebar_hidden: false,
            activity_share: 0.58,
            list_width: size::LIST_W,
            list_width_preview: None,
            list_width_saver: None,
            run_pick: None,
            preview: None,
            activity: None,
            activity_for: None,
            activity_error: None,
            activity_asked: None,
            now_ms: wall_clock_ms(),
            update: None,
            update_job: Latest::default(),
            dirty: Dirty::default(),
            before_gap: None,
            sessions_job: Latest::default(),
            turns_job: Latest::default(),
            diff_job: Latest::default(),
            activity_job: Latest::default(),
            live: None,
            nudge: None,
        }
    }

    pub fn load_list_width(&mut self, path: PathBuf) {
        self.list_width = std::fs::read_to_string(&path).ok()
            .and_then(|text| text.trim().parse::<f32>().ok())
            .filter(|width| width.is_finite() && *width >= size::LIST_MIN_W)
            .unwrap_or(size::LIST_W);
        self.list_width_saver = Saver::start(path, |path, widths| {
            widths.last().map_or(Ok(()), |width| viewed::write_atomically(path, width))
        });
    }

    pub fn finish_saving(&mut self) {
        self.viewed.finish();
        if let Some(mut saver) = self.list_width_saver.take() {
            saver.finish();
        }
    }

    fn clamp_list_width(width: f32, main_width: f32) -> f32 {
        let max = (main_width - size::HANDLE - size::DIFF_MIN_W).max(size::LIST_MIN_W);
        width.round().clamp(size::LIST_MIN_W, max.floor())
    }

    pub fn list_width(&self, main_width: f32) -> f32 {
        Self::clamp_list_width(self.list_width_preview.unwrap_or(self.list_width), main_width)
    }

    pub fn preview_list_width(&mut self, width: f32) {
        self.list_width_preview = Some(width);
    }

    pub fn finish_list_drag(&mut self, width: Option<f32>, main_width: f32) {
        self.list_width_preview = None;
        if let Some(width) = width {
            self.set_list_width(width, main_width);
        }
    }

    fn set_list_width(&mut self, width: f32, main_width: f32) {
        let width = Self::clamp_list_width(width, main_width);
        if width != Self::clamp_list_width(self.list_width, main_width) {
            self.list_width = width;
            if let Some(saver) = &self.list_width_saver {
                saver.save(format!("{width}\n"));
            }
        }
    }

    pub fn step_list_width(&mut self, wider: bool, main_width: f32, tx: &mut Tx) {
        if self.list_width_preview.is_none() {
            let step = if wider { 24.0 } else { -24.0 };
            self.set_list_width(self.list_width(main_width) + step, main_width);
            self.resized(tx);
            tx.instant();
        }
    }

    /// Hands background jobs the waker and starts watching for OpenCode.
    pub fn connect(&mut self, waker: Waker, record: Option<PathBuf>) {
        self.sessions_job.set_waker(waker.clone());
        self.turns_job.set_waker(waker.clone());
        self.diff_job.set_waker(waker.clone());
        self.activity_job.set_waker(waker.clone());
        self.map.set_waker(waker.clone());
        self.merge_job.set_waker(waker.clone());
        self.merge_on_worker = true;
        let (tx, rx) = channel();
        self.live = Some(rx);
        let (nudge, nudged) = channel();
        self.nudge = Some(nudge);
        spawn_watcher(tx, nudged, waker, record.and_then(crate::recorder::start));
    }

    pub fn check_for_update(&mut self, waker: Waker) {
        self.update_job.set_waker(waker);
        self.update_job.request((), |()| Update::check());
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
        self.sessions_job.request((ep, self.session.clone()), |(ep, keep)| {
            let sessions = model::load_sessions(&ep, keep.as_deref());
            (keep, sessions)
        });
    }

    fn request_turns(&mut self) {
        let (Some(ep), Some(id)) = (self.endpoint().cloned(), self.session.clone()) else { return };
        self.dirty.turns = false;
        let known = if self.turns_ready() { self.turns.clone() } else { Vec::new() };
        self.turns_job.request((ep, id, known), |(ep, id, known)| {
            let turns = model::load_turns(&ep, &id, &known);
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
        let first = self.turns.first().map(|t| t.id.clone());
        let folder = self.selected().map(|s| s.directory.clone()).unwrap_or_default();
        self.diff_job.request((ep, key, first, folder), |(ep, key, first, folder)| {
            let loaded = match &key {
                DiffKey::Working { session, directory } => working(&ep, session, directory, first.as_deref()),
                DiffKey::Turns { session, from, to } => model::load_turn_diff(&ep, session, from, to)
                    .map(|changes| prepare(session, from_folder(changes, &folder))),
            };
            (key, loaded)
        });
    }

    /// The timeline the selection asks for. Uncommitted changes follow the latest turn.
    pub fn act_key(&self) -> Option<ActKey> {
        let session = self.selected()?;
        if !self.turns_ready() {
            return None;
        }
        let last = self.turns.len().checked_sub(1)?;
        let (lo, hi) = match self.source {
            Source::Turns(a, b) => (a.min(b), a.max(b)),
            Source::Working => (last, last),
        };
        Some(ActKey {
            session: session.id.clone(),
            from: self.turns.get(lo)?.id.clone(),
            until: self.turns.get(hi + 1).map(|t| t.id.clone()),
            root: session.directory.clone(),
        })
    }

    /// The timeline, when it belongs to the current selection.
    pub fn current_activity(&self) -> Option<&Activity> {
        let key = self.act_key()?;
        (self.activity_for.as_ref() == Some(&key)).then_some(self.activity.as_ref()).flatten()
    }

    /// The timeline the panes show: the selection's, or while the next one loads for the same
    /// session (a new turn, another pick), the one before it, so nothing flashes "Loading".
    pub fn shown_activity(&self) -> Option<&Activity> {
        if let Some(a) = self.current_activity() {
            return Some(a);
        }
        let key = self.act_key()?;
        let held = self.activity_for.as_ref()?;
        // A failed load replaces it with the error, except while OpenCode is away: that is the reason.
        (held.session == key.session && (self.activity_error.is_none() || self.down().is_some())).then_some(self.activity.as_ref()).flatten()
    }

    /// True while an older timeline stands in for the one loading.
    pub fn activity_is_stale(&self) -> bool {
        self.current_activity().is_none() && self.shown_activity().is_some()
    }

    fn request_activity(&mut self, key: Option<ActKey>) {
        self.dirty.activity = false;
        if key != self.activity_asked {
            self.run_pick = None;
            self.preview = None;
            self.edit_pick = None;
            // The same session keeps its last timeline on screen until the next one arrives.
            let same_session = key.as_ref().zip(self.activity_for.as_ref()).is_some_and(|(a, b)| a.session == b.session);
            if !same_session {
                self.activity = None;
                self.activity_for = None;
            }
            self.activity_error = None;
            self.history = Loaded::default();
            self.saved = Loaded::default();
            self.merge();
            self.display_changes(None);
        }
        self.activity_asked = key.clone();
        let (Some(ep), Some(key)) = (self.endpoint().cloned(), key) else {
            self.activity_job.cancel();
            return;
        };
        self.activity_job.request((ep, key), |(ep, key)| {
            let answer = activity::load_activity(&ep, &key.session, &key.from, key.until.as_deref(), &key.root)
                .map(|a| prepare_history(&key.session, &key.root, a, crate::recorder::store().as_deref()));
            (key, answer)
        });
    }

    /// Shows `activity` as if it had just loaded for the current selection (fixtures and tests).
    pub fn show_activity(&mut self, activity: Activity) {
        let Some(key) = self.act_key() else { return };
        self.activity_asked = Some(key.clone());
        let answer = prepare_history(&key.session, &key.root, activity, None);
        self.apply_activity(key, Ok(answer), None);
    }

    /// The first session list is on its way.
    pub fn sessions_loading(&self) -> bool {
        matches!(self.conn, Conn::Live(_)) && !self.sessions_loaded && self.sessions_error.is_none()
    }

    /// Why OpenCode can't be reached, while it can't.
    pub fn down(&self) -> Option<&str> {
        match &self.conn {
            Conn::Down(why) => Some(why),
            _ => None,
        }
    }

    /// The last refresh of the timeline on screen failed, so it may be out of date.
    pub fn refresh_error(&self) -> Option<&str> {
        self.shown_activity()?;
        if self.down().is_some() && self.activity_is_stale() {
            return None; // Already labelled as the earlier timeline.
        }
        self.activity_error.as_deref().or(self.turns_error.as_deref())
    }

    /// Why the selected session's turns couldn't load, while there are none to show.
    pub fn turns_failed(&self) -> Option<&str> {
        self.turns_error.as_deref().filter(|_| !self.turns_ready())
    }

    /// The session is busy, the selection includes its latest turn, and OpenCode is there to say so.
    pub fn live_now(&self) -> bool {
        self.down().is_none() && self.busy_on_latest()
    }

    /// Like [`State::live_now`], going by what was last heard.
    pub fn busy_on_latest(&self) -> bool {
        let latest = self.turns.len().checked_sub(1);
        let on_latest = match self.source {
            Source::Turns(a, b) => latest == Some(a.max(b)),
            Source::Working => true,
        };
        on_latest && self.selected().is_some_and(|s| s.busy)
    }

    pub fn toggle_output(&mut self) {
        if let Some(i) = self.run_pick.or_else(|| self.current_activity()?.last_run()) {
            self.inspect(i);
        }
    }

    pub fn inspect(&mut self, step: usize) {
        let Some(row) = self.current_activity().and_then(|a| a.steps.get(step)) else { return };
        if row.kind == Kind::Run {
            self.run_pick = Some(step);
        }
        self.preview = (!matches!(self.preview, Some(Preview::Step(i, _)) if i == step)).then_some(Preview::Step(step, 0));
    }

    pub fn step_result(&mut self, forward: bool) {
        let Some(Preview::Step(i, index)) = self.preview else { return };
        let Some(row) = self.current_activity().and_then(|a| a.steps.get(i)) else { return };
        let next = if forward { index + 1 } else { index.saturating_sub(1) };
        if next < row.previews.len() {
            self.preview = Some(Preview::Step(i, next));
        }
    }

    pub fn pick_edit(&mut self, step: Option<usize>) {
        let inspecting = self.preview.take().is_some();
        self.edit_pick = step.filter(|i| (inspecting || self.edit_pick != Some(*i))
            && self.current_activity().is_some_and(|a| a.steps.get(*i).is_some()));
        self.display_changes(None);
    }

    pub fn using_history(&self) -> bool {
        self.edit_pick.is_some() || (matches!(self.source, Source::Turns(..)) && self.snapshot.changes.is_empty()
            && self.changes_for.is_some() && !self.saved.changes.is_empty())
    }

    pub fn working_repo(&self) -> Option<&str> {
        self.snapshot.repo.as_deref()
    }

    /// Reloads everything (the `r` key, and each time the connection comes up).
    pub fn reload(&mut self) {
        self.dirty = Dirty { sessions: true, turns: true, diff: true, activity: true };
        if self.down().is_some() && let Some(nudge) = &self.nudge {
            let _ = nudge.send(()); // Don't sit out the watcher's backoff.
        }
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
        let key = self.act_key();
        if key != self.activity_asked || (self.dirty.activity && !self.activity_job.is_busy()) {
            self.request_activity(key);
        }
    }

    // ---- selection ----

    pub fn select_session(&mut self, id: String) {
        self.picker = None;
        if self.session.as_deref() == Some(id.as_str()) {
            return;
        }
        self.session = Some(id);
        self.turn_pinned = false;
        self.full_files.clear();
        self.turns.clear();
        self.turns_for = None;
        self.turns_error = None;
        self.source = Source::Working;
        self.clear_changes();
        self.request_turns();
    }

    fn clear_session(&mut self) {
        self.picker = None;
        self.session = None;
        self.turn_pinned = false;
        self.turns.clear();
        self.turns_for = None;
        self.turns_error = None;
        self.source = Source::Working;
        self.turns_job.cancel();
        self.clear_changes();
        self.activity = None;
        self.activity_for = None;
    }

    pub fn select_source(&mut self, source: Source) {
        if self.source == source {
            self.pick_edit(None);
            return;
        }
        self.turn_pinned = false;
        self.source = source;
        self.clear_changes();
        self.request_diff();
    }

    pub fn toggle_pin(&mut self) {
        self.picker = None;
        let Some(last) = self.turns.len().checked_sub(1) else { return };
        if self.turn_pinned {
            self.turn_pinned = false;
            if self.source != Source::Turns(last, last) {
                self.click_turn(last, false);
            }
        } else {
            self.turn_pinned = self.source == Source::Turns(last, last);
        }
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
    pub fn step_turn(&mut self, newer: bool, extend: bool) {
        let Some(last) = self.turns.len().checked_sub(1) else { return };
        let Source::Turns(_, cursor) = self.source else {
            return self.click_turn(last, false);
        };
        let next = if newer { (cursor + 1).min(last) } else { cursor.saturating_sub(1) };
        self.click_turn(next, extend);
    }

    fn clear_changes(&mut self) {
        self.preview = None;
        self.target = None;
        self.edit_pick = None;
        self.snapshot = Loaded::default();
        self.merged = None;
        self.cancel_merge();
        self.changes.clear();
        self.extra = 0;
        self.marks.clear();
        self.symbols.clear();
        self.map.clear();
        (self.top, self.settling) = (None, None);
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
        self.marks.get(file).and_then(Option::as_deref).is_some_and(|m| self.viewed.contains(m))
    }

    pub fn viewed_count(&self) -> usize {
        self.marks.iter().flatten().filter(|m| self.viewed.contains(m)).count()
    }

    /// Flips a file's viewed mark, folds it away when viewed, and moves to the next unviewed file.
    pub fn toggle_viewed(&mut self, file: usize, tx: &mut Tx) {
        let Some(Some(mark)) = self.marks.get(file).cloned() else { return };
        let now = self.viewed.toggle(mark);
        self.diff.set_collapsed(file, now);
        if now {
            let count = self.changes.len();
            if let Some(next) = (1..count).map(|d| (file + d) % count).find(|&i| !self.is_viewed(i)) {
                self.go_to_file(next, tx);
            }
        }
    }

    /// Scrolls the diff to `file`'s line `line` (on the old side when `old_side`).
    pub fn jump_to_symbol(&mut self, file: usize, line: u32, old_side: bool, tx: &mut Tx) {
        self.go_to_line(file, line, old_side, tx);
        self.show_on_map(file, self.map.item_at(file, line, old_side), tx);
    }

    fn go_to_line(&mut self, file: usize, line: u32, old_side: bool, tx: &mut Tx) {
        let side = if old_side { Side::Old } else { Side::New };
        self.go_to(file, Some(LineRef::new(side, line)), tx);
        let end = self.changes.get(file).and_then(|c| crate::map::last_line(c, line, old_side)).unwrap_or(line);
        self.jump = Some(Jump { id: tx.frame_id(), end: Some(end), opacity: rune::Live::new(1.0), fade_at: None });
    }

    /// Shows a symbol's details under the Map. Beside the diff, the diff goes to `line` too.
    pub fn explore(&mut self, at: crate::map::At, (file, line, old_side): (usize, u32, bool), tx: &mut Tx) {
        if self.view() == View::Both {
            self.go_to_line(file, line, old_side, tx);
        }
        self.map.set_pick(Some(at), tx);
        self.show_pick(tx);
    }

    /// Opens a use that has no row on the Map: a test, or code that didn't change. Beside the diff
    /// the details stay, so the next one is a click away.
    pub fn open_use(&mut self, file: usize, line: u32, old_side: bool, tx: &mut Tx) {
        self.go_to_line(file, line, old_side, tx);
    }

    pub fn close_details(&mut self, tx: &mut Tx) {
        self.map.set_pick(None, tx);
    }

    /// Pans the Map to the picked symbol's card, in the room its details leave.
    fn show_pick(&mut self, tx: &mut Tx) {
        let Some(path) = self.map.picked_path() else { return };
        tx.read_layout("diff-pane", move |s: &mut State, rect, tx| {
            if let Some([_, _, w, h]) = rect {
                s.map.measure([w, h]);
            }
            s.map.reveal(&path, tx);
        });
    }

    // ---- where the reader is ----

    /// The file being read: the one navigation last put you in (a file row, `j`/`k`, a symbol)
    /// while it's on screen, else the file at the top of the diff. Rune's own `visible_file`
    /// follows the top row, so after a jump into the last file, which can't scroll to the top,
    /// it names the file above. The toolbar, the Changes highlight, `v` and `f` all use this.
    pub fn current_file(&self) -> usize {
        match self.target {
            Some(t) if t.file < self.changes.len() && (!t.seen || self.on_screen(t)) => t.file,
            _ => self.diff.visible_file(),
        }
    }

    /// The line navigation put you on (a symbol), while it's still the current place: the
    /// outline keeps its row selected and the diff marks the line until you scroll away.
    pub fn current_line(&self) -> Option<(usize, LineRef)> {
        let t = self.target?;
        (t.file == self.current_file()).then_some((t.file, t.line?))
    }

    /// Scrolls `file`'s header to the top and makes it the current file.
    pub fn go_to_file(&mut self, file: usize, tx: &mut Tx) {
        self.go_to(file, None, tx);
        self.jump = Some(Jump { id: tx.frame_id(), end: None, opacity: rune::Live::new(1.0), fade_at: None });
        self.show_on_map(file, None, tx);
        reveal_in_list(file, tx);
    }

    /// Brings `file` into view on the Map beside the diff, with the details of the symbol you went
    /// to, if any. Only for places you go yourself: scrolling and live refreshes leave the Map
    /// where it is.
    fn show_on_map(&mut self, file: usize, symbol: Option<crate::map::At>, tx: &mut Tx) {
        // The API review stays put: you're working down it.
        if self.view() != View::Both || self.map.is_api() {
            return;
        }
        self.map.set_pick(symbol, tx);
        if self.map.pick.is_some() {
            self.show_pick(tx);
        } else if let Some(c) = self.changes.get(file) {
            self.map.reveal(&c.file, tx);
        }
    }

    /// The diff rows of the symbol a jump just landed on, removed lines and folds inside it too.
    pub fn jump_rows(&self) -> Option<std::ops::RangeInclusive<usize>> {
        let (file, at) = self.current_line()?;
        let end = self.jump.as_ref()?.end?;
        let first = self.diff.row_of_line(file, at.side, at.line)?;
        let last = (at.line..=end).rev().find_map(|line| {
            // Its end can be folded away: then the fold's own row is the last.
            self.diff.row_of_line(file, at.side, line).map(|row| row + usize::from(line < end))
        })?;
        Some(first..=last)
    }

    fn go_to(&mut self, file: usize, line: Option<LineRef>, tx: &mut Tx) {
        self.target = Some(Target { file, line, seen: false });
        // Going anywhere from the Map alone leaves it: it's for finding a place, the diff is for
        // reading it. Beside the diff it stays.
        let map_only = self.view() == View::Map;
        let was_preview = self.preview.take().is_some();
        if map_only {
            self.show(View::Diff, tx);
            self.map.back = true;
        }
        if was_preview || map_only {
            // Rune can only reveal virtual rows once the diff is visible again.
            tx.after_presented(move |s: &mut State, _, tx| {
                if s.diff_shown() && s.target.is_some_and(|t| t.file == file && t.line == line) {
                    s.go_to(file, line, tx);
                }
            });
        } else if let Some(at) = line {
            self.diff.scroll_to_line(file, at, tx);
        } else {
            self.diff.scroll_to_file(file, tx);
        }
    }

    /// Next or previous file from the current one (`j`/`k`, the toolbar arrows).
    pub fn step_file(&mut self, forward: bool, tx: &mut Tx) {
        if self.diff.only().is_some() {
            return;
        }
        let at = self.current_file();
        let to = if forward { at + 1 } else { at.wrapping_sub(1) };
        if to < self.changes.len() {
            self.go_to_file(to, tx);
        }
    }

    /// Next or previous change (`n`/`p`); the file it lands in becomes current.
    fn step_hunk(&mut self, forward: bool, tx: &mut Tx) {
        let from = self.current_file();
        if self.diff.next_hunk(forward, tx) {
            let file = self.diff.visible_file();
            if file != from {
                reveal_in_list(file, tx);
            }
            self.jump = None;
            self.target = Some(Target { file, line: None, seen: false });
            self.show_on_map(file, None, tx);
        }
    }

    /// The diff scrolled: once the target has been on screen, scrolling it away lets the top
    /// of the diff decide again. The reveal animates, so a target counts only after it shows.
    pub fn on_visible_rows(&mut self) -> bool {
        let Some(t) = self.target else { return false };
        let shown = self.on_screen(t);
        match (t.seen, shown) {
            (false, true) => self.target = Some(Target { seen: true, ..t }),
            (true, false) => self.target = None,
            _ => return false,
        }
        true
    }

    fn on_screen(&self, t: Target) -> bool {
        let rows = self.diff.visible_rows();
        if rows.is_empty() {
            return false;
        }
        match t.line {
            Some(at) => self.diff.row_of_line(t.file, at.side, at.line).is_some_and(|r| rows.contains(&r)),
            None => rows.into_iter().any(|r| self.diff.row_meta(r).is_some_and(|m| m.file == t.file)),
        }
    }

    pub fn view(&self) -> View {
        match (self.map.open && !self.changes.is_empty(), self.map.beside) {
            (false, _) => View::Diff,
            (true, false) => View::Map,
            (true, true) => View::Both,
        }
    }

    /// The diff is on screen, not behind activity details or the Map.
    fn diff_shown(&self) -> bool {
        self.preview.is_none() && self.view() != View::Map
    }

    fn request_map(&mut self) {
        let root = self.selected().filter(|s| s.workspace.is_none() && self.endpoint().is_some())
            .map(|s| PathBuf::from(self.working_repo().unwrap_or(&s.directory)));
        self.map.request(&self.changes, &self.symbols, root);
    }

    /// Switches the review area (the toolbar, `m`, `\`). Links are read each time the Map opens.
    pub fn show(&mut self, view: View, tx: &mut Tx) {
        self.jump = None;
        self.map.back = false;
        let was = self.view();
        self.map.open = view != View::Diff && !self.changes.is_empty();
        if view == View::Diff {
            if std::mem::take(&mut self.sidebar_hidden) {
                reveal_current_when_shown(tx);
            }
            self.preview = None;
        }
        if self.map.open {
            self.map.beside = view == View::Both;
            if view == View::Map {
                self.preview = None;
            }
            if was == View::Diff {
                self.request_map();
            }
            // Its canvas is a different size now.
            if was != view {
                self.fit_map(false, tx);
            }
        }
        tx.instant();
    }

    /// `m`: the Map as you last had it, or back to the diff alone.
    fn toggle_map(&mut self, tx: &mut Tx) {
        let covered = self.preview.is_some() && self.view() == View::Map;
        self.show(match self.view() {
            View::Map | View::Both if !covered => View::Diff,
            _ if self.map.beside => View::Both,
            _ => View::Map,
        }, tx);
    }

    /// The panes around the Map changed size: fit its cards to the new room once it's laid out.
    pub fn resized(&mut self, tx: &mut Tx) {
        if self.view() != View::Diff {
            tx.after_presented(|s: &mut State, _, tx| s.fit_map(false, tx));
        }
    }

    pub fn toggle_sidebar(&mut self, tx: &mut Tx) {
        self.sidebar_hidden = !self.sidebar_hidden;
        // A hidden list can't scroll, so catch up with the file reached meanwhile.
        if !self.sidebar_hidden {
            reveal_current_when_shown(tx);
        }
        self.resized(tx);
    }

    pub fn file_by_path(&self, path: &str) -> Option<usize> {
        self.changes.iter().rposition(|c| c.file == path)
    }

    /// Opens a file picked on the Map's overview or folder list: its links when it has any to
    /// draw, and the diff beside them. A file with no symbols can only open in the diff.
    pub fn open_from_map(&mut self, path: &str, tx: &mut Tx) {
        let Some(file) = self.file_by_path(path) else { return };
        let drawn = self.map.has_card(path);
        if drawn {
            self.map.set_focus(Some(path.to_owned()), tx);
        }
        if !drawn || self.view() == View::Both {
            self.go_to_file(file, tx);
        }
    }

    /// Switches what the Map shows (the tabs above it).
    pub fn show_page(&mut self, page: crate::ui::map::Page, tx: &mut Tx) {
        self.map.set_page(page, tx);
        self.fit_map(false, tx);
    }

    /// `⇧ A`: the API review, opening the Map the way you last had it.
    fn show_api(&mut self, tx: &mut Tx) {
        self.show(if self.map.beside { View::Both } else { View::Map }, tx);
        self.show_page(crate::ui::map::Page::Api, tx);
    }

    /// Back to the Map as you left it, after a jump from it opened the diff.
    pub fn back_to_map(&mut self, tx: &mut Tx) {
        self.show(View::Map, tx);
    }

    fn fit_map(&mut self, first: bool, tx: &mut Tx) {
        let current = if first || self.target.is_some() || self.map.page() == Some(crate::ui::map::Page::Graph) {
            self.changes.get(self.current_file()).map(|c| c.file.clone())
        } else {
            None
        };
        self.map.fit(current, tx);
    }

    pub fn set_split(&mut self, split: bool) {
        self.diff.set_mode(if split { DiffMode::Split } else { DiffMode::Unified });
    }

    // ---- unchanged lines ----
    //
    // A file shows its changes with 3 lines around them; the rest folds into "Show N unchanged
    // lines" bars. The file header's button (or `f` on the current file) shows the full file,
    // then folds it back ("Changes only"). Patches from OpenCode carry the whole file, so this
    // needs no request; a truncated patch can't, and gets no button.

    /// Unchanged lines of `file` still folded away.
    pub fn hidden_lines(&self, file: usize) -> u32 {
        let gaps = self.diff.files().get(file).map_or(0, |f| f.hunks.len() + 1);
        (0..gaps).filter_map(|gap| self.diff.hidden(file, gap)).sum()
    }

    /// What `file`'s header offers: show its folded lines, fold them back, or nothing (no full
    /// text, or no unchanged lines to fold: a small, new or deleted file shows whole already).
    pub fn context_action(&self, file: usize) -> Option<Context> {
        if !self.diff.can_expand(file) || self.folded_at_load.get(file).is_none_or(|&n| n == 0) {
            return None;
        }
        Some(if self.hidden_lines(file) > 0 { Context::ShowAll } else { Context::ChangesOnly })
    }

    /// The header button or `f`: show all of `file`, or fold it back to its changes.
    pub fn toggle_context(&mut self, file: usize, tx: &mut Tx) {
        match self.context_action(file) {
            // Rune keeps the row at the top of the view in place, so the reader stays put.
            Some(Context::ShowAll) => self.show_all_context(file),
            Some(Context::ChangesOnly) => {
                self.changes_only(file);
                self.go_to_file(file, tx);
            }
            None => {}
        }
    }

    fn show_all_context(&mut self, file: usize) {
        let Some(path) = self.changes.get(file).map(|c| c.file.clone()) else { return };
        self.full_files.insert(path);
        self.open_gaps(file);
    }

    /// Folds `file` back to its changes. Rune folds every file at once, so the other files'
    /// fully opened ranges are opened again (partly opened ones fold).
    fn changes_only(&mut self, file: usize) {
        if let Some(c) = self.changes.get(file) {
            self.full_files.remove(&c.file);
        }
        let reopen: Vec<(usize, usize)> = (0..self.changes.len())
            .filter(|&f| f != file)
            .flat_map(|f| (0..self.diff.files()[f].hunks.len() + 1).map(move |gap| (f, gap)))
            .filter(|&(f, gap)| self.diff.hidden(f, gap) == Some(0))
            .collect();
        self.diff.set_gaps_expanded(false);
        for (f, gap) in reopen {
            self.diff.expand(f, gap, Expand::All);
        }
    }

    fn open_gaps(&mut self, file: usize) {
        // Gap `hunks.len()` is the range after the last hunk.
        let gaps = self.diff.files().get(file).map_or(0, |f| f.hunks.len() + 1);
        for gap in 0..gaps {
            self.diff.expand(file, gap, Expand::All);
        }
    }

    /// After a load: remember what each file folds, and reopen the files shown in full (by path,
    /// so a live refresh keeps them).
    fn apply_context(&mut self) {
        self.folded_at_load = (0..self.changes.len()).map(|f| self.hidden_lines(f)).collect();
        let full: Vec<usize> = (0..self.changes.len()).filter(|&f| self.full_files.contains(&self.changes[f].file)).collect();
        for f in full {
            self.open_gaps(f);
        }
    }

    /// After a load: folds viewed files and reopens the ones shown in full. Rune lays out every
    /// shown row again at each fold, so this shows one file meanwhile and lays them all out once
    /// at the end. `show_only` also drops the diff's selection, cursor and visible rows; setting
    /// new files already did, so call this only right after that.
    fn fold_loaded_files(&mut self) {
        let viewed: Vec<usize> = (0..self.changes.len()).filter(|&i| self.is_viewed(i)).collect();
        let batch = !viewed.is_empty() || self.changes.iter().any(|c| self.full_files.contains(&c.file));
        if batch {
            self.diff.show_only(Some(0));
        }
        for i in viewed {
            self.diff.set_collapsed(i, true);
        }
        self.apply_context();
        if batch {
            self.diff.show_only(None);
        }
    }

    // ---- per frame ----

    /// The place jump `id` went to is on screen: its highlight stays full for `hold` seconds.
    pub fn hold_jump(&mut self, id: u64, hold: f64, tx: &mut Tx) {
        if let Some(jump) = self.jump.as_mut().filter(|j| j.id == id && j.fade_at.is_none()) {
            let at = tx.clock() + hold;
            jump.fade_at = Some(at);
            tx.wake_at_key(JUMP_WAKE, at);
        }
    }

    /// Fades the highlight, then drops it. Returns whether it's gone.
    fn fade_jump(&mut self, tx: &mut Tx) -> bool {
        let Some((jump, at)) = self.jump.as_ref().and_then(|j| Some((j, j.fade_at?))) else { return false };
        if tx.clock() >= at + JUMP_FADE {
            self.jump = None;
            return true;
        }
        if tx.clock() >= at {
            jump.opacity.set(0.0);
            tx.wake_at_key(JUMP_WAKE, at + JUMP_FADE);
        }
        false
    }

    /// Applies whatever arrived since the last frame. Returns whether anything changed.
    pub fn poll(&mut self, tx: &mut Tx) -> bool {
        let mut changed = self.finish_refresh(tx) | self.drain_live() | self.fade_jump(tx);
        if let Some(Some(update)) = self.update_job.take() {
            self.update = Some(update);
            changed = true;
        }
        // While the agent works the elapsed clock ticks each second; otherwise "4m" times tick each minute.
        let step = if self.live_now() { 1_000.0 } else { 60_000.0 };
        let now = wall_clock_ms();
        if (now / step).floor() != (self.now_ms / step).floor() {
            changed = true;
            self.now_ms = now;
        }
        tx.wake_after_key(CLOCK_WAKE, Duration::from_millis((step - now % step).max(1.0) as u64));
        if let Some((keep, answer)) = self.sessions_job.take() {
            changed = true;
            self.apply_listed(keep, answer);
        }
        if let Some((id, answer)) = self.turns_job.take() {
            changed = true;
            self.apply_turns(&id, answer);
        }
        if let Some((key, answer)) = self.diff_job.take() {
            changed = true;
            self.apply_diff(key, answer, Some(tx));
        }
        if let Some((key, answer)) = self.activity_job.take() {
            changed = true;
            self.apply_activity(key, answer, Some(tx));
        }
        changed |= self.finish_merge(Some(tx));
        let first_map = self.map.map.is_none();
        if self.map.poll(tx) {
            changed = true;
            if first_map || self.map.needs_fit() {
                self.fit_map(first_map, tx);
            }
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
                    // What the last connection was still fetching doesn't answer for this one.
                    self.sessions_job.cancel();
                    self.turns_job.cancel();
                    self.diff_job.cancel();
                    self.activity_job.cancel();
                    self.turns_error = None;
                    self.diff_error = None;
                    self.activity_error = None;
                    // With nothing to show, the last server's answer says nothing about this one.
                    if self.sessions.is_empty() {
                        self.sessions_loaded = false;
                        self.sessions_error = None;
                    }
                    self.conn = Conn::Live(ep);
                    self.reload();
                }
                Live::Resync => self.resync(),
                Live::Down(why) => self.conn = Conn::Down(why),
                Live::Event(event) => self.on_event(&event),
            }
        }
        changed
    }

    fn on_event(&mut self, event: &Event) {
        // Tool events come often and never change the session list.
        let tool_event = event.kind.starts_with("session.tool.");
        self.dirty.sessions |= !tool_event;
        let Some(selected) = self.selected() else { return };
        let event_session = event.session.as_deref();
        let same_session = event_session == Some(selected.id.as_str());
        let child = event_session.is_some_and(|id| self.current_activity()
            .is_some_and(|a| a.children.contains(id)));
        let same_folder = event_session
            .and_then(|id| self.sessions.iter().find(|s| s.id == id))
            .is_some_and(|s| s.directory == selected.directory);
        let touches_diff = match self.source {
            Source::Working => same_folder,
            Source::Turns(..) => same_session,
        };
        // A finished turn's timeline and diff don't change, so events only refresh a selection
        // that reaches the latest turn (or one of its subagents). This keeps a busy session from
        // re-reading an older turn's whole history on every tool call.
        let follows_latest = self.follows_latest();
        let moved = event.kind == "session.moved";
        let reverted = event.kind.starts_with("session.revert.");
        // Prompts only change when one is delivered or the session moves or is reverted. A load
        // that failed tries again on the next step.
        let prompts = moved || reverted || event.kind == "session.inbox.delivered"
            || (self.turns_error.is_some() && !tool_event);
        self.dirty.turns |= same_session && prompts;
        // A background command can end after a newer prompt, and its edits belong to the older turn.
        let shell = same_session && event.kind == "session.shell.ended";
        self.dirty.activity |= (same_session && (follows_latest || moved)) || child || shell;
        // The agent stopped: a turn it was steered in may have grown, whichever prompt is picked.
        let ended = event.kind == "session.idle" || matches!(event.kind.as_str(),
            "session.execution.succeeded" | "session.execution.failed" | "session.execution.interrupted");
        let diff_event = ended || moved || reverted || matches!(event.kind.as_str(),
            "session.step.ended" | "session.step.failed" | "session.shell.ended" | "session.execution.started");
        let touches_diff = touches_diff && (follows_latest || moved || ended || self.still_growing());
        self.dirty.diff |= ((touches_diff || child) && diff_event) || shell;
    }

    /// The selected turns took prompts while the agent worked. OpenCode counts those as one turn
    /// until it stops, so their diff goes on growing though they aren't the newest.
    fn still_growing(&self) -> bool {
        let Source::Turns(a, b) = self.source else { return false };
        self.turns_ready() && self.selected().is_some_and(|s| {
            s.busy && self.turns.get(a.max(b)).is_some_and(|t| t.created > s.idle)
        })
    }

    /// The selection includes the session's newest turn (uncommitted changes always do).
    fn follows_latest(&self) -> bool {
        match self.source {
            Source::Turns(a, b) => self.turns_ready() && a.max(b) + 1 >= self.turns.len(),
            Source::Working => true,
        }
    }

    /// The live stream reconnected; events sent while it was away are lost. Refresh the session
    /// list, then whatever the selection shows if its session changed or was working.
    fn resync(&mut self) {
        // A list still on its way may be from before the gap.
        self.sessions_job.cancel();
        self.dirty.sessions = true;
        // An empty session's first prompt may have come and gone while the stream was away.
        self.dirty.turns |= self.turns.is_empty() || self.turns_error.is_some();
        let Some((id, updated, idle, busy)) = self.selected().map(|s| (s.id.clone(), s.updated, s.idle, s.busy)) else { return };
        // Kept until a list arrives, so an earlier gap's stamp isn't overwritten.
        if self.before_gap.as_ref().is_none_or(|(before, ..)| *before != id) {
            self.before_gap = Some((id, updated, idle));
        }
        if busy {
            self.dirty.activity = true;
            self.dirty.diff = true;
        }
    }

    /// The first session list after a reconnect: reloads what changed during the gap.
    fn catch_up(&mut self) {
        let Some((id, updated, idle)) = self.before_gap.take() else { return };
        // A run that ends moves only its idle time.
        if self.selected().is_some_and(|s| s.id == id && (s.updated, s.idle) != (updated, idle)) {
            self.dirty.turns = true;
            self.dirty.activity = true;
            self.dirty.diff = true;
        }
    }

    fn apply_activity(&mut self, key: ActKey, answer: Answer<History>, mut tx: Option<&mut Tx>) {
        if self.act_key().as_ref() != Some(&key) {
            return;
        }
        match answer {
            Ok((activity, history, saved)) => {
                // New steps on the timeline already showing grow in at the bottom; a different
                // timeline (another turn) lands at once.
                if let Some(tx) = tx.as_deref_mut()
                    && self.activity_for.as_ref() == Some(&key)
                    && self.activity.as_ref().is_some_and(|old| grew(old, &activity))
                {
                    tx.grow_visible_tail(ACTIVITY_ROWS);
                }
                if let Some(i) = self.edit_pick
                    && self.activity.as_ref().and_then(|a| a.steps.get(i)).map(|s| s.start) != activity.steps.get(i).map(|s| s.start)
                {
                    self.edit_pick = None;
                }
                let unchanged = |i: usize| self.activity.as_ref().and_then(|a| a.steps.get(i))
                    .zip(activity.steps.get(i)).is_some_and(|(a, b)| a.start == b.start && a.kind == b.kind);
                self.run_pick = self.run_pick.filter(|&i| unchanged(i));
                self.preview = self.preview.filter(|&preview| match preview {
                    Preview::Step(i, _) => unchanged(i),
                    Preview::Reply => !activity.said.is_empty(),
                });
                self.history = history.shared();
                self.saved = saved.shared();
                self.merge();
                self.activity = Some(activity);
                self.activity_for = Some(key);
                self.activity_error = None;
                self.display_changes(tx);
            }
            Err(e) => self.activity_error = Some(e),
        }
    }

    /// Applies a loaded list without letting a session drop out for merely not being in it.
    fn apply_listed(&mut self, keep: Option<String>, answer: Answer<Listed>) {
        let Listed { mut sessions, error, gone } = match answer {
            Ok(listed) => listed,
            Err(e) => return self.apply_sessions(Err(e)),
        };
        let listed: HashSet<String> = sessions.iter().map(|s| s.id.clone()).collect();
        let missing = |s: &&Session| !listed.contains(&s.id) && Some(&s.id) != gone.as_ref();
        if error.is_some() {
            // An incomplete list proves nothing about what it leaves out.
            sessions.extend(self.sessions.iter().filter(missing).cloned());
        } else if keep != self.session
            && let Some(selected) = self.selected().filter(missing)
        {
            // Picked while the list was loading, so it wasn't asked about: ask again.
            sessions.push(selected.clone());
            self.dirty.sessions = true;
        }
        // A selected row carried over from before says nothing about what changed during a gap.
        let held = if self.session.as_ref().is_some_and(|id| !listed.contains(id)) { self.before_gap.take() } else { None };
        self.apply_sessions(Ok(sessions));
        self.before_gap = held.or_else(|| self.before_gap.take());
        self.sessions_error = error;
    }

    fn apply_sessions(&mut self, answer: Answer<Vec<Session>>) {
        match answer {
            Ok(sessions) => {
                let before = self.diff_key();
                self.sessions = sessions;
                self.sessions_error = None;
                self.sessions_loaded = true;
                if self.selected().is_none() {
                    self.clear_session();
                    if let Some(first) = self.sessions.first().map(|s| s.id.clone()) {
                        self.select_session(first);
                    }
                } else if self.diff_key() != before {
                    self.clear_changes();
                    self.request_diff();
                }
                self.catch_up();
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
        // A session's first turn is followed like a first load.
        let first_load = !self.turns_ready() || (self.turns.is_empty() && !turns.is_empty());
        let before = self.diff_key();
        // Where the selection's ends were, by message ID, so it survives reordering.
        let ends = match self.source {
            Source::Turns(a, b) => Some((self.turns.get(a).map(|t| t.id.clone()), self.turns.get(b).map(|t| t.id.clone()))),
            Source::Working => None,
        };
        let was_on_latest = matches!(self.source, Source::Turns(a, b) if a == b && b + 1 == self.turns.len());
        // A range that reaches the newest turn (like "all turns") grows to take in new ones.
        let grows = matches!(self.source, Source::Turns(a, b) if a != b && a.max(b) + 1 == self.turns.len());
        self.turns = turns;
        self.turns_for = Some(id.to_owned());
        let find = |id: &Option<String>| id.as_ref().and_then(|id| self.turns.iter().position(|t| &t.id == id));
        let latest = self.turns.len().checked_sub(1);
        self.source = match (first_load || (was_on_latest && !self.turn_pinned), latest, ends) {
            (true, Some(last), _) => Source::Turns(last, last),
            (true, None, _) => Source::Working,
            (false, _, Some((a, b))) => match (find(&a), find(&b), latest) {
                (Some(a), Some(b), Some(last)) if grows && a < b => Source::Turns(a, last),
                (Some(_), Some(b), Some(last)) if grows => Source::Turns(last, b),
                (Some(a), Some(b), _) => Source::Turns(a, b),
                _ => {
                    self.turn_pinned = false;
                    latest.map_or(Source::Working, |last| Source::Turns(last, last))
                }
            },
            (false, _, None) => Source::Working,
        };
        if let Source::Turns(a, _) = self.source {
            self.anchor = a;
        }
        let after = self.diff_key();
        if first_load || after != before {
            // A grown range keeps showing its files (and scroll) until the bigger diff arrives.
            if !grows || first_load {
                self.clear_changes();
            }
            self.request_diff();
        }
    }

    /// Shows `changes` as if they had just loaded for `key` (fixtures and tests).
    pub fn show_changes(&mut self, key: DiffKey, changes: Vec<Change>) {
        self.changes_for = None;
        let loaded = prepare(self.session.as_deref().unwrap_or_default(), changes);
        self.apply_diff(key, Ok(loaded), None);
    }

    /// Applies `changes` as a live refresh of the diff on screen.
    #[cfg(test)]
    pub fn refresh_changes(&mut self, changes: Vec<Change>, tx: &mut Tx) {
        let Some(key) = self.diff_key() else { return };
        let loaded = prepare(self.session.as_deref().unwrap_or_default(), changes);
        self.apply_diff(key, Ok(loaded), Some(tx));
    }

    /// Marks `file` viewed without scrolling (fixtures and tests).
    pub fn mark_viewed_quietly(&mut self, file: usize) {
        if let Some(Some(mark)) = self.marks.get(file).cloned()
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
                if self.changes_for.as_ref() != Some(&key) {
                    // Nothing to keep on screen: the saved edits, if any, are better than nothing.
                    self.snapshot = Loaded::default();
                    self.merged = None;
                    self.cancel_merge();
                    self.changes_for = Some(key);
                    self.display_changes(tx);
                }
                return;
            }
        };
        self.diff_error = None;
        self.snapshot = loaded.shared();
        self.merge();
        self.changes_for = Some(key);
        self.display_changes(tx);
    }

    /// The snapshot covers the session's own folder until the turn's agent first stops. Adds the
    /// saved edits it can't see (see [`merge_saved`]). Until a worker's answer arrives, the last
    /// merge stays.
    fn merge(&mut self) {
        if self.saved.extra.is_empty() || self.snapshot.changes.is_empty() {
            self.cancel_merge();
            self.merged = None;
            return;
        }
        // Patches are shared, so sending them copies no text.
        let scope = self.session.clone().unwrap_or_default();
        let input = (scope, self.snapshot.changes.clone(), self.saved.changes.clone(), self.saved.extra.clone());
        if self.merge_on_worker {
            self.merging = true;
            self.merge_job.request(input, |(scope, own, saved, extra)| merge_saved(&scope, own, saved, extra));
        } else {
            let (scope, own, saved, extra) = input;
            self.merged = Some(merge_saved(&scope, own, saved, extra).shared());
        }
    }

    fn cancel_merge(&mut self) {
        self.merge_job.cancel();
        self.merging = false;
    }

    /// Takes the worker's merge, if it has landed.
    fn finish_merge(&mut self, tx: Option<&mut Tx>) -> bool {
        let Some(merged) = self.merge_job.take() else { return false };
        self.merging = false;
        self.merged = Some(merged.shared());
        self.display_changes(tx);
        true
    }

    fn display_changes(&mut self, tx: Option<&mut Tx>) {
        // Until the first merge lands, the snapshot alone would lack the saved edits, even ones
        // already listed: leave the list as it is.
        if self.merging && self.merged.is_none() && self.edit_pick.is_none() && matches!(self.source, Source::Turns(..)) {
            return;
        }
        let loaded = match &self.merged {
            _ if self.edit_pick.is_some() => &self.history,
            _ if self.using_history() => &self.saved,
            Some(merged) if matches!(self.source, Source::Turns(..)) => merged,
            _ => &self.snapshot,
        };
        // Those the snapshot lacks come after its own. Saved edits alone are all one kind.
        self.extra = if self.using_history() { 0 } else { loaded.extra.len() };
        let range = self.edit_pick.and_then(|i| {
            let steps = &self.activity.as_ref()?.steps;
            let len = steps.get(i)?.patches.len();
            let first: usize = steps[..i].iter().map(|s| s.patches.len()).sum();
            Some(first..first + len)
        }).filter(|r| r.end <= loaded.changes.len() && r.end <= loaded.files.len()).unwrap_or(0..loaded.changes.len());
        if loaded.changes[range.clone()] == self.changes && loaded.marks[range.clone()] == self.marks {
            return; // Nothing new: keep scroll, folds and selection exactly as they are.
        }
        let current = self.changes.get(self.current_file()).cloned();
        // A live refresh keeps the reader where they were: the same lines at the top, selected
        // and opened. Until the list says which rows show again, the last refresh's place stands.
        let last = self.top.take();
        let place = tx.is_some().then(|| {
            let opened = (0..self.changes.len()).filter(|&f| !self.full_files.contains(&self.changes[f].file)
                && self.folded_at_load.get(f).is_some_and(|&n| self.hidden_lines(f) < n));
            (Place::of(&self.diff, opened, last), self.changes.clone())
        });
        self.target = None; // file indexes change with the new list
        self.jump = None;
        if range.len() == loaded.files.len() {
            self.diff.set_shared_files(loaded.files.clone());
        } else {
            self.diff.set_files(loaded.files[range.clone()].to_vec());
        }
        self.changes = loaded.changes[range.clone()].to_vec();
        self.marks = loaded.marks[range.clone()].to_vec();
        self.symbols = loaded.symbols[range].to_vec();
        self.map.changes_replaced();
        if self.map.open {
            self.request_map();
        }
        self.fold_loaded_files();
        let (Some((place, old)), Some(tx)) = (place, tx) else { return };
        let current = current.as_ref().and_then(|file| position(&self.changes, file));
        let changes = &self.changes;
        let now = |i: usize| old.get(i).and_then(|file| position(changes, file));
        place.restore(&mut self.diff, now);
        self.top = place.top.and_then(|(file, lines)| Some((now(file)?, lines)));
        // A live refresh keeps you on the file you were reading.
        if self.diff_shown() {
            self.target = current.map(|file| Target { file, line: None, seen: false });
        }
        if self.diff_on_screen() {
            match &self.top {
                Some(top) => place::scroll(&mut self.diff, top, 0.0, tx),
                // Its file is gone.
                None => if let Some(i) = current {
                    self.diff.scroll_to_file(i, tx);
                },
            }
        }
        self.settling = Some(0);
        tx.wake_after_key(REFRESH_WAKE, Duration::ZERO);
    }

    fn diff_on_screen(&self) -> bool {
        self.preview.is_none() && self.view() != View::Map
    }

    /// The frames after a live refresh, until the list says which rows show (see `NUDGES`).
    fn finish_refresh(&mut self, tx: &mut Tx) -> bool {
        let Some(tried) = self.settling.take() else { return false };
        if !self.diff_on_screen() {
            return false;
        }
        let Some(top) = &self.top else { return false };
        match NUDGES.get(tried).filter(|_| self.diff.visible_rows().is_empty()) {
            Some(&nudge) => {
                place::scroll(&mut self.diff, top, nudge, tx);
                self.settling = Some(tried + 1);
                tx.wake_after_key(REFRESH_WAKE, Duration::ZERO);
            }
            None if tried > 0 => place::scroll(&mut self.diff, top, 0.0, tx),
            None => return false,
        }
        true
    }

    // ---- keys ----

    pub fn on_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
            return self.diff_shown() && self.diff.key(ev, tx);
        }
        // An open Project or Session menu has the keys: arrows move in it, and the review behind
        // stays put. Unhandled keys still reach Rune, so Tab and Enter work.
        if matches!(self.picker, Some(Picker::Project | Picker::Session)) && ev.key != Key::Escape {
            match ev.key {
                Key::Up => tx.focus_previous_in("picker-menu", true),
                Key::Down => tx.focus_next_in("picker-menu", true),
                _ => return false,
            }
            return true;
        }
        match &ev.key {
            Key::Up => self.step_turn(true, ev.mods.shift),
            Key::Down => self.step_turn(false, ev.mods.shift),
            Key::Escape if self.keys_open || self.picker.is_some() => {
                self.keys_open = false;
                self.picker = None;
            }
            Key::Escape if self.preview.is_some() => self.preview = None,
            Key::Escape if self.view() != View::Diff && self.map.pick.is_some() => self.close_details(tx),
            Key::Escape if self.map.open && self.map.focus.is_some() => self.map.set_focus(None, tx),
            Key::Escape if self.view() != View::Diff => self.show(View::Diff, tx),
            Key::Escape if self.map.back => self.back_to_map(tx),
            Key::Escape if self.edit_pick.is_some() => self.pick_edit(None),
            Key::Text(t) => match t.as_str() {
                "j" | "k" if self.preview.is_some() => self.step_result(t == "j"),
                "v" | "s" | "f" | "n" | "p" | "[" | "]" if self.preview.is_some() => return false,
                "v" | "s" | "f" if self.view() == View::Map => return false,
                "j" => self.step_file(true, tx),
                "k" => self.step_file(false, tx),
                "n" | "]" => self.step_hunk(true, tx),
                "p" | "[" => self.step_hunk(false, tx),
                "v" => {
                    let file = self.current_file();
                    self.toggle_viewed(file, tx);
                }
                "s" => self.set_split(self.diff.mode() != DiffMode::Split),
                "m" => self.toggle_map(tx),
                "\\" => self.show(if self.view() == View::Both { View::Map } else { View::Both }, tx),
                "A" if !self.changes.is_empty() => self.show_api(tx),
                "M" => self.symbol_map = !self.symbol_map,
                "f" => self.toggle_context(self.current_file(), tx),
                "u" if self.working_available() => self.select_source(Source::Working),
                "a" => self.select_all_turns(),
                "r" => self.reload(),
                "o" => self.toggle_output(),
                "t" if self.session.is_some() => self.picker = (self.picker != Some(Picker::Turn)).then_some(Picker::Turn),
                "b" => self.toggle_sidebar(tx),
                "-" if !self.sidebar_hidden => self.activity_share = (self.activity_share - 0.1).max(0.0),
                "=" if !self.sidebar_hidden => self.activity_share = (self.activity_share + 0.1).min(1.0),
                "," | "." if !self.sidebar_hidden => {
                    let wider = t == ".";
                    tx.read_layout("work", move |s: &mut State, rect, tx| {
                        if let Some([_, _, width, _]) = rect {
                            s.step_list_width(wider, width, tx);
                        }
                    });
                }
                "?" => self.keys_open = !self.keys_open,
                _ => return self.diff_shown() && self.diff.key(ev, tx),
            },
            _ => return self.diff_shown() && self.diff.key(ev, tx),
        }
        true
    }
}

/// Where `file` is among `changes`: the same change, else the same path.
fn position(changes: &[Change], file: &Change) -> Option<usize> {
    changes.iter().position(|c| c == file).or_else(|| changes.iter().position(|c| c.file == file.file))
}

/// Scrolls Changes to `file`'s row, built or not. The row, not its group: an outline can be taller
/// than the list, and revealing all of it could leave the file's name off screen.
fn reveal_in_list(file: usize, tx: &mut Tx) {
    tx.scroll_into_view_in("files", format!("file-group-{file}/file-head"));
}

/// [`reveal_in_list`] for a list coming back. A hidden list can't scroll: the first layout read
/// runs before the change that shows it, the second once it's laid out.
fn reveal_current_when_shown(tx: &mut Tx) {
    tx.read_layout("files", |_: &mut State, _, tx| {
        tx.read_layout("files", |s: &mut State, _, tx| reveal_in_list(s.current_file(), tx));
    });
}

pub fn wall_clock_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// Parses and folds each patch and computes its viewed mark. Runs on a worker thread.
fn prepare(scope: &str, changes: Vec<Change>) -> Loaded {
    let files: Vec<_> = changes.iter().map(parse).collect();
    // An incomplete diff cannot distinguish a new edit from the one already reviewed.
    let marks = changes.iter().zip(&files).map(|(c, file)| {
        (!c.truncated && !file.binary && !file.hunks.is_empty()).then(|| viewed::mark(scope, &c.file, &c.patch))
    }).collect();
    let symbols = changes
        .iter()
        .map(|c| {
            let mut found = symbols::changed_symbols(&c.file, &c.patch);
            symbols::sort_by_line(&c.patch, &mut found);
            found
        })
        .collect();
    Loaded { changes, files, marks, symbols, repo: None, extra: Vec::new() }
}

/// A timeline, each step's edits ready to show, and the whole turn's.
type History = (Activity, Loaded, Loaded);

fn prepare_history(session: &str, root: &str, activity: Activity, store: Option<&Path>) -> History {
    let patches: Vec<Change> = activity.steps.iter().flat_map(|step| step.patches.iter().cloned()).collect();
    let saved = if activity.saved.is_empty() { work::net(patches.iter().map(|c| (c, false))) } else { activity.saved.clone() };
    let (files, late): (Vec<Change>, Vec<bool>) = saved.into_iter().unzip();
    let unseen = outside_snapshot(Path::new(root), &files);
    let mut recorded = store.map(crate::recorder::known).unwrap_or_default();
    recorded.retain(|dir| !dir.join(".git").exists());
    let extra = late.into_iter().zip(&files).enumerate()
        .filter(|(_, (late, c))| {
            let path = Path::new(root).join(&c.file);
            recorded.iter().any(|dir| path.starts_with(dir))
                || (*late || unseen.contains(&c.file)) && !is_scratch(&path)
        })
        .map(|(i, (late, _))| (i, late)).collect();
    (activity, prepare(session, patches), Loaded { extra, ..prepare(session, files) })
}

/// OpenCode names a diff's files from the top of the repo. The rest of the app, like the session's
/// own edits, names them from its folder, which can be further down, and in full when outside it.
fn from_folder(mut changes: Vec<Change>, directory: &str) -> Vec<Change> {
    let directory = Path::new(directory);
    // Through a symlink, only the real folder shows where it is in the repo.
    let Ok(real) = directory.canonicalize() else { return changes };
    let Some(top) = git_root(&real).filter(|top| *top != real) else { return changes };
    // Name outside files the way the session's folder is spelled, when that leads to the same repo.
    let repo = git_root(directory).filter(|repo| repo.canonicalize().is_ok_and(|r| r == top)).unwrap_or(top);
    let folder = real.strip_prefix(top).unwrap_or(Path::new(""));
    for change in &mut changes {
        let full = repo.join(&change.file);
        change.file = activity::slashed(full.strip_prefix(repo.join(folder)).unwrap_or(&full));
    }
    changes
}

/// The files a snapshot of `root` leaves out: those in another checkout (a worktree, another
/// project) and those Git ignores there.
fn outside_snapshot(root: &Path, patches: &[Change]) -> HashSet<String> {
    let Some(repo) = git_root(root) else { return HashSet::new() };
    let files: HashSet<&str> = patches.iter().map(|c| c.file.as_str()).collect();
    let (here, elsewhere): (Vec<&str>, Vec<&str>) = files.into_iter()
        .partition(|file| root.join(file).parent().and_then(git_root) == Some(repo));
    let mut out: HashSet<String> = elsewhere.into_iter().map(str::to_owned).collect();
    // Also finds edits in a worktree under an ignored folder that has since been removed.
    out.extend(git_ignored(root, &here));
    out
}

fn git_ignored(root: &Path, files: &[&str]) -> Vec<String> {
    let mut ignored = Vec::new();
    let mut batches = vec![files];
    let mut repo_ok = None;
    while let Some(batch) = batches.pop() {
        if batch.is_empty() {
            continue;
        }
        let Some(out) = check_ignore(root, batch) else {
            continue;
        };
        match out.status.code() {
            Some(0) => ignored.extend(
                out.stdout
                    .split(|&b| b == 0)
                    .filter(|name| !name.is_empty())
                    .map(|name| String::from_utf8_lossy(name).into_owned()),
            ),
            // A path through a symlink aborts the batch. Split until that path stands alone.
            Some(128) if batch.len() > 1 => {
                if !*repo_ok.get_or_insert_with(|| check_ignore(root, &["."])
                    .is_some_and(|out| matches!(out.status.code(), Some(0 | 1)))) {
                    break;
                }
                let (left, right) = batch.split_at(batch.len() / 2);
                batches.push(right);
                batches.push(left);
            }
            _ => {}
        }
    }
    ignored
}

fn check_ignore(root: &Path, files: &[&str]) -> Option<std::process::Output> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = git(root)
        .args(["check-ignore", "-z", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let mut names = files.join("\0");
    names.push('\0');
    // Git answers while it reads, so write from another thread or both pipes can fill up.
    let writer = std::thread::spawn(move || stdin.write_all(names.as_bytes()));
    let out = child.wait_with_output();
    let _ = writer.join();
    out.ok()
}

fn working(ep: &Endpoint, session: &str, directory: &str, first: Option<&str>) -> Answer<Loaded> {
    let dir = std::path::Path::new(directory);
    let mut target = directory.to_owned();
    if git_root(dir).is_none() && let Some(first) = first {
        let activity = activity::load_activity(ep, session, first, None, directory)?;
        target = activity.steps.iter().rev()
            .filter(|s| matches!(s.kind, Kind::Edit | Kind::Agent) && s.status == activity::Status::Done)
            .flat_map(|s| &s.files)
            .find_map(|file| {
                let path = dir.join(file);
                git_root(path.parent()?)?.to_str().map(str::to_owned)
            }).ok_or("No Git repository found in this session's edits")?;
    }
    let changes = from_folder(model::load_working_diff(ep, &target)?, &target);
    let mut loaded = prepare(&format!("git:{target}"), changes);
    loaded.repo = (target != directory).then_some(target);
    Ok(loaded)
}

/// Waits `seconds` before the next try, less if a nudge comes (even one sent during the last try) or
/// `changed` says the registration did. True when cut short; None once the app has quit.
fn back_off(nudged: &Receiver<()>, seconds: u64, mut changed: impl FnMut() -> bool) -> Option<bool> {
    for _ in 0..seconds / 2 {
        match nudged.recv_timeout(Duration::from_secs(2)) {
            Ok(()) => {
                while nudged.try_recv().is_ok() {} // Several presses are one try.
                return Some(true);
            }
            Err(RecvTimeoutError::Timeout) if changed() => return Some(true),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
    Some(false)
}

/// Watches for OpenCode until the app quits: finds it, streams its events, and retries when it goes away.
fn spawn_watcher(tx: Sender<Live>, nudged: Receiver<()>, wake: Waker, recorder: Option<Sender<Event>>) {
    let spawned = std::thread::Builder::new().name("opencode-watch".into()).spawn(move || {
        let send = |message: Live| {
            let ok = tx.send(message).is_ok();
            wake();
            ok
        };
        let mut last_down: Option<String> = None;
        let mut announced: Option<Endpoint> = None;
        let mut delay = 2;
        loop {
            let started = Instant::now();
            let registration = client::discover();
            let why = match registration.clone() {
                Ok(ep) => {
                    let mut alive = true;
                    let mut connected = false;
                    let why = ep.stream_events(EVENT_KINDS, STREAM_LIFETIME, |event| {
                        if event.kind == "server.connected" {
                            connected = true;
                            delay = 2;
                            last_down = None;
                            // A routine reconnect to the same server doesn't need a full reload.
                            if announced.as_ref() != Some(&ep) {
                                announced = Some(ep.clone());
                                alive = send(Live::Up(ep.clone()));
                            } else {
                                alive = send(Live::Resync);
                            }
                        } else {
                            if let Some(recorder) = recorder.as_ref().filter(|_| event.tool.is_some()) {
                                let _ = recorder.send(event.clone());
                            }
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
            let wait = delay;
            delay = (delay * 2).min(30);
            match back_off(&nudged, wait, || client::discover() != registration) {
                Some(true) => delay = 2,
                Some(false) => {}
                None => return, // The app has quit.
            }
        }
    });
    if let Err(e) = spawned {
        eprintln!("open-review: couldn't start the OpenCode watcher: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_files_are_named_from_the_session_folder() -> std::io::Result<()> {
        let root = std::env::current_dir()?.join("target").join(format!("test-folder-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".git"))?;
        std::fs::create_dir_all(root.join("pkg/pkg"))?;
        let named = |folder: &Path| {
            let changes = ["pkg/gate.go", "pkg/pkg/gate.go", "web/pay.ts"].map(|file| Change {
                file: file.into(), patch: "".into(), additions: 0, deletions: 0, status: model::Status::Modified, truncated: false,
            });
            from_folder(changes.to_vec(), &folder.to_string_lossy()).into_iter().map(|c| c.file).collect::<Vec<_>>()
        };
        let (top, inside) = (named(&root), named(&root.join("pkg")));
        #[cfg(unix)]
        {
            // A link to the subfolder, from somewhere with no repo above it in its spelling.
            let link = std::env::temp_dir().join(format!("test-folder-link-{}", std::process::id()));
            std::os::unix::fs::symlink(root.join("pkg"), &link)?;
            let linked = named(&link);
            std::fs::remove_file(link)?;
            assert_eq!(linked[..2], inside[..2]);
            assert!(linked[2].ends_with("web/pay.ts") && Path::new(&linked[2]).is_absolute());
        }
        std::fs::remove_dir_all(&root)?;
        assert_eq!(top, ["pkg/gate.go", "pkg/pkg/gate.go", "web/pay.ts"]);
        let outside = activity::slashed(&root.join("web").join("pay.ts"));
        assert_eq!(inside, ["gate.go", "pkg/gate.go", outside.as_str()]);
        Ok(())
    }

    #[test]
    fn changes_width_clamps_to_available_space() {
        let mut s = State::new(Viewed::in_memory());
        assert_eq!(s.list_width(1360.0), 300.0);
        s.set_list_width(10.0, 1360.0);
        assert_eq!(s.list_width(1360.0), 240.0);
        s.set_list_width(2000.0, 1360.0);
        assert_eq!(s.list_width(1360.0), 868.0);
        assert_eq!(s.list_width(960.0), 468.0);
        s.set_list_width(500.0, 960.0);
        assert_eq!(s.list_width(1360.0), 868.0, "pushing against the limit preserves the preferred width");
    }

    #[test]
    fn cancelling_a_width_drag_restores_the_preferred_width() {
        let mut s = State::new(Viewed::in_memory());
        s.set_list_width(520.0, 1360.0);
        s.preview_list_width(350.0);
        assert_eq!(s.list_width(960.0), 350.0);
        s.finish_list_drag(None, 960.0);
        assert_eq!(s.list_width(960.0), 468.0);
        assert_eq!(s.list_width(1360.0), 520.0);
    }

    #[test]
    fn changes_width_reloads_after_saving() -> std::io::Result<()> {
        let path = std::env::temp_dir().join(format!("open-review-test-width-{}.txt", std::process::id()));
        std::fs::write(&path, "NaN")?;
        let mut s = State::new(Viewed::in_memory());
        s.load_list_width(path.clone());
        assert_eq!(s.list_width(1360.0), 300.0);
        s.finish_list_drag(Some(512.0), 1360.0);
        s.preview_list_width(400.0);
        s.finish_list_drag(None, 1360.0);
        s.finish_saving();

        let mut reloaded = State::new(Viewed::in_memory());
        reloaded.load_list_width(path.clone());
        reloaded.finish_saving();
        std::fs::remove_file(path)?;
        assert_eq!(reloaded.list_width(1360.0), 512.0);
        Ok(())
    }

    fn turns(n: usize) -> Vec<Turn> {
        (0..n).map(|i| Turn { id: format!("msg_{i}"), created: i as f64, prompt: format!("turn {i}") }).collect()
    }

    fn session(id: &str) -> Session {
        Session { id: id.into(), title: "t".into(), directory: "/r".into(), root: "/r".into(), workspace: None, updated: 0.0, idle: 0.0, busy: false }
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

    fn event(kind: &str, session: &str) -> Event {
        Event { kind: kind.into(), session: Some(session.into()), tool: None }
    }

    #[test]
    fn events_refresh_only_selections_that_reach_the_latest_turn() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(5)));
        s.dirty = Dirty::default();
        s.on_event(&event("session.step.ended", "ses_1"));
        assert!(s.dirty.activity && s.dirty.diff, "the latest turn follows the agent");

        s.click_turn(1, false);
        s.dirty = Dirty::default();
        s.on_event(&event("session.tool.success", "ses_1"));
        s.on_event(&event("session.step.ended", "ses_1"));
        assert!(!s.dirty.activity && !s.dirty.diff, "a finished turn doesn't change");
        assert!(!s.dirty.turns && s.dirty.sessions, "steps don't change the prompts");
        s.on_event(&event("session.inbox.delivered", "ses_1"));
        assert!(s.dirty.turns, "a delivered prompt does");

        s.click_turn(4, true);
        s.dirty = Dirty::default();
        s.on_event(&event("session.step.ended", "ses_1"));
        assert!(s.dirty.activity && s.dirty.diff, "a range up to the latest turn follows it");

        s.click_turn(1, false);
        s.dirty = Dirty::default();
        s.on_event(&event("session.moved", "ses_1"));
        assert!(s.dirty.activity && s.dirty.diff, "a move refreshes any selection");
    }

    #[test]
    fn a_reconnect_refreshes_what_events_may_have_missed() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(2)));
        s.dirty = Dirty::default();
        s.resync();
        assert!(s.dirty.sessions && !s.dirty.turns, "first only the list");
        s.apply_sessions(Ok(vec![session("ses_1")]));
        assert!(!s.dirty.turns && !s.dirty.diff, "nothing happened meanwhile");

        // A whole turn ran during the gap, and the first list after it failed.
        s.resync();
        s.apply_sessions(Err("timed out".into()));
        s.resync();
        s.apply_sessions(Ok(vec![Session { updated: 9.0, ..session("ses_1") }]));
        assert!(s.dirty.turns && s.dirty.activity && s.dirty.diff);

        // A run that only stopped meanwhile.
        s.dirty = Dirty::default();
        s.resync();
        s.apply_sessions(Ok(vec![Session { updated: 9.0, idle: 10.0, ..session("ses_1") }]));
        assert!(s.dirty.turns && s.dirty.diff);

        // A list that stops early carries the old row over, which says nothing either way.
        s.dirty = Dirty::default();
        s.resync();
        s.apply_listed(Some("ses_1".into()), list(&["ses_2"], Some("timed out"), None));
        assert!(!s.dirty.turns);
        s.apply_listed(Some("ses_1".into()), Ok(Listed { sessions: vec![Session { updated: 12.0, ..session("ses_1") }], error: None, gone: None }));
        assert!(s.dirty.turns && s.dirty.activity && s.dirty.diff);

        s.sessions[0].busy = true;
        s.dirty = Dirty::default();
        s.resync();
        assert!(s.dirty.activity && s.dirty.diff, "a busy one may have changed files meanwhile");
    }

    #[test]
    fn reverts_and_shell_commands_refresh_the_screen() {
        for kind in ["session.revert.staged", "session.revert.cleared", "session.revert.committed", "session.shell.ended", "session.step.failed"] {
            assert!(EVENT_KINDS.contains(&kind), "{kind}");
            let mut s = with_session();
            s.apply_turns("ses_1", Ok(turns(2)));
            s.dirty = Dirty::default();
            s.on_event(&event(kind, "ses_1"));
            assert!(s.dirty.activity && s.dirty.diff, "{kind}");
            assert_eq!(s.dirty.turns, kind.contains("revert"), "{kind}");
        }
        // A background command can finish after a newer prompt.
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(2)));
        s.click_turn(0, false);
        s.dirty = Dirty::default();
        s.on_event(&event("session.shell.ended", "ses_1"));
        assert!(s.dirty.activity && s.dirty.diff, "an older turn");
    }

    #[test]
    fn a_turn_steered_while_busy_keeps_refreshing() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(3)));
        s.click_turn(1, false);
        // The agent last stopped before turn 1: turns 1 and 2 are one run.
        (s.sessions[0].busy, s.sessions[0].idle) = (true, 0.5);
        s.dirty = Dirty::default();
        s.on_event(&event("session.step.ended", "ses_1"));
        assert!(s.dirty.diff);
        // It stopped after turn 1, which is finished.
        s.sessions[0].idle = 1.5;
        s.dirty = Dirty::default();
        s.on_event(&event("session.step.ended", "ses_1"));
        assert!(!s.dirty.diff);
        // The run's end refreshes whatever is picked, in case the list already says it stopped.
        for kind in ["session.idle", "session.execution.succeeded"] {
            s.dirty = Dirty::default();
            s.on_event(&event(kind, "ses_1"));
            assert!(s.dirty.diff, "{kind}");
        }
    }

    #[test]
    fn a_failed_turns_load_tries_again_on_the_next_step() {
        let mut s = with_session();
        s.apply_turns("ses_1", Err("timed out".into()));
        s.dirty = Dirty::default();
        s.on_event(&event("session.step.ended", "ses_1"));
        assert!(s.dirty.turns);
    }

    #[test]
    fn one_activity_at_a_time_and_back_to_the_same_diff() {
        let mut s = with_session();
        crate::fixture::demo(&mut s);
        let changes = s.changes.clone();
        s.inspect(1);
        s.step_result(false);
        assert_eq!(s.preview, Some(Preview::Step(1, 0)));
        s.step_result(true);
        assert_eq!(s.preview, Some(Preview::Step(1, 1)));
        s.preview = Some(Preview::Reply);
        s.step_result(true);
        assert_eq!(s.preview, Some(Preview::Reply));
        s.toggle_output();
        assert_eq!(s.preview, Some(Preview::Step(5, 0)));
        s.toggle_output();
        assert_eq!(s.preview, None);
        assert_eq!(s.changes, changes);
        s.pick_edit(Some(2));
        s.inspect(1);
        s.pick_edit(Some(2));
        assert_eq!(s.preview, None);
        assert_eq!(s.edit_pick, Some(2));
    }

    #[test]
    fn first_turns_load_selects_the_latest_turn() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(3)));
        assert_eq!(s.source, Source::Turns(2, 2));
        assert_eq!(s.diff_key(), Some(DiffKey::Turns { session: "ses_1".into(), from: "msg_2".into(), to: "msg_2".into() }));
    }

    #[test]
    fn the_first_prompt_of_an_empty_session_is_followed() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(Vec::new()));
        s.show_changes(s.diff_key().unwrap(), vec![change("a.rs")]);
        s.apply_turns("ses_1", Ok(Vec::new()));
        assert!(s.source == Source::Working && s.changes.len() == 1, "still empty, so nothing reloads");
        s.apply_turns("ses_1", Ok(turns(1)));
        assert_eq!(s.source, Source::Turns(0, 0));
    }

    fn list(ids: &[&str], error: Option<&str>, gone: Option<&str>) -> Answer<Listed> {
        Ok(Listed { sessions: ids.iter().map(|id| session(id)).collect(), error: error.map(Into::into), gone: gone.map(Into::into) })
    }

    #[test]
    fn an_incomplete_list_drops_only_what_the_server_lost() {
        let mut s = with_session();
        s.sessions.push(session("ses_old"));
        s.select_session("ses_old".into());
        s.apply_listed(Some("ses_old".into()), list(&["ses_2"], Some("timed out"), None));
        assert_eq!(s.sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["ses_2", "ses_1", "ses_old"]);
        assert!(s.session.as_deref() == Some("ses_old") && s.sessions_error.as_deref() == Some("timed out"));
        s.apply_listed(Some("ses_old".into()), list(&["ses_2"], Some("timed out"), Some("ses_old")));
        assert!(s.session.as_deref() == Some("ses_2") && s.sessions.len() == 2);
        // At startup there is nothing older to keep; the pages that loaded are usable.
        let mut s = State::new(Viewed::in_memory());
        s.apply_listed(None, list(&["ses_1"], Some("OpenCode answered 500"), None));
        assert!(s.session.as_deref() == Some("ses_1") && s.sessions_error.is_some());
    }

    #[test]
    fn a_reconnect_looks_for_an_empty_sessions_first_prompt() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(Vec::new()));
        s.dirty = Dirty::default();
        s.resync();
        assert!(s.dirty.turns);
    }

    #[test]
    fn a_session_picked_while_the_list_loads_is_not_dropped() {
        let mut s = with_session();
        s.sessions.push(session("ses_old"));
        s.select_session("ses_old".into());
        s.apply_listed(Some("ses_1".into()), list(&["ses_1"], None, None));
        assert!(s.session.as_deref() == Some("ses_old") && s.dirty.sessions);
        // Asked about and still missing: it is gone.
        s.apply_listed(Some("ses_old".into()), list(&["ses_1"], None, Some("ses_old")));
        assert_eq!(s.session.as_deref(), Some("ses_1"));
    }

    #[test]
    fn pin_tracks_the_message_until_following_resumes() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(3)));
        s.toggle_pin();
        let mut moved = turns(4);
        moved.remove(0);
        s.apply_turns("ses_1", Ok(moved));
        assert_eq!(s.source, Source::Turns(1, 1));
        assert_eq!(s.act_key().unwrap().until.as_deref(), Some("msg_3"));
        s.toggle_pin();
        assert_eq!(s.source, Source::Turns(2, 2));
        s.apply_turns("ses_1", Ok(turns(5)));
        assert_eq!(s.source, Source::Turns(4, 4));
        s.toggle_pin();
        s.click_turn(1, false);
        assert!(!s.turn_pinned);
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
    fn a_new_turn_keeps_the_old_timeline_until_its_own_loads() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(3)));
        s.show_activity(Activity { said: "turn 2".into(), ..Activity::default() });
        s.apply_turns("ses_1", Ok(turns(4)));
        s.pump();
        assert!(s.current_activity().is_none(), "turn 3's timeline hasn't loaded");
        assert_eq!(s.shown_activity().map(|a| a.said.as_str()), Some("turn 2"), "turn 2's stays on screen");
        assert!(s.activity_is_stale(), "its rows take no clicks");

        s.show_activity(Activity { said: "turn 3".into(), ..Activity::default() });
        assert_eq!(s.shown_activity().map(|a| a.said.as_str()), Some("turn 3"));
        assert!(!s.activity_is_stale());

        // Another session never shows this one's timeline.
        s.sessions.push(Session { id: "ses_2".into(), ..session("ses_2") });
        s.select_session("ses_2".into());
        s.apply_turns("ses_2", Ok(turns(1)));
        s.pump();
        assert!(s.shown_activity().is_none());
    }

    #[test]
    fn a_jump_target_is_the_current_file_until_it_scrolls_away() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(1)));
        let key = s.diff_key().unwrap();
        s.show_changes(key, vec![change("a.rs"), change("b.rs"), change("c.rs")]);
        assert_eq!(s.current_file(), 0);
        // Jumped to c.rs's line 1; the reveal hasn't drawn yet, so it's current regardless.
        s.target = Some(Target { file: 2, line: Some(LineRef::new(Side::New, 1)), seen: false });
        assert_eq!(s.current_file(), 2, "not the file at the top of the diff");
        // Once seen, a target that's off screen hands back to the top of the diff.
        s.target = Some(Target { file: 2, line: None, seen: true });
        assert_eq!(s.current_file(), 0, "no rows laid out in a test, so it's off screen");
        assert!(s.on_visible_rows(), "an off-screen seen target is dropped");
        assert_eq!(s.target, None);
        // A stale index after the list shrank is ignored.
        s.target = Some(Target { file: 9, line: None, seen: false });
        assert_eq!(s.current_file(), 0);
    }

    #[test]
    fn the_current_line_is_a_line_target_in_the_current_file() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(1)));
        let key = s.diff_key().unwrap();
        s.show_changes(key, vec![change("a.rs"), change("b.rs")]);
        let at = LineRef::new(Side::Old, 12);
        s.target = Some(Target { file: 1, line: Some(at), seen: false });
        assert_eq!(s.current_line(), Some((1, at)));
        s.target = Some(Target { file: 1, line: None, seen: false });
        assert_eq!(s.current_line(), None, "a file jump has no line");
        s.target = Some(Target { file: 1, line: Some(at), seen: true });
        assert_eq!(s.current_line(), None, "scrolled away: the top of the diff is current again");
    }

    /// A patch the way OpenCode sends it: the whole 40-line file, one line changed in the middle.
    fn whole_change(file: &str) -> Change {
        let mut patch = format!("--- a/{file}\n+++ b/{file}\n@@ -1,40 +1,40 @@\n");
        for i in 1..=40 {
            if i == 20 {
                patch.push_str("-old\n+new\n");
            } else {
                patch.push_str(&format!(" line {i}\n"));
            }
        }
        Change { file: file.into(), patch: patch.into(), additions: 1, deletions: 1, status: model::Status::Modified, truncated: false }
    }

    #[test]
    fn full_file_opens_and_folds_one_file_and_survives_reloads() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(1)));
        let key = s.diff_key().unwrap();
        s.show_changes(key.clone(), vec![whole_change("a.rs"), whole_change("b.rs"), change("c.rs")]);
        assert!(s.hidden_lines(0) > 0 && s.hidden_lines(1) > 0, "folded to context by default");
        assert_eq!(s.context_action(0), Some(Context::ShowAll));
        assert_eq!(s.context_action(2), None, "a one-line file has nothing to fold");

        s.show_all_context(1);
        assert_eq!((s.hidden_lines(0) > 0, s.hidden_lines(1)), (true, 0));
        assert_eq!(s.context_action(1), Some(Context::ChangesOnly));
        s.show_all_context(0);
        // Folding a.rs back leaves b.rs open.
        s.changes_only(0);
        assert_eq!((s.hidden_lines(0) > 0, s.hidden_lines(1)), (true, 0));
        assert_eq!(s.context_action(0), Some(Context::ShowAll));

        // A live reload with new content keeps b.rs open, by path.
        let mut b = whole_change("b.rs");
        b.patch = b.patch.replace("line 3\n", "line three\n").into();
        s.show_changes(key, vec![whole_change("a.rs"), b]);
        assert_eq!((s.hidden_lines(0) > 0, s.hidden_lines(1)), (true, 0));
        assert_eq!(s.context_action(1), Some(Context::ChangesOnly), "still knows b.rs had folded lines");
    }

    #[test]
    fn all_turns_takes_in_new_turns_and_keeps_its_files_meanwhile() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(3)));
        s.select_all_turns();
        let key = s.diff_key().unwrap();
        s.show_changes(key, vec![change("a.rs")]);
        s.apply_turns("ses_1", Ok(turns(4)));
        assert_eq!(s.source, Source::Turns(0, 3));
        assert_eq!(s.diff_key(), Some(DiffKey::Turns { session: "ses_1".into(), from: "msg_0".into(), to: "msg_3".into() }));
        assert_eq!(s.changes, [change("a.rs")], "the old files stay until the new diff loads");
    }

    #[test]
    fn a_range_ending_at_the_latest_turn_grows_from_either_end() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(5)));
        s.click_turn(4, false);
        s.click_turn(2, true); // anchor on the latest, extended down
        s.apply_turns("ses_1", Ok(turns(6)));
        assert_eq!(s.source, Source::Turns(5, 2));
        s.click_turn(1, false);
        s.click_turn(3, true); // ends before the latest: stays put
        s.apply_turns("ses_1", Ok(turns(7)));
        assert_eq!(s.source, Source::Turns(1, 3));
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
    fn a_dropped_connection_ends_live_but_keeps_what_was_loaded() {
        let mut s = with_session();
        s.sessions[0].busy = true;
        s.apply_turns("ses_1", Ok(turns(2)));
        assert!(s.live_now());
        s.conn = Conn::Down("OpenCode is not running".into());
        assert!(!s.live_now() && s.busy_on_latest());
        assert_eq!(s.turns.len(), 2);
    }

    #[test]
    fn reload_while_down_asks_the_watcher_to_try_now() {
        let (nudge, nudged) = channel();
        let mut s = with_session();
        s.nudge = Some(nudge);
        s.reload();
        assert!(nudged.try_recv().is_err());
        s.conn = Conn::Down("OpenCode is not running".into());
        s.reload();
        assert!(nudged.try_recv().is_ok());
    }

    #[test]
    fn a_nudge_sent_during_an_attempt_cuts_the_next_wait_short() {
        let (nudge, nudged) = channel();
        nudge.send(()).unwrap();
        nudge.send(()).unwrap();
        assert_eq!(back_off(&nudged, 30, || false), Some(true));
        assert!(nudged.try_recv().is_err(), "two presses are one try");
        drop(nudge);
        assert_eq!(back_off(&nudged, 30, || false), None);
    }

    #[test]
    fn an_answer_still_coming_from_the_last_connection_is_dropped() {
        let (tx, rx) = channel();
        let mut s = State::new(Viewed::in_memory());
        s.live = Some(rx);
        s.sessions_job.request((), |()| (None, Err("old server".into())));
        while s.sessions_job.is_pending() {
            std::thread::yield_now();
        }
        tx.send(Live::Up(Endpoint::local("http://127.0.0.1:1".into()))).unwrap();
        s.drain_live();
        assert!(s.sessions_job.take().is_none() && s.sessions_loading());
    }

    #[test]
    fn a_new_turn_that_fails_to_load_in_an_outage_keeps_the_earlier_timeline() {
        let (tx, rx) = channel();
        let mut s = State::new(Viewed::in_memory());
        crate::fixture::demo(&mut s);
        s.live = Some(rx);
        s.source = Source::Turns(1, 1);
        let key = s.act_key().unwrap();
        // The request's failure can be heard before or after the watcher's.
        s.apply_activity(key.clone(), Err("refused".into()), None);
        tx.send(Live::Down("OpenCode is not running".into())).unwrap();
        s.drain_live();
        assert!(s.activity_is_stale() && s.refresh_error().is_none());
        s.apply_activity(key, Err("refused".into()), None);
        assert!(s.activity_is_stale() && s.refresh_error().is_none());
        tx.send(Live::Up(Endpoint::local("http://127.0.0.1:1".into()))).unwrap();
        s.drain_live();
        assert!(s.activity_error.is_none() && s.activity_is_stale(), "held until the new answer");
    }

    #[test]
    fn sessions_are_loading_until_the_first_list_arrives() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut s = State::new(Viewed::in_memory());
        s.live = Some(rx);
        let up = || Live::Up(Endpoint::local("http://127.0.0.1:1".into()));
        tx.send(up()).unwrap();
        s.drain_live();
        assert!(s.sessions_loading());
        s.apply_sessions(Err("boom".into()));
        assert!(!s.sessions_loading(), "the error shows instead");
        s.apply_sessions(Ok(vec![]));
        assert!(!s.sessions_loading(), "an empty list is real once it has arrived");
        tx.send(up()).unwrap();
        s.drain_live();
        assert!(s.sessions_loading(), "another server with nothing to show yet");
        s.apply_sessions(Err("boom".into()));
        tx.send(up()).unwrap();
        s.drain_live();
        assert!(s.sessions_loading() && s.sessions_error.is_none(), "an old error doesn't outlive its connection");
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
    fn incomplete_patches_cannot_be_marked_viewed() -> Result<(), &'static str> {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(1)));
        let key = s.diff_key().ok_or("missing turn diff")?;
        let missing = Change { patch: "".into(), ..change("binary.png") };
        let binary = Change { patch: "Binary files differ\n".into(), ..change("image.png") };
        let truncated = Change { truncated: true, ..change("large.rs") };
        // Marks saved by earlier versions must not fold a missing or partial change.
        for c in [&missing, &binary, &truncated] {
            assert!(s.viewed.toggle(viewed::mark("ses_1", &c.file, &c.patch)));
        }
        s.show_changes(key, vec![missing, binary, truncated, change("complete.rs")]);
        assert_eq!(s.viewed_count(), 0);
        let mut tx = Tx::default();
        for i in 0..4 {
            s.toggle_viewed(i, &mut tx);
        }
        assert_eq!(s.viewed_count(), 1);
        assert!(s.is_viewed(3) && s.diff.collapsed(3));
        assert!((0..3).all(|i| !s.is_viewed(i) && !s.diff.collapsed(i)));
        Ok(())
    }

    /// Folding in one pass lands on the same rows as folding file by file, whichever files are
    /// viewed or shown in full (the first and last included).
    #[test]
    fn a_load_folds_viewed_files_and_keeps_full_ones_open() {
        let names = ["a.rs", "b.rs", "c.rs", "d.rs"];
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(1)));
        let key = s.diff_key().unwrap();
        s.show_changes(key.clone(), names.map(whole_change).to_vec());
        for i in [0, 3] {
            s.mark_viewed_quietly(i);
        }
        s.show_all_context(1);
        let one_by_one = s.diff.row_count();
        s.clear_changes();
        s.show_changes(key.clone(), names.map(whole_change).to_vec());
        assert_eq!(names.iter().enumerate().map(|(i, _)| s.diff.collapsed(i)).collect::<Vec<_>>(), [true, false, false, true]);
        assert_eq!((s.hidden_lines(1), s.hidden_lines(2) > 0), (0, true));
        assert_eq!((s.diff.only(), s.diff.row_count()), (None, one_by_one));

        // A live refresh that adds a file keeps the folds and the file being read.
        let mut tx = Tx::default();
        s.go_to_file(2, &mut tx);
        let mut more = vec![whole_change("0.rs")];
        more.extend(names.map(whole_change));
        s.apply_diff(key, Ok(prepare("ses_1", more)), Some(&mut tx));
        assert!(s.jump.is_none());
        assert_eq!(s.changes[s.current_file()].file, "c.rs");
        assert_eq!((0..5).map(|i| s.diff.collapsed(i)).collect::<Vec<_>>(), [false, true, false, false, true]);
        assert_eq!((s.diff.only(), s.hidden_lines(2)), (None, 0));
    }

    #[test]
    fn an_empty_snapshot_uses_each_saved_edit_and_selections_survive_refresh() {
        for diff_first in [true, false] {
            let mut s = with_session();
            s.apply_turns("ses_1", Ok(turns(2)));
            let key = s.diff_key().unwrap();
            let mut a = Activity::default();
            for (i, path) in ["a.rs", "b.rs", "a.rs"].into_iter().enumerate() {
                let mut step = activity::made_up(Kind::Edit, "Edited", "", activity::Status::Done, i as f64, &[path]);
                step.patches.push(change(path));
                a.steps.push(step);
            }
            if diff_first {
                s.show_changes(key.clone(), vec![]);
            }
            s.show_activity(a.clone());
            if !diff_first {
                s.show_changes(key.clone(), vec![]);
            }
            assert!(s.using_history());
            assert_eq!(s.changes.iter().map(|c| c.file.as_str()).collect::<Vec<_>>(), ["a.rs", "b.rs", "a.rs"], "the second doesn't follow from the first");
            s.pick_edit(Some(1));
            s.show_changes(key, vec![change("snapshot.rs")]);
            s.show_activity(a);
            assert_eq!(s.changes, [change("b.rs")]);
            s.pick_edit(None);
            assert_eq!(s.changes, [change("snapshot.rs")]);
            s.pick_edit(Some(0));
            s.click_turn(0, false);
            assert!(s.changes.is_empty() && s.edit_pick.is_none());
        }
    }

    /// Edits in a worktree, in an ignored folder or after the turn's diff stopped join the
    /// snapshot's files. The rest are in the snapshot already, and scratch files stay out.
    #[test]
    fn a_snapshot_gains_the_edits_it_cannot_see() -> std::io::Result<()> {
        let base = std::env::current_dir()?.join("target").join(format!("test-extra-{}", std::process::id()));
        let (root, tree) = (base.join("repo"), base.join("feature"));
        std::fs::create_dir_all(&tree)?;
        std::fs::create_dir_all(&root)?;
        std::fs::write(tree.join(".git"), "gitdir: elsewhere")?;
        let init = std::process::Command::new("git").args(["init", "-q"]).current_dir(&root).status()?;
        assert!(init.success());
        std::fs::write(root.join(".gitignore"), "/gone/\n")?;

        let mut s = with_session();
        s.sessions[0].directory = root.to_str().unwrap().into();
        s.apply_turns("ses_1", Ok(turns(1)));
        let key = s.diff_key().unwrap();
        let outside = tree.join("b.rs").to_str().unwrap().to_owned();
        let scratch = std::env::temp_dir().join("probe.rs").to_str().unwrap().to_owned();
        let whole = |file: &str, before: &str, after: &str| work::change(file, Some(before), Some(after)).unwrap();
        let saved = [(change("undone.rs"), false), (change(&outside), false), (change("gone/c.rs"), true), (change(&scratch), true), (whole("a.rs", "b\n", "c\n"), true)];
        let a = Activity { saved: saved.to_vec(), ..Activity::default() };
        s.show_activity(a.clone());
        s.show_changes(key.clone(), vec![whole("a.rs", "a\n", "b\n")]);
        let files = |s: &State| s.changes.iter().map(|c| c.file.clone()).collect::<Vec<_>>();
        assert_eq!(files(&s), ["a.rs", &outside, "gone/c.rs"]);
        assert_eq!(s.changes[0], whole("a.rs", "a\n", "c\n"), "one row, from the first text to the last");
        assert_eq!((s.extra, s.diff.files().len(), s.symbols.len()), (2, 3, 3));
        // Either answer can come first, and a live refresh keeps them.
        s.show_activity(a);
        s.show_changes(key.clone(), vec![whole("a.rs", "a\n", "b\n"), change("z.rs")]);
        assert_eq!(files(&s), ["a.rs", "z.rs", &outside, "gone/c.rs"]);
        s.show_changes(key, vec![whole("a.rs", "c\n", "b\n"), change("z.rs")]);
        assert_eq!(files(&s), ["z.rs", &outside, "gone/c.rs"], "undone after the snapshot");
        s.select_source(Source::Working);
        assert_eq!(s.extra, 0);
        std::fs::remove_dir_all(base)
    }

    #[test]
    #[cfg(unix)]
    fn a_snapshot_gains_recorded_edits_from_removed_temporary_worktrees() -> std::io::Result<()> {
        let base = std::env::current_dir()?.join("target").join(format!("test-recorded-extra-{}", std::process::id()));
        let store = base.join("store");
        let entry = store.join("entry");
        std::fs::create_dir_all(&entry)?;
        let temp = format!("/tmp/test-recorded-extra-{}", std::process::id());
        std::fs::write(entry.join("checkout"), &temp)?;
        let file = format!("{temp}/a.rs");
        let scratch = format!("{temp}-scratch/a.rs");
        assert!(is_scratch(Path::new(&file)));
        let activity = Activity { saved: vec![(change(&file), false), (change(&scratch), true)], ..Activity::default() };
        let (_, _, saved) = prepare_history("ses_1", base.to_str().unwrap(), activity, Some(&store));
        assert_eq!(saved.extra, [(0, false)]);
        std::fs::remove_dir_all(base)
    }

    #[test]
    fn saved_edits_alone_are_counted_once() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(1)));
        let key = s.diff_key().unwrap();
        s.show_activity(Activity { saved: vec![(change("a.rs"), true)], ..Activity::default() });
        s.show_changes(key, vec![]);
        assert!(s.using_history());
        assert_eq!((s.changes.len(), s.extra), (1, 0));
    }

    #[test]
    fn merging_on_a_worker_keeps_the_last_merge_until_the_new_one_lands() {
        let change = |file: &str| work::change(file, None, Some("a\n")).unwrap();
        let mut s = State::new(Viewed::in_memory());
        crate::fixture::demo(&mut s);
        s.merge_job.set_waker(std::sync::Arc::new(|| {}));
        s.merge_on_worker = true;
        let key = s.diff_key().unwrap();
        s.show_changes(key.clone(), vec![change("own.rs")]);
        s.saved = Loaded { extra: vec![(0, false)], ..prepare("", vec![change("saved.rs")]) }.shared();
        let land = |s: &mut State| {
            let started = Instant::now();
            loop {
                if s.finish_merge(None) {
                    break;
                }
                assert!(started.elapsed() < Duration::from_secs(10), "no merge");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        s.merge();
        assert!(s.merged.is_none(), "nothing merged on this thread");
        land(&mut s);
        assert_eq!((s.changes.len(), s.extra, s.diff.files().len()), (2, 1, 2));
        // A newer snapshot waits for its merge rather than dropping the saved file meanwhile.
        s.show_changes(key.clone(), vec![change("own.rs"), change("more.rs")]);
        assert_eq!(s.changes.len(), 2);
        land(&mut s);
        assert_eq!((s.changes.len(), s.extra), (3, 1));
        // Saved edits on their own (no snapshot yet) stay listed while their first merge with one runs.
        s.show_changes(key.clone(), Vec::new());
        assert_eq!((s.using_history(), s.changes.len()), (true, 1));
        s.show_changes(key.clone(), vec![change("own.rs")]);
        assert_eq!(s.changes.iter().map(|c| c.file.as_str()).collect::<Vec<_>>(), ["saved.rs"]);
        land(&mut s);
        assert_eq!(s.changes.iter().map(|c| c.file.as_str()).collect::<Vec<_>>(), ["own.rs", "saved.rs"]);
        // And a first load shows the whole list at once.
        s.clear_changes();
        s.saved = Loaded { extra: vec![(0, false)], ..prepare("", vec![change("saved.rs")]) }.shared();
        s.show_changes(key.clone(), vec![change("own.rs")]);
        assert!(s.changes.is_empty() && s.merging);
        land(&mut s);
        assert_eq!(s.changes.len(), 2);
        // A merge under way for a selection that's gone is dropped.
        s.merge();
        s.clear_changes();
        std::thread::sleep(Duration::from_millis(50));
        assert!(!s.finish_merge(None) && !s.merging && s.merged.is_none() && s.changes.is_empty());
    }

    #[test]
    fn merging_keeps_every_saved_edit_that_doesnt_join() {
        let whole = |file: &str, before: &str, after: &str| work::change(file, Some(before), Some(after)).unwrap();
        let (own, other) = (whole("a.rs", "a\n", "b\n"), whole("b.rs", "a\n", "b\n"));
        let back = whole("a.rs", "b\n", "a\n");
        let apart = whole("b.rs", "x\n", "y\n");
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(1)));
        let key = s.diff_key().unwrap();
        // Something else changed each file in between, so neither pair of saved rows follows on.
        let saved = [&back, &back, &apart].map(|c| (c.clone(), true));
        s.show_activity(Activity { saved: saved.to_vec(), ..Activity::default() });
        s.show_changes(key.clone(), vec![own, other.clone()]);
        assert_eq!(s.changes, [other.clone(), back, apart.clone()], "put back, then put back again");
        assert_eq!((s.extra, s.diff.files().len()), (2, 3));
        // A row of its own can be joined and undone like any other.
        let saved = [apart, whole("b.rs", "y\n", "x\n")].map(|c| (c, true));
        s.show_activity(Activity { saved: saved.to_vec(), ..Activity::default() });
        s.show_changes(key, vec![other.clone()]);
        assert_eq!((s.changes.clone(), s.extra), (vec![other], 0));
    }

    #[test]
    fn saved_edits_stand_in_for_a_diff_that_fails() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(1)));
        let key = s.diff_key().unwrap();
        let mut step = activity::made_up(Kind::Edit, "Edited", "", activity::Status::Done, 1.0, &["a.rs"]);
        step.patches.push(change("a.rs"));
        s.show_activity(Activity { steps: vec![step], ..Activity::default() });
        s.apply_diff(key.clone(), Err("OpenCode answered 500".into()), None);
        assert_eq!(s.changes, [change("a.rs")]);
        assert!(s.diff_error.is_some(), "and it still says so");
        s.show_changes(key.clone(), vec![change("b.rs")]);
        s.apply_diff(key, Err("boom".into()), None);
        assert_eq!(s.changes, [change("b.rs")], "a failed refresh keeps the diff on screen");
    }

    #[test]
    fn a_subagents_events_refresh_the_turn_that_called_it() {
        let mut s = with_session();
        s.apply_turns("ses_1", Ok(turns(2)));
        s.click_turn(0, false);
        s.show_activity(Activity { children: HashSet::from(["ses_nested".to_owned()]), ..Activity::default() });
        s.dirty = Dirty::default();
        s.on_event(&event("session.tool.success", "ses_nested"));
        assert!(s.dirty.activity && !s.dirty.diff);
        s.on_event(&event("session.execution.succeeded", "ses_nested"));
        assert!(s.dirty.diff);
        s.dirty = Dirty::default();
        s.on_event(&event("session.tool.success", "ses_stranger"));
        assert!(!s.dirty.activity);
    }

    #[test]
    #[cfg(unix)]
    fn ignored_saved_edits_survive_a_path_beyond_a_symlink() {
        let root = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("test-ignore-links-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert!(git(&root).args(["init", "-q"]).status().unwrap().success());
        std::fs::write(root.join(".gitignore"), "ignored/\n").unwrap();
        std::os::unix::fs::symlink("ignored", root.join("link")).unwrap();
        for names in [
            ["ignored/a", "link/x", "ignored/b"],
            ["link/x", "ignored/a", "ignored/b"],
        ] {
            assert_eq!(git_ignored(&root, &names), ["ignored/a", "ignored/b"]);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn working_ignores_saved_turn_patches_even_when_git_is_clean() {
        let mut s = State::new(Viewed::in_memory());
        crate::fixture::demo(&mut s);
        s.select_source(Source::Working);
        s.show_changes(s.diff_key().unwrap(), vec![]);
        assert!(s.changes.is_empty());
        s.pick_edit(Some(2));
        assert_eq!(s.changes.len(), 3);
        s.pick_edit(Some(2));
        assert!(s.changes.is_empty());
    }

    #[test]
    fn remote_workspaces_have_no_uncommitted_source() {
        let mut s = with_session();
        s.sessions[0].workspace = Some("wrk_1".into());
        assert!(!s.working_available());
        assert_eq!(s.diff_key(), None);
    }

    /// A moved session with parent and child edits, originally started outside Git.
    #[test]
    #[ignore]
    fn recorded_cross_project_edits() {
        let session = std::env::var("OPENCODE_SESSION_ID").unwrap();
        let old_dir = std::env::var("OPEN_REVIEW_ORIGINAL_DIR").unwrap();
        let ep = client::discover().unwrap();
        let turns = model::load_turns(&ep, &session, &[]).unwrap();
        let first = &turns[0].id;
        let last = &turns.last().unwrap().id;
        let repo = std::env::current_dir().unwrap();
        let root = git_root(&repo).unwrap().to_str().unwrap();
        let diff = model::load_turn_diff(&ep, &session, first, last).unwrap();
        assert!(diff.is_empty());
        let a = activity::load_activity(&ep, &session, first, None, root).unwrap();
        let child = a.steps.iter().filter(|s| s.kind == Kind::Agent).map(|s| s.patches.len()).sum::<usize>();
        assert!(child > 0);
        let index = std::env::var("OPEN_REVIEW_TEST_TURN").unwrap().parse::<usize>().unwrap() - 1;
        let mut s = with_session();
        s.sessions[0].directory = root.into();
        s.apply_turns("ses_1", Ok(turns.clone()));
        s.click_turn(index, false);
        let id = &turns[index].id;
        let one = activity::load_activity(&ep, &session, id, turns.get(index + 1).map(|t| t.id.as_str()), root).unwrap();
        let i = one.steps.iter().rposition(|step| step.kind == Kind::Edit && step.patches.len() > 1).unwrap();
        let files = one.steps[i].files.clone();
        s.show_activity(one);
        s.show_changes(s.diff_key().unwrap(), model::load_turn_diff(&ep, &session, id, id).unwrap());
        assert!(s.using_history());
        s.pick_edit(Some(i));
        assert_eq!(s.changes.iter().map(|c| &c.file).collect::<Vec<_>>(), files.iter().collect::<Vec<_>>());
        assert!(s.diff.files().iter().all(|f| !f.hunks.is_empty()));
        println!("Turn {}: {} files in the selected edit", index + 1, files.len());
        let (_, history, _) = prepare_history(&session, root, a, None);
        assert!(history.files.iter().all(|f| !f.hunks.is_empty()));
        let git = working(&ep, &session, &old_dir, Some(first)).unwrap();
        assert_eq!(git.repo.as_deref(), Some(root));
        assert!(!git.files.is_empty());
        println!("{} recorded patches, including {child} child patches; {} Git files", history.files.len(), git.files.len());
    }

    /// Talks to the OpenCode running on this machine: `cargo test -- --ignored live`.
    #[test]
    #[ignore]
    fn live_loads_sessions_turns_and_a_diff() {
        let mut s = State::new(Viewed::in_memory());
        s.connect(std::sync::Arc::new(|| {}), None);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30)
            && (s.changes_for.is_none() && s.diff_error.is_none() || s.activity_for.is_none() && s.activity_error.is_none())
        {
            s.drain_live();
            if let Some((keep, a)) = s.sessions_job.take() {
                s.apply_listed(keep, a);
            }
            if let Some((id, a)) = s.turns_job.take() {
                s.apply_turns(&id, a);
            }
            if let Some((key, a)) = s.diff_job.take() {
                s.apply_diff(key, a, None);
            }
            if let Some((key, a)) = s.activity_job.take() {
                s.apply_activity(key, a, None);
            }
            s.pump();
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(matches!(s.conn, Conn::Live(_)), "connected");
        assert!(!s.sessions.is_empty(), "sessions loaded");
        assert!(s.turns_ready(), "turns loaded");
        assert!(s.diff_error.is_none(), "diff loaded without error: {:?}", s.diff_error);
        assert!(s.activity_error.is_none(), "activity loaded without error: {:?}", s.activity_error);
        let a = s.current_activity().expect("activity for the selection");
        println!("sessions {}, turns {}, files {}, source {:?}", s.sessions.len(), s.turns.len(), s.changes.len(), s.source);
        println!("activity: {} steps, agent {:?}, model {:?}, live {}", a.steps.len(), a.agent, a.model, s.live_now());
        for step in a.steps.iter().rev().take(6) {
            println!("  {:?} {:?} {:?} {:?}", step.kind, step.status, step.title, step.detail);
        }
    }
}
