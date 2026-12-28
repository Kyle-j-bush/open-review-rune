//! Keeps each version of a file that agents' commands leave in other checkouts, such as a worktree.
//!
//! OpenCode's snapshots cover only a session's own folder, and a file that is overwritten or
//! deleted before a commit is otherwise gone. While the app runs, this looks at a checkout before
//! and after each command that works there. It writes to the app's own folder only: a bare
//! repository per checkout, which borrows the checkout's objects and never touches its index.

use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::ops::{ControlFlow, RangeInclusive};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

use crate::client::Event;
use crate::shell_edits::{Call, changed_at, checkouts, git, git_root, is_scratch, only_reads, show_untracked};

/// Untracked files past this aren't source; OpenCode leaves them out too.
const MAX_FILE: u64 = 2 << 20;
/// A checkout's versions start over past this.
const MAX_STORE: u64 = 500 << 20;
/// A checkout nobody worked in for this long is forgotten.
const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const SWEEP: Duration = Duration::from_secs(5 * 60);
const MAX_TEXT: usize = 16 << 20;
const MAX_CACHE_ENTRIES: usize = 8000;

pub struct ReadBudget {
    versions: usize,
    bytes: usize,
}

impl Default for ReadBudget {
    fn default() -> Self {
        Self { versions: 4000, bytes: 32 << 20 }
    }
}

/// One version of a file: when it was written, and Git's names for the texts around it.
#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub at: f64,
    pub before: Option<String>,
    pub after: Option<String>,
    pub file: String,
}

pub fn store() -> Option<PathBuf> {
    crate::viewed::data_dir().map(|dir| dir.join("worktrees"))
}

/// Starts recording. Events go in from the thread that receives them, so a hidden window or a
/// busy UI never delays a look.
pub fn start(store: PathBuf) -> Option<Sender<Event>> {
    let (tx, rx) = channel();
    std::thread::Builder::new().name("worktree-recorder".into()).spawn(move || {
        record(&store, &rx, SWEEP);
    }).map_err(|e| eprintln!("open-review: couldn't start the worktree recorder: {e}")).ok()?;
    Some(tx)
}

/// How long a call can run before its end is taken as missed.
const LONGEST: Duration = Duration::from_secs(2 * 60 * 60);
/// How long a background command's checkouts can stay the same before they're no longer watched.
const QUIET: Duration = Duration::from_secs(10 * 60);
/// The time between looks while a command runs, which can overwrite its own files.
const PACE: Duration = Duration::from_secs(2);
/// Worktrees looked at around each command.
const WORKTREES: usize = 24;

struct Watch {
    dirs: Vec<PathBuf>,
    project: PathBuf,
    background: bool,
    until: Instant,
}

fn record(store: &Path, rx: &Receiver<Event>, sweep: Duration) {
    let mut running: HashMap<String, Watch> = HashMap::new();
    let mut look = HashMap::new();
    let mut pace = PACE;
    let mut next_sweep = Instant::now();
    let mut retry = next_sweep;
    let mut reported = false;
    loop {
        let now = Instant::now();
        let until_sweep = next_sweep.saturating_duration_since(now);
        let wait = if retry > now { retry - now }
            else if running.is_empty() && look.is_empty() { until_sweep }
            else { until_sweep.min(pace) };
        let first = match rx.recv_timeout(wait) {
            Ok(event) => Some(event),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let start = Instant::now();
        running.retain(|_, watch| watch.until > start);
        // One look covers everything that has already happened.
        for watch in running.values_mut() {
            watch.dirs.retain(|dir| belongs_to(&watch.project, dir));
            look.extend(watch.dirs.iter().map(|dir| (dir.clone(), watch.project.clone())));
        }
        for event in first.into_iter().chain(rx.try_iter()) {
            let called = event.kind == "session.tool.called";
            let Some(tool) = event.tool else { continue };
            if called {
                if only_reads(&tool.command) {
                    continue;
                }
                // A script can hide a folder in a variable, so look at the project's worktrees too.
                let Some(own) = git_root(&tool.root) else { continue };
                let Some(project) = common_dir(own) else { continue };
                let allowed = worktrees(own, &project);
                look.extend(allowed.iter().map(|dir| (dir.clone(), project.clone())));
                let call = Call { dir: tool.root.join(&tool.workdir), command: tool.command, ..Call::default() };
                let dirs: Vec<PathBuf> = checkouts(&call).into_iter().filter_map(|dir| dir.canonicalize().ok()).filter(|dir| allowed.contains(dir)).collect();
                running.insert(tool.id, Watch { dirs, project, background: false, until: start + LONGEST });
            } else if let Some(mut watch) = running.remove(&tool.id) {
                if let Some(own) = git_root(&tool.root) {
                    look.extend(worktrees(own, &watch.project).into_iter().map(|dir| (dir, watch.project.clone())));
                }
                if tool.background {
                    (watch.background, watch.until) = (true, start + QUIET);
                    running.insert(tool.id, watch);
                }
            }
        }
        if start < retry || look.is_empty() && start < next_sweep { continue; }
        // Keep collecting looks while another app writes. Release the lock after this batch.
        let _writer = match try_writer(store) {
            Ok(lock) => lock,
            Err(error) => {
                if let TryLockError::Error(error) = error && !reported {
                    eprintln!("open-review: couldn't lock the worktree recorder; will retry: {error}");
                    reported = true;
                }
                retry = Instant::now() + PACE;
                continue;
            }
        };
        reported = false;
        if start >= next_sweep {
            forget_old(store);
            next_sweep = Instant::now() + sweep;
        }
        for (dir, project) in look.drain() {
            if !belongs_to(&project, &dir) { continue; }
            if capture(store, &dir) == Some(true) {
                for watch in running.values_mut().filter(|w| w.background && w.dirs.contains(&dir)) {
                    watch.until = start + QUIET;
                }
            }
        }
        // Never more than a twentieth of the time, however big the checkouts are.
        pace = PACE.max(start.elapsed() * 20);
    }
}

fn try_writer(store: &Path) -> Result<File, TryLockError> {
    private_dir(store).map_err(TryLockError::Error)?;
    let lock = OpenOptions::new().write(true).create(true).truncate(false).open(store.join("record.lock")).map_err(TryLockError::Error)?;
    lock.try_lock()?;
    Ok(lock)
}

pub fn common_dir(dir: &Path) -> Option<PathBuf> {
    let path = line(git(dir).args(["rev-parse", "--path-format=absolute", "--git-common-dir"]))?;
    Path::new(&path).canonicalize().ok()
}

// A registered path may have been replaced by an unrelated checkout.
fn belongs_to(project: &Path, dir: &Path) -> bool {
    let dot = dir.join(".git");
    if dot.is_dir() {
        return dot.canonicalize().is_ok_and(|path| path == project);
    }
    if !dot.is_file() { return false; }
    let Ok(link) = std::fs::read_to_string(dot) else { return false };
    let Some(target) = link.trim_end().strip_prefix("gitdir: ") else { return false };
    dir.join(target).canonicalize().is_ok_and(|path| path.parent() == Some(project.join("worktrees").as_path()))
}

/// Only the session project's other registered worktrees are eligible.
pub fn worktrees(dir: &Path, project: &Path) -> HashSet<PathBuf> {
    let Ok(own) = dir.canonicalize() else { return HashSet::new() };
    let list = line(git(dir).args(["worktree", "list", "--porcelain", "-z"])).unwrap_or_default();
    list.split('\0').filter_map(|l| l.strip_prefix("worktree "))
        .filter_map(|p| Path::new(p).canonicalize().ok())
        .filter(|p| *p != own && eligible(p) && !is_scratch(p) && belongs_to(project, p))
        .take(WORKTREES).collect()
}

fn eligible(dir: &Path) -> bool {
    std::env::home_dir().and_then(|home| home.canonicalize().ok()).is_some_and(|home| !home.starts_with(dir))
}

fn home(store: &Path, dir: &Path) -> PathBuf {
    store.join(format!("{:016x}", crate::viewed::fnv(&dir.to_string_lossy())))
}

/// Git on this checkout's files with our own index and objects. No hooks, and no large-file
/// filter that would write to the checkout's repository.
fn shadow(home: &Path, dir: &Path, settings: &str) -> Command {
    let mut git = git(dir);
    git.arg("--git-dir").arg(home).arg("--work-tree").arg(dir)
        .args(["-c", "filter.lfs.process=", "-c", "filter.lfs.clean=", "-c", "filter.lfs.required=false"]);
    for setting in settings.split_terminator('\0') {
        let (key, value) = setting.split_once('\n').unwrap_or((setting, "true"));
        git.args(["-c", &format!("{key}={value}")]);
    }
    git
}

fn answer(git: &mut Command) -> Option<Vec<u8>> {
    let out = git.output().ok()?;
    out.status.success().then_some(out.stdout)
}

fn line(git: &mut Command) -> Option<String> {
    Some(String::from_utf8(answer(git)?).ok()?.trim_end().to_owned())
}

/// Runs Git with `input` from another thread, or both pipes can fill up.
pub(crate) fn feed(git: &mut Command, input: Vec<u8>) -> Option<Vec<u8>> {
    let mut child = git.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let out = child.wait_with_output().ok()?;
    writer.join().ok()?.ok()?;
    out.status.success().then_some(out.stdout)
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut make = std::fs::DirBuilder::new();
    make.recursive(true);
    // Copies of someone's source are theirs alone.
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(dir)
}

fn object_id(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

struct Last {
    head: String,
    tree: String,
    journal: Option<u64>,
}

impl Last {
    fn read(home: &Path) -> Option<Self> {
        let last = std::fs::read_to_string(home.join("last")).ok()?;
        let mut lines = last.lines();
        let (head, tree) = (lines.next()?, lines.next()?);
        if !(head == "-" || object_id(head)) || !object_id(tree) { return None; }
        Some(Self { head: head.to_owned(), tree: tree.to_owned(), journal: lines.next().and_then(|n| n.parse().ok()) })
    }

    fn save(&self, home: &Path) -> Option<()> {
        let journal = self.journal?;
        std::fs::write(home.join("last.new"), format!("{}\n{}\n{journal}\n", self.head, self.tree)).ok()?;
        std::fs::rename(home.join("last.new"), home.join("last")).ok()
    }
}

fn remove_file(path: &Path) -> Option<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Some(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(()),
        Err(_) => None,
    }
}

/// Saves every version that appeared in `dir` since the last look. Anything that goes wrong just
/// leaves a gap: Git's own history still covers what gets committed. Says whether there were any.
pub fn capture(store: &Path, dir: &Path) -> Option<bool> {
    if !eligible(&dir.canonicalize().ok()?) { return None; }
    let home = home(store, dir);
    capture_once(&home, dir, false).or_else(|| {
        // A clone can have the same HEAD and still be missing a tree from a prior look.
        let last = Last::read(&home)?;
        if answer(shadow(&home, dir, "").args(["cat-file", "-e", &last.tree])).is_some() { return None; }
        capture_once(&home, dir, true)
    })
}

fn capture_once(home: &Path, dir: &Path, rebuild: bool) -> Option<bool> {
    let source = line(git(dir).args(["rev-parse", "--path-format=absolute", "--git-path", "objects", "--git-path", "info/attributes", "--git-path", "info/exclude", "--show-object-format"]))?;
    let mut source = source.lines();
    let (objects, attributes, exclude, format) = (source.next()?, source.next()?, source.next()?, source.next()?);
    let config = git(dir).args(["config", "-z", "--get-regexp", "^core\\.(autocrlf|eol|filemode|symlinks|excludesfile)$"]).output().ok()?;
    if !config.status.success() && config.status.code() != Some(1) { return None; }
    let settings = String::from_utf8(config.stdout).ok()?;
    let shadow = || shadow(home, dir, &settings);
    let head = line(git(dir).args(["rev-parse", "--verify", "-q", "HEAD"])).unwrap_or_else(|| "-".into());
    let head_tree = || {
        if head == "-" { line(shadow().arg("mktree")) }
        else { line(shadow().args(["rev-parse", &format!("{head}^{{tree}}")])) }
    };
    private_dir(home).ok()?;
    remove_file(&home.join("index.lock"))?;
    let versions = home.join("versions");
    let mut journal_len = versions.metadata().map_or(0, |m| m.len());
    let pending = home.join("pending");
    let mut last = Last::read(home);
    if pending.exists() && let Some(len) = last.as_ref().and_then(|last| last.journal) && len < journal_len {
        std::fs::OpenOptions::new().write(true).open(&versions).ok()?.set_len(len).ok()?;
        journal_len = len;
    }
    let alternate = home.join("objects/info/alternates");
    let objects = format!("{objects}\n");
    let new_objects = std::fs::read_to_string(&alternate).ok().as_ref() != Some(&objects);
    let oid_len = if format == "sha256" { 64 } else { 40 };
    if new_objects || last.as_ref().is_none_or(|last| last.tree.len() != oid_len) {
        if line(shadow().args(["rev-parse", "--show-object-format"])).is_some_and(|old| old != format) {
            if home.join("objects").exists() { std::fs::remove_dir_all(home.join("objects")).ok()?; }
            remove_file(&home.join("config"))?;
        }
        answer(git(dir).args(["init", "-q", "--bare", "--template="]).arg(format!("--object-format={format}")).arg(home))?;
        std::fs::write(&alternate, &objects).ok()?;
        last = None;
    }
    // The path may now belong to a fresh clone, with none of the old clone's objects.
    if rebuild || last.as_ref().is_some_and(|last| last.head != head
        && (answer(shadow().args(["cat-file", "-e", &last.tree])).is_none()
            || last.head != "-" && answer(shadow().args(["cat-file", "-e", &last.head])).is_none()))
    {
        last = None;
    }
    let attributes = if Path::new(attributes).is_file() { std::fs::read(attributes).ok()? } else { Vec::new() };
    let info = home.join("info/attributes");
    let attrs_changed = std::fs::read(&info).unwrap_or_default() != attributes;
    let config_path = home.join("settings");
    let reset = last.is_none() || !home.join("index").is_file() || attrs_changed
        || std::fs::read_to_string(&config_path).ok().as_ref() != Some(&settings);
    let fresh = last.is_none();
    let mut last = match last {
        Some(last) => last,
        None => Last { head: head.clone(), tree: head_tree()?, journal: Some(journal_len) },
    };
    if reset {
        answer(shadow().args(["read-tree", &last.tree]))?;
        if attrs_changed {
            std::fs::create_dir_all(home.join("info")).ok()?;
            std::fs::write(&info, attributes).ok()?;
        }
    }
    if reset || last.head != head {
        // Fill the stat cache without adding files that differ from the saved tree.
        answer(shadow().args(["update-index", "-q", "--refresh"]))?;
        std::fs::write(config_path, settings.as_bytes()).ok()?;
    }
    if fresh {
        last.save(home)?;
    }
    let checkout = home.join("checkout");
    if !checkout.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
        let temp = home.join("checkout.new");
        std::fs::write(&temp, dir.to_string_lossy().as_bytes()).ok()?;
        std::fs::rename(temp, checkout).ok()?;
    }
    let mut list = shadow();
    list.args(["ls-files", "-z", "-m", "-d", "--exclude-standard"]);
    // The shadow index can still contain files captured before the setting changed.
    let tracked = if show_untracked(dir) {
        list.arg("-o");
        None
    } else {
        Some(answer(git(dir).args(["ls-files", "-z"]))?)
    };
    let tracked = tracked.as_deref().map(|names| names.split(|b| *b == 0).collect::<HashSet<_>>());
    if Path::new(exclude).is_file() {
        list.arg(format!("--exclude-from={exclude}"));
    }
    let listed = answer(&mut list)?;
    let files: HashSet<&str> = listed.split(|b| *b == 0)
        .filter(|f| tracked.as_ref().is_none_or(|names| names.contains(f)))
        .filter_map(|f| std::str::from_utf8(f).ok())
        // A folder is another repository inside this one.
        .filter(|f| !f.is_empty() && !f.ends_with('/') && !f.contains(['\n', '\t']))
        .filter(|f| dir.join(f).symlink_metadata().map_or(true, |m| m.len() <= MAX_FILE))
        .collect();
    if files.is_empty() && !pending.exists() && last.head == head {
        return Some(false);
    }
    // Before Git reads them: a file written again meanwhile is caught by the next look.
    let time = |file: &str, new: bool| changed_at(&dir.join(file), new).unwrap_or_else(crate::state::wall_clock_ms);
    let times: HashMap<&str, [f64; 2]> = files.iter().map(|f| (*f, [time(f, false), time(f, true)])).collect();
    if !files.is_empty() {
        if last.journal.is_none() {
            last.journal = Some(journal_len);
            last.save(home)?;
        }
        std::fs::write(&pending, "").ok()?;
        let (add, remove): (Vec<_>, Vec<_>) = files.iter().copied().partition(|f|
            dir.join(f).symlink_metadata().is_ok_and(|m| !m.is_dir())
                && !Path::new(f).ancestors().skip(1).any(|p| p.to_str().is_some_and(|p| files.contains(p))
                    && dir.join(p).symlink_metadata().is_ok_and(|m| !m.is_dir()))
        );
        if !remove.is_empty() {
            feed(shadow().args(["update-index", "--force-remove", "-z", "--stdin"]), remove.join("\0").into_bytes())?;
        }
        if !add.is_empty() {
            feed(shadow().args(["update-index", "--replace", "--add", "--remove", "-z", "--stdin"]), add.join("\0").into_bytes())?;
        }
    }
    let tree = line(shadow().args(["write-tree"]))?;
    if last.tree == tree {
        if last.head != head { Last { head, tree, journal: Some(journal_len) }.save(home)?; }
        remove_file(&pending)?;
        return Some(false);
    }
    // After a commit, a pull or a checkout, what matches the new commit is Git's to explain.
    let unexplained = if head == last.head { None } else {
        Some(answer(shadow().args(["diff-tree", "-r", "-z", "--name-only", "--no-renames", &head_tree()?, &tree]))?)
    };
    let unexplained = unexplained.as_deref().map(|names| names.split(|b| *b == 0).collect::<HashSet<_>>());
    let raw = answer(shadow().args(["diff-tree", "-r", "-z", "--raw", "--no-renames", &last.tree, &tree]))?;
    let mut journal = String::new();
    let mut fields = raw.split(|b| *b == 0);
    while let (Some(what), Some(file)) = (fields.next(), fields.next()) {
        if unexplained.as_ref().is_some_and(|files| !files.contains(file)) { continue; }
        let (Ok(what), Ok(file)) = (std::str::from_utf8(what), std::str::from_utf8(file)) else { continue };
        if file.contains(['\n', '\t']) { continue; }
        let mut what = what.split(' ').skip(2);
        let (Some(before), Some(after)) = (what.next(), what.next()) else { break };
        let blob = |hash: &str| if hash.bytes().all(|b| b == b'0') { "-".to_owned() } else { hash.to_owned() };
        let (before, after) = (blob(before), blob(after));
        let at = times.get(file).map_or_else(|| time(file, before == "-"), |times| times[usize::from(before == "-")]);
        journal.push_str(&format!("{at}\t{before}\t{after}\t{file}\n"));
    }
    if !journal.is_empty() {
        std::fs::OpenOptions::new().create(true).append(true).open(versions).ok()?.write_all(journal.as_bytes()).ok()?;
    }
    Last { head, tree, journal: Some(journal_len + journal.len() as u64) }.save(home)?;
    remove_file(&pending)?;
    Some(!journal.is_empty())
}

/// The checkouts with recorded versions, including ones since deleted.
pub fn known(store: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(store).into_iter().flatten().flatten()
        .filter_map(|e| std::fs::read_to_string(e.path().join("checkout")).ok())
        .map(PathBuf::from).filter(|dir| dir.is_absolute()).collect()
}

/// The versions recorded in `dir` in the requested time range, in capture order.
pub fn versions(store: &Path, dir: &Path, times: RangeInclusive<f64>) -> impl Iterator<Item = Version> {
    let home = home(store, dir);
    let len = Last::read(&home).and_then(|last| last.journal).unwrap_or(u64::MAX);
    let file = File::open(home.join("versions")).ok();
    file.into_iter().flat_map(move |file| BufReader::new(file.take(len)).lines().map_while(Result::ok)).filter_map(move |line| {
        let mut fields = line.splitn(4, '\t');
        let at = fields.next()?.parse().ok()?;
        if !times.contains(&at) { return None; }
        let mut blob = || Some(fields.next()?).filter(|b| *b == "-" || object_id(b)).map(|b| (b != "-").then(|| b.to_owned()));
        let (before, after) = (blob()?, blob()?);
        Some(Version { at, before, after, file: fields.next()?.to_owned() })
    })
}

#[derive(Clone)]
struct Blob {
    bytes: usize,
    text: Option<Arc<str>>,
}

#[derive(Default)]
struct Texts {
    blobs: HashMap<String, Blob>,
    bytes: usize,
}

impl Texts {
    fn visit(
        &mut self, home: &Path, versions: impl IntoIterator<Item = impl Borrow<Version>>, budget: &mut ReadBudget,
        mut visit: impl FnMut(&Version, Option<&str>, Option<&str>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        // Keep the beginning of this selection hot instead of evicting it while reading the end.
        let previous = std::mem::take(self);
        let mut info = None;
        let mut contents = None;
        let mut lookup = |name: &Option<String>| -> ControlFlow<(), Option<Option<Arc<str>>>> {
            let Some(name) = name.as_deref() else { return ControlFlow::Continue(Some(None)) };
            if !object_id(name) { return ControlFlow::Continue(None); }
            let cached = self.blobs.get(name).or_else(|| previous.blobs.get(name));
            let size = if let Some(blob) = cached {
                blob.bytes
            } else if let Some(size) = info.get_or_insert_with(|| BlobBatch::start(home, "--batch-check")).as_mut().and_then(|batch| batch.request(name)) {
                size
            } else {
                return ControlFlow::Continue(None);
            };
            let text = if size as u64 <= MAX_FILE {
                let Some(left) = budget.bytes.checked_sub(size) else { return ControlFlow::Break(()) };
                budget.bytes = left;
                if let Some(blob) = cached {
                    blob.text.clone()
                } else {
                    let Some(text) = contents.get_or_insert_with(|| BlobBatch::start(home, "--batch")).as_mut().and_then(|batch| batch.text(name, size)) else {
                        contents = None;
                        return ControlFlow::Continue(None);
                    };
                    text
                }
            } else {
                None
            };
            let stored = text.as_ref().map_or(0, |text| text.len());
            if self.bytes + stored <= MAX_TEXT && self.blobs.len() < MAX_CACHE_ENTRIES && !self.blobs.contains_key(name) {
                self.bytes += stored;
                self.blobs.insert(name.to_owned(), Blob { bytes: size, text: text.clone() });
            }
            ControlFlow::Continue(text.map(Some))
        };
        for version in versions {
            let Some(left) = budget.versions.checked_sub(1) else { return ControlFlow::Break(()) };
            budget.versions = left;
            let version = version.borrow();
            if version.before == version.after { continue; }
            let (before, after) = (lookup(&version.before)?, lookup(&version.after)?);
            if let (Some(before), Some(after)) = (before, after) {
                visit(version, before.as_deref(), after.as_deref())?;
            }
        }
        ControlFlow::Continue(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReadPass {
    Selected,
    Context,
}

static TEXT_CACHE: Mutex<Vec<(PathBuf, ReadPass, Texts)>> = Mutex::new(Vec::new());

/// Visit recorded texts a version at a time, reusing a bounded cache rather than buffering the
/// timeline. Binary blobs are remembered too, so they never displace useful text by byte size.
pub fn read(
    store: &Path, dir: &Path, pass: ReadPass, versions: impl IntoIterator<Item = impl Borrow<Version>>, budget: &mut ReadBudget,
    visit: impl FnMut(&Version, Option<&str>, Option<&str>) -> ControlFlow<()>,
) -> ControlFlow<()> {
    let mut versions = versions.into_iter().peekable();
    if versions.peek().is_none() { return ControlFlow::Continue(()); }
    let home = home(store, dir);
    let mut cache = TEXT_CACHE.lock().ok().and_then(|mut entries| {
        let i = entries.iter().position(|(path, kind, _)| path == &home && *kind == pass)?;
        Some(entries.remove(i).2)
    }).unwrap_or_default();
    let result = cache.visit(&home, versions, budget, visit);
    if let Ok(mut entries) = TEXT_CACHE.lock() {
        entries.retain(|(path, kind, _)| path != &home || *kind != pass);
        if entries.len() >= 4 {
            // A context pass must not evict the selected edits for another checkout.
            let replace = entries.iter().position(|(_, kind, _)| *kind == ReadPass::Context)
                .or((pass == ReadPass::Selected).then_some(0));
            let Some(i) = replace else { return result };
            entries.remove(i);
        }
        entries.push((home, pass, cache));
    }
    result
}

struct BlobBatch {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl BlobBatch {
    fn start(home: &Path, mode: &str) -> Option<Self> {
        // The checkout itself may be gone, so run from our side.
        let mut child = git(home).arg("--git-dir").arg(home).args(["cat-file", mode])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().ok()?;
        let output = BufReader::new(child.stdout.take()?);
        Some(Self { child, output })
    }

    fn request(&mut self, name: &str) -> Option<usize> {
        writeln!(self.child.stdin.as_mut()?, "{name}").ok()?;
        let mut header = String::new();
        self.output.read_line(&mut header).ok()?;
        let mut fields = header.split_whitespace();
        if fields.next()? != name || fields.next()? != "blob" { return None; }
        fields.next()?.parse().ok()
    }

    fn text(&mut self, name: &str, size: usize) -> Option<Option<Arc<str>>> {
        if self.request(name)? != size { return None; }
        let mut body = vec![0; size];
        self.output.read_exact(&mut body).ok()?;
        let mut newline = [0];
        self.output.read_exact(&mut newline).ok()?;
        if newline != *b"\n" { return None; }
        Some(String::from_utf8(body).ok().filter(|text| !text.contains('\0')).map(Arc::from))
    }
}

impl Drop for BlobBatch {
    fn drop(&mut self) {
        // An interrupted response may leave the child blocked on its output pipe.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn size(dir: &Path) -> u64 {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| match e.metadata() {
        Ok(m) if m.is_dir() => size(&e.path()),
        Ok(m) => m.len(),
        Err(_) => 0,
    }).sum()
}

fn forget_old(store: &Path) {
    let now = SystemTime::now();
    for entry in std::fs::read_dir(store).into_iter().flatten().flatten() {
        let home = entry.path();
        let touched = home.join("last").metadata().and_then(|m| m.modified());
        // Only ever a folder this module made.
        if home.join("checkout").is_file() && (size(&home) > MAX_STORE || touched.is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age > KEEP))) {
            let _ = std::fs::remove_dir_all(home);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::client::ToolEvent;

    #[cfg(unix)]
    fn all_versions(store: &Path, dir: &Path) -> Vec<Version> {
        versions(store, dir, 0.0..=f64::INFINITY).collect()
    }

    #[test]
    fn never_record_home_or_its_parents() {
        let home = std::env::home_dir().unwrap().canonicalize().unwrap();
        assert!(home.ancestors().all(|p| !eligible(p)));
        assert!(eligible(&home.join("project")));
    }

    #[cfg(unix)]
    fn checkout(name: &str, script: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = std::env::current_dir().unwrap().join("target").join(format!("test-recorder-{name}-{}", std::process::id()));
        let dir = base.join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        run(&dir, script);
        (dir, base.join("store"), base)
    }

    #[cfg(unix)]
    fn run(dir: &Path, script: &str) {
        let out = Command::new("sh").args(["-ec", script]).current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .envs([("GIT_AUTHOR_NAME", "t"), ("GIT_AUTHOR_EMAIL", "t@example.com"), ("GIT_COMMITTER_NAME", "t"), ("GIT_COMMITTER_EMAIL", "t@example.com")])
            .output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    #[cfg(unix)]
    fn refreshes_index_stats_on_first_look_and_after_a_commit() {
        let (dir, store, base) = checkout("stats", "git init -q; echo one > a; git add .; git commit -qm first");
        let check = || {
            assert_eq!(capture(&store, &dir), Some(false));
            let debug = line(shadow(&home(&store, &dir), &dir, "").args(["ls-files", "--debug"])).unwrap();
            assert!(!debug.contains("mtime: 0:0"), "{debug}");
        };
        check();
        run(&dir, "echo two > a; git commit -qam second");
        check();
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn honors_checkout_config_and_attributes() {
        let (_, store, base) = checkout("config", "git init -q; git config core.autocrlf true; git config core.filemode false; git config core.excludesFile ignored; printf 'ignored\nloose\n' > ignored; echo one > a.txt; echo normal > b.txt; echo '*.raw -text' > .git/info/attributes; printf 'raw\r\n' > c.raw; git add .; git commit -qm first; git worktree add -qb feature ../wt");
        let wt = base.join("wt");
        run(&wt, "cp ../repo/ignored .; echo ignore > loose; chmod +x b.txt; echo two > a.txt");
        assert_eq!(capture(&store, &wt), Some(true));
        assert_eq!(all_versions(&store, &wt).iter().map(|v| v.file.as_str()).collect::<Vec<_>>(), ["a.txt"]);
        run(&wt, "git checkout -- a.txt; echo '!loose' >> ignored");
        assert_eq!(capture(&store, &wt), Some(true));
        let found = all_versions(&store, &wt);
        assert!(found.iter().any(|v| v.file == "loose"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn records_in_an_unborn_repo() {
        let (dir, store, base) = checkout("unborn", "git init -q; echo one > a");
        assert_eq!(capture(&store, &dir), Some(true));
        assert_eq!(all_versions(&store, &dir)[0].file, "a");
        run(&dir, "git add a; git commit -qm first; echo two > a");
        assert_eq!(capture(&store, &dir), Some(true));
        assert_eq!(all_versions(&store, &dir).len(), 2);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn records_supported_names_even_with_non_utf8_index_entries() {
        let (dir, store, base) = checkout("non-utf8", "git init -q; echo one > a; git add a; git config status.showUntrackedFiles no");
        // Use the index so this also runs on filesystems that don't allow invalid UTF-8 names.
        let blob = line(git(&dir).args(["rev-parse", ":a"])).unwrap();
        let mut entry = format!("100644 {blob}\t").into_bytes();
        entry.extend_from_slice(b"\xff\0");
        feed(git(&dir).args(["update-index", "-z", "--index-info"]), entry).unwrap();
        run(&dir, "git commit -qm first; echo two > a");
        assert_eq!(capture(&store, &dir), Some(true));
        let found = all_versions(&store, &dir);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].file, "a");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn records_file_and_directory_replacements_both_ways() {
        let (dir, store, base) = checkout("replace", "git init -q; echo one > path; git add .; git commit -qm first");
        assert_eq!(capture(&store, &dir), Some(false));
        run(&dir, "rm path; mkdir path; echo two > path/child");
        assert_eq!(capture(&store, &dir), Some(true));
        run(&dir, "rm path/child; rmdir path; echo three > path");
        assert_eq!(capture(&store, &dir), Some(true));
        assert_eq!(all_versions(&store, &dir).len(), 4);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn recovers_interrupted_writes_and_replaced_repositories() {
        let (dir, store, base) = checkout("recover", "git init -q; echo one > a; git add .; git commit -qm first");
        assert_eq!(capture(&store, &dir), Some(false));
        let home = home(&store, &dir);
        std::fs::write(home.join("index.lock"), "").unwrap();
        std::fs::write(home.join("last"), "").unwrap();
        run(&dir, "echo two > a");
        assert_eq!(capture(&store, &dir), Some(true));
        // Simulate an interrupted capture after the index and journal changed but before last was saved.
        let journal = home.join("versions");
        let complete = std::fs::read_to_string(&journal).unwrap();
        std::fs::write(&journal, format!("{complete}{complete}")).unwrap();
        std::fs::write(home.join("pending"), "").unwrap();
        run(&dir, "echo interrupted > a");
        answer(shadow(&home, &dir, "").args(["update-index", "--add", "a"])).unwrap();
        assert_eq!(all_versions(&store, &dir).len(), 1);
        assert_eq!(capture(&store, &dir), Some(true));
        run(&dir, "rm -rf .git; git init -q; echo three > a; git add .; git commit -qm new; echo four > a");
        assert_eq!(capture(&store, &dir), Some(true));
        let found = all_versions(&store, &dir);
        assert_eq!(found.len(), 3);
        let mut texts = Vec::new();
        let result = read(&store, &dir, ReadPass::Selected, &found[2..], &mut ReadBudget::default(), |_, before, after| {
            texts.push((before.unwrap().to_owned(), after.unwrap().to_owned()));
            ControlFlow::Continue(())
        });
        assert!(result.is_continue());
        assert_eq!(texts, [("three\n".to_owned(), "four\n".to_owned())]);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn recovers_a_missing_tree_even_when_head_has_not_changed() {
        let (dir, store, base) = checkout("reclone", "git init -q; echo one > a; git add .; git commit -qm first; git clone -q --no-hardlinks . ../clone");
        run(&dir, "echo two > a; git add a; git write-tree");
        assert_eq!(capture(&store, &dir), Some(true));
        run(&dir, "rm -rf .git; mv ../clone/.git .; echo three > a");
        let home = home(&store, &dir);
        let old = Last::read(&home).unwrap();
        assert!(answer(shadow(&home, &dir, "").args(["cat-file", "-e", &old.tree])).is_none());
        assert_eq!(capture(&store, &dir), Some(true));
        let found = all_versions(&store, &dir);
        assert_eq!(found.len(), 2);
        let mut texts = Vec::new();
        assert!(read(&store, &dir, ReadPass::Selected, &found[1..], &mut ReadBudget::default(), |_, _, after| {
            texts.push(after.unwrap().to_owned());
            ControlFlow::Continue(())
        }).is_continue());
        assert_eq!(texts, ["three\n"]);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn checks_store_age_and_size_while_idle() {
        let (_, store, base) = checkout("retention", "git init -q");
        let entry = |name| {
            let path = store.join(name);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("checkout"), "worktree").unwrap();
            std::fs::File::create(path.join("last")).unwrap()
        };
        let old = SystemTime::now() - KEEP - Duration::from_secs(60);
        entry("startup").set_modified(old).unwrap();
        let (tx, rx) = channel();
        let worker_store = store.clone();
        let worker = std::thread::spawn(move || record(&worker_store, &rx, Duration::from_millis(20)));
        let gone = |name| {
            let start = Instant::now();
            while store.join(name).exists() {
                assert!(start.elapsed() < Duration::from_secs(5), "{name} was not pruned");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        gone("startup");
        entry("expired").set_modified(old).unwrap();
        entry("oversized").set_len(MAX_STORE + 1).unwrap();
        gone("expired");
        gone("oversized");
        drop(tx);
        worker.join().unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn bounds_the_cache_without_skipping_text_and_remembers_binary_blobs() {
        let (dir, store, base) = checkout("read-limit", "git init -q");
        assert_eq!(capture(&store, &dir), Some(false));
        let home = home(&store, &dir);
        let mut versions: Vec<_> = (0..=MAX_TEXT / MAX_FILE as usize).map(|i| {
            let blob = feed(shadow(&home, &dir, "").args(["hash-object", "-w", "--stdin"]), vec![b'a' + i as u8; MAX_FILE as usize]).unwrap();
            let after = Some(String::from_utf8(blob).unwrap().trim_end().to_owned());
            Version { at: i as f64, before: None, after, file: "a".into() }
        }).collect();
        let binary = feed(shadow(&home, &dir, "").args(["hash-object", "-w", "--stdin"]), vec![0; MAX_FILE as usize]).unwrap();
        let binary = String::from_utf8(binary).unwrap().trim_end().to_owned();
        versions.push(Version { at: versions.len() as f64, before: None, after: Some(binary.clone()), file: "binary".into() });
        let mut seen = Vec::new();
        let mut cache = Texts::default();
        assert!(cache.visit(&home, &versions, &mut ReadBudget::default(), |v, _, text| {
            seen.push((v.at as usize, text.unwrap().as_bytes()[0]));
            ControlFlow::Continue(())
        }).is_continue());
        assert_eq!(seen, (0..versions.len() - 1).map(|i| (i, b'a' + i as u8)).collect::<Vec<_>>());
        assert_eq!(cache.bytes, MAX_TEXT);
        assert!(cache.blobs[&binary].text.is_none());
        let uncached = versions[versions.len() - 2].after.as_ref().unwrap();
        assert!(!cache.blobs.contains_key(uncached));
        let id = versions[0].after.as_ref().unwrap();
        let cached = Arc::clone(cache.blobs[id].text.as_ref().unwrap());
        // The start of a selection larger than the cache still hits after a refresh.
        assert!(cache.visit(&home, &versions, &mut ReadBudget::default(), |_, _, _| ControlFlow::Continue(())).is_continue());
        assert!(Arc::ptr_eq(&cached, cache.blobs[id].text.as_ref().unwrap()));
        assert!(cache.blobs[&binary].text.is_none());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn ignores_and_repairs_empty_checkout_markers() {
        let (dir, store, base) = checkout("marker", "git init -q; echo one > a");
        assert_eq!(capture(&store, &dir), Some(true));
        std::fs::write(home(&store, &dir).join("checkout"), "").unwrap();
        assert!(known(&store).is_empty());
        assert_eq!(capture(&store, &dir), Some(false));
        assert_eq!(known(&store), [dir]);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn retries_contended_writer_and_captures_queued_looks() {
        let (root, store, base) = checkout("handover", "git init -q; echo one > a; git add .; git commit -qm first; git worktree add -qb feature ../wt");
        let wt = base.join("wt");
        let held = try_writer(&store).unwrap();
        let (tx, rx) = channel();
        let worker_store = store.clone();
        let worker = std::thread::spawn(move || record(&worker_store, &rx, SWEEP));
        let send = |kind: &str| {
            let tool = ToolEvent { id: "call_1".into(), root: root.clone(), command: "cd ../wt; echo two > a".into(), ..ToolEvent::default() };
            tx.send(Event { kind: kind.into(), session: None, tool: Some(Box::new(tool)) }).unwrap();
        };
        send("session.tool.called");
        run(&wt, "echo two > a");
        send("session.tool.success");
        std::thread::sleep(Duration::from_millis(100));
        assert!(!worker.is_finished());
        assert!(known(&store).is_empty());
        drop(held);
        let start = Instant::now();
        loop {
            if all_versions(&store, &wt).len() == 1 { break; }
            assert!(start.elapsed() < Duration::from_secs(10), "recorder did not resume after handover");
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(tx);
        worker.join().unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }

    /// A command overwrites its own file while it runs, in a worktree its text doesn't name.
    #[test]
    #[cfg(unix)]
    fn records_around_and_during_a_command() {
        let base = std::env::current_dir().unwrap().join("target").join(format!("test-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (root, wt, store) = (base.join("repo"), base.join("wt"), base.join("store"));
        std::fs::create_dir_all(&root).unwrap();
        let made = Command::new("sh").args(["-ec", "git init -q; echo 1 > a.txt; git add .; git -c user.name=t -c user.email=t@example.com commit -qm start; git worktree add -q ../wt -b feature"])
            .current_dir(&root).env("GIT_CONFIG_GLOBAL", "/dev/null").status().unwrap();
        assert!(made.success());
        let tx = start(store.clone()).unwrap();
        let send = |kind: &str, command: &str| {
            let tool = ToolEvent { id: "call_1".into(), root: root.clone(), command: command.into(), ..ToolEvent::default() };
            tx.send(Event { kind: kind.into(), session: None, tool: Some(Box::new(tool)) }).unwrap();
        };
        let until = |n: usize| {
            let start = Instant::now();
            while all_versions(&store, &wt).len() < n {
                assert!(start.elapsed() < Duration::from_secs(20), "only {:?}", all_versions(&store, &wt));
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        send("session.tool.called", "cd ../wt; ./build");
        std::thread::sleep(Duration::from_millis(500));
        std::fs::write(wt.join("a.txt"), "2\n").unwrap();
        until(1); // Seen while it still runs.
        std::fs::write(wt.join("a.txt"), "3\n").unwrap();
        send("session.tool.success", "");
        until(2);
        // Only the end of this one says something changed.
        send("session.tool.called", "script(DIR)");
        std::thread::sleep(Duration::from_millis(500));
        std::fs::write(wt.join("a.txt"), "4\n").unwrap();
        send("session.tool.success", "");
        until(3);
        let found = all_versions(&store, &wt);
        let mut after = Vec::new();
        assert!(read(&store, &wt, ReadPass::Selected, &found, &mut ReadBudget::default(), |_, _, text| {
            after.push(text.unwrap().to_owned());
            ControlFlow::Continue(())
        }).is_continue());
        assert_eq!(after, ["2\n", "3\n", "4\n"]);
        drop(tx);
        std::fs::remove_dir_all(base).unwrap();
    }
}
