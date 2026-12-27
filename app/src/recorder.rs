//! Keeps each version of a file that agents' commands leave in other checkouts, such as a worktree.
//!
//! OpenCode's snapshots cover only a session's own folder, and a file that is overwritten or
//! deleted before a commit is otherwise gone. While the app runs, this looks at a checkout before
//! and after each command that works there. It writes to the app's own folder only: a bare
//! repository per checkout, which borrows the checkout's objects and never touches its index.

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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
/// The latest versions read for one timeline.
const MAX_READ: usize = 4000;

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
        forget_old(&store);
        record(&store, &rx);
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

fn record(store: &Path, rx: &Receiver<Event>) {
    let mut running: HashMap<String, Watch> = HashMap::new();
    let mut pace = PACE;
    loop {
        let first = if running.is_empty() {
            let Ok(event) = rx.recv() else { return };
            Some(event)
        } else {
            match rx.recv_timeout(pace) {
                Ok(event) => Some(event),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        };
        let start = Instant::now();
        running.retain(|_, watch| watch.until > start);
        // One look covers everything that has already happened.
        let mut look = HashSet::new();
        for watch in running.values_mut() {
            watch.dirs.retain(|dir| belongs_to(&watch.project, dir));
            look.extend(watch.dirs.iter().cloned());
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
                look.extend(allowed.iter().cloned());
                let call = Call { dir: tool.root.join(&tool.workdir), command: tool.command, ..Call::default() };
                let dirs: Vec<PathBuf> = checkouts(&call).into_iter().filter_map(|dir| dir.canonicalize().ok()).filter(|dir| allowed.contains(dir)).collect();
                running.insert(tool.id, Watch { dirs, project, background: false, until: start + LONGEST });
            } else if let Some(mut watch) = running.remove(&tool.id) {
                if let Some(own) = git_root(&tool.root) {
                    look.extend(worktrees(own, &watch.project));
                }
                if tool.background {
                    (watch.background, watch.until) = (true, start + QUIET);
                    running.insert(tool.id, watch);
                }
            }
        }
        for dir in look {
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
fn shadow(home: &Path, dir: &Path) -> Command {
    let mut git = git(dir);
    git.arg("--git-dir").arg(home).arg("--work-tree").arg(dir)
        .args(["-c", "filter.lfs.process=", "-c", "filter.lfs.clean=", "-c", "filter.lfs.required=false"]);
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
fn feed(git: &mut Command, input: Vec<u8>) -> Option<Vec<u8>> {
    let mut child = git.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let out = child.wait_with_output().ok()?;
    let _ = writer.join();
    out.status.success().then_some(out.stdout)
}

fn private_dir(dir: &Path) -> Option<()> {
    let mut make = std::fs::DirBuilder::new();
    make.recursive(true);
    // Copies of someone's source are theirs alone.
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(dir).ok()
}

/// Starts from the checkout's last commit, so what's already uncommitted shows up as versions.
fn set_up(home: &Path, dir: &Path) -> Option<()> {
    private_dir(home)?;
    let objects = line(git(dir).args(["rev-parse", "--path-format=absolute", "--git-path", "objects"]))?;
    let format = line(git(dir).args(["rev-parse", "--show-object-format"]))?;
    let head = line(git(dir).args(["rev-parse", "HEAD"]))?;
    let tree = line(git(dir).args(["rev-parse", "HEAD^{tree}"]))?;
    answer(git(dir).args(["init", "-q", "--bare", "--template="]).arg(format!("--object-format={format}")).arg(home))?;
    std::fs::create_dir_all(home.join("objects/info")).ok()?;
    std::fs::write(home.join("objects/info/alternates"), format!("{objects}\n")).ok()?;
    answer(shadow(home, dir).args(["read-tree", &tree]))?;
    std::fs::write(home.join("last"), format!("{head}\n{tree}\n")).ok()?;
    std::fs::write(home.join("checkout"), dir.to_string_lossy().as_bytes()).ok()
}

/// Saves every version that appeared in `dir` since the last look. Anything that goes wrong just
/// leaves a gap: Git's own history still covers what gets committed. Says whether there were any.
pub fn capture(store: &Path, dir: &Path) -> Option<bool> {
    if !eligible(&dir.canonicalize().ok()?) { return None; }
    let home = home(store, dir);
    if !home.join("checkout").exists() {
        set_up(&home, dir)?;
    }
    let mut list = shadow(&home, dir);
    list.args(["ls-files", "-z", "-m", "-d", "--exclude-standard"]);
    // The shadow index can still contain files captured before the setting changed.
    let tracked = if show_untracked(dir) {
        list.arg("-o");
        None
    } else {
        Some(String::from_utf8(answer(git(dir).args(["ls-files", "-z"]))?).ok()?)
    };
    let tracked = tracked.as_deref().map(|names| names.split('\0').collect::<HashSet<_>>());
    let exclude = line(git(dir).args(["rev-parse", "--path-format=absolute", "--git-path", "info/exclude"]))?;
    if Path::new(&exclude).is_file() {
        list.arg(format!("--exclude-from={exclude}"));
    }
    let listed = String::from_utf8(answer(&mut list)?).ok()?;
    let files: HashSet<&str> = listed.split('\0')
        // A folder is another repository inside this one.
        .filter(|f| !f.is_empty() && !f.ends_with('/') && !f.contains(['\n', '\t']))
        .filter(|f| tracked.as_ref().is_none_or(|names| names.contains(f)))
        .filter(|f| dir.join(f).symlink_metadata().map_or(true, |m| m.len() <= MAX_FILE))
        .collect();
    if files.is_empty() {
        return Some(false);
    }
    // Before Git reads them: a file written again meanwhile is caught by the next look.
    let time = |file: &str, new: bool| changed_at(&dir.join(file), new).unwrap_or_else(crate::state::wall_clock_ms);
    let times: HashMap<&str, [f64; 2]> = files.iter().map(|f| (*f, [time(f, false), time(f, true)])).collect();
    let names = files.iter().copied().collect::<Vec<_>>().join("\0");
    feed(shadow(&home, dir).args(["update-index", "--add", "--remove", "-z", "--stdin"]), names.into_bytes())?;
    let tree = line(shadow(&home, dir).args(["write-tree"]))?;
    let last = std::fs::read_to_string(home.join("last")).ok()?;
    let (old_head, old_tree) = last.trim_end().split_once('\n')?;
    if old_tree == tree {
        return Some(false);
    }
    let head = line(git(dir).args(["rev-parse", "HEAD"]))?;
    // After a commit, a pull or a checkout, what matches the new commit is Git's to explain.
    let unexplained: Option<HashSet<String>> = if head == old_head { None } else {
        let names = answer(shadow(&home, dir).args(["diff-tree", "-r", "-z", "--name-only", "--no-renames", &format!("{head}^{{tree}}"), &tree]))?;
        Some(String::from_utf8_lossy(&names).split('\0').map(str::to_owned).collect())
    };
    let raw = answer(shadow(&home, dir).args(["diff-tree", "-r", "-z", "--raw", "--no-renames", old_tree, &tree]))?;
    let raw = String::from_utf8_lossy(&raw).into_owned();
    let mut journal = String::new();
    let mut fields = raw.split('\0');
    while let (Some(what), Some(file)) = (fields.next(), fields.next()) {
        let mut what = what.split(' ').skip(2);
        let (Some(before), Some(after)) = (what.next(), what.next()) else { break };
        if unexplained.as_ref().is_some_and(|files| !files.contains(file)) {
            continue;
        }
        let blob = |hash: &str| if hash.bytes().all(|b| b == b'0') { "-".to_owned() } else { hash.to_owned() };
        let (before, after) = (blob(before), blob(after));
        let at = times.get(file).map_or_else(|| time(file, before == "-"), |times| times[usize::from(before == "-")]);
        journal.push_str(&format!("{at}\t{before}\t{after}\t{file}\n"));
    }
    std::fs::OpenOptions::new().create(true).append(true).open(home.join("versions")).ok()?.write_all(journal.as_bytes()).ok()?;
    std::fs::write(home.join("last"), format!("{head}\n{tree}\n")).ok()?;
    Some(!journal.is_empty())
}

/// The checkouts with recorded versions, including ones since deleted.
pub fn known(store: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(store).into_iter().flatten().flatten()
        .filter_map(|e| std::fs::read_to_string(e.path().join("checkout")).ok()).map(PathBuf::from).collect()
}

/// The versions recorded in `dir` from `since` on, oldest first.
pub fn versions(store: &Path, dir: &Path, since: f64) -> Vec<Version> {
    let Ok(text) = std::fs::read_to_string(home(store, dir).join("versions")) else { return Vec::new() };
    let mut out: Vec<Version> = text.lines().rev().filter_map(|line| {
        let mut fields = line.splitn(4, '\t');
        let at = fields.next()?.parse().ok()?;
        let mut blob = || Some(fields.next()?).map(|b| (b != "-").then(|| b.to_owned()));
        let (before, after) = (blob()?, blob()?);
        Some(Version { at, before, after, file: fields.next()?.to_owned() })
    }).filter(|v: &Version| v.at >= since).take(MAX_READ).collect();
    out.reverse();
    out
}

/// The texts behind the names in `versions`. One that isn't text is left out.
pub fn read(store: &Path, dir: &Path, versions: &[Version]) -> HashMap<String, String> {
    let wanted: HashSet<&str> = versions.iter().flat_map(|v| [&v.before, &v.after]).flatten().map(String::as_str).collect();
    if wanted.is_empty() {
        return HashMap::new();
    }
    let home = home(store, dir);
    let names = wanted.into_iter().map(|b| format!("{b}\n")).collect::<String>();
    // The checkout itself may be gone, so run from our side.
    let out = feed(git(&home).arg("--git-dir").arg(&home).args(["cat-file", "--batch"]), names.into_bytes()).unwrap_or_default();
    let mut texts = HashMap::new();
    let mut rest = out.as_slice();
    while let Some(end) = rest.iter().position(|b| *b == b'\n') {
        let head = String::from_utf8_lossy(&rest[..end]).into_owned();
        rest = &rest[end + 1..];
        // `<name> blob <size>`, or `<name> missing`.
        let mut fields = head.split(' ');
        let (Some(name), Some("blob"), Some(size)) = (fields.next(), fields.next(), fields.next().and_then(|n| n.parse::<usize>().ok())) else { continue };
        let Some(body) = rest.get(..size) else { break };
        if let Ok(text) = std::str::from_utf8(body) && !text.contains('\0') {
            texts.insert(name.to_owned(), text.to_owned());
        }
        rest = rest.get(size + 1..).unwrap_or_default();
    }
    texts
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

    #[test]
    fn never_record_home_or_its_parents() {
        let home = std::env::home_dir().unwrap().canonicalize().unwrap();
        assert!(home.ancestors().all(|p| !eligible(p)));
        assert!(eligible(&home.join("project")));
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
            while versions(&store, &wt, 0.0).len() < n {
                assert!(start.elapsed() < Duration::from_secs(20), "only {:?}", versions(&store, &wt, 0.0));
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
        let found = versions(&store, &wt, 0.0);
        let texts = read(&store, &wt, &found);
        let after: Vec<_> = found.iter().map(|v| texts[v.after.as_ref().unwrap()].as_str()).collect();
        assert_eq!(after, ["2\n", "3\n", "4\n"]);
        drop(tx);
        std::fs::remove_dir_all(base).unwrap();
    }
}
