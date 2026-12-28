//! What agents' shell commands changed where OpenCode doesn't say.
//!
//! OpenCode records a command and its output, not the files it changed. In other checkouts, such as
//! a worktree, this matches the times commands ran with the versions the recorder saw, with Git's
//! commits and with when files were last written. In the session's own folder it reads the
//! snapshots OpenCode takes around each step. It only ever reads.

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex};

use crate::model::{Change, Status};
use crate::recorder::{self, ReadPass};
use crate::work::{self, Write};

/// A finished shell command. Times are in milliseconds since the Unix epoch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Call {
    pub session: String,
    /// It's the session's own agent, not a subagent.
    pub main: bool,
    /// When the model began writing it, which names it within its session.
    pub start: f64,
    /// When it really started.
    pub ran: f64,
    pub end: f64,
    pub dir: PathBuf,
    pub command: String,
    pub output: String,
}

/// A step's snapshots of the session's own folder, and the commands that ran between them.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshots {
    pub from: String,
    pub to: String,
    pub start: f64,
    pub at: f64,
    pub calls: Vec<Call>,
}

/// Commits looked at in one checkout, newest first.
const COMMITS: &str = "-n200";
/// Checkouts looked at for one subagent.
const REPOS: usize = 16;
/// Largest Git answer, and largest untracked file, worth showing.
const MAX_DIFF: usize = 16 << 20;
const MAX_FILE: u64 = 1 << 20;
/// Filesystem timestamps can lag the wall clock by a kernel tick on Linux.
const FILE_CLOCK_SLACK_MS: f64 = 10.0;

pub fn git_root(path: &Path) -> Option<&Path> {
    path.ancestors().find(|dir| dir.join(".git").exists())
}

/// A Git command that takes no locks, so it can't get in a working agent's way.
pub fn git(dir: &Path) -> Command {
    let mut git = Command::new("git");
    // This runs as an agent works: on Windows, don't flash a console each time.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut git, 0x0800_0000);
    git.current_dir(dir).args(["--no-optional-locks", "-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null", "-c", "core.quotePath=false"]).stdin(Stdio::null()).stderr(Stdio::null());
    git
}

fn run(dir: &Path, args: &[&str]) -> Option<String> {
    answer(git(dir).args(args))
}

fn answer(git: &mut Command) -> Option<String> {
    let out = git.output().ok()?;
    (out.status.success() && out.stdout.len() <= MAX_DIFF).then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Throwaway files in the system's temporary folder: a script an agent ran once, say. A worktree
/// kept there is real work.
pub fn is_scratch(file: &Path) -> bool {
    // macOS records /private/var/... for what the environment calls /var/...
    let short = file.strip_prefix("/private").map_or_else(|_| file.to_owned(), |rest| Path::new("/").join(rest));
    (short.starts_with(std::env::temp_dir()) || (cfg!(unix) && short.starts_with("/tmp")))
        && !git_root(file).is_some_and(|root| root.join(".git").is_file())
}

/// Canonicalize the surviving part of a path so aliases like /tmp still match a removed worktree.
fn gone_path(path: &Path) -> Option<PathBuf> {
    path.ancestors().find_map(|p| {
        let parent = p.canonicalize().ok()?;
        Some(parent.join(path.strip_prefix(p).ok()?))
    })
}

/// Resolves `.` and `..` without touching the disk, which may no longer have the path.
fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => { out.pop(); }
            part => out.push(part),
        }
    }
    out
}

/// The paths a command names, its own folder first.
fn paths(call: &Call) -> Vec<PathBuf> {
    let mut out = vec![clean(&call.dir)];
    let text = &call.command[..call.command.floor_char_boundary(20_000)];
    for word in text.split(|c: char| c.is_whitespace() || "'\"=;|&()<>,`".contains(c)) {
        if word.len() > 300 || !(word.contains(['/', '\\']) || word == "..") {
            continue;
        }
        let path = match (word.strip_prefix("~/"), std::env::home_dir()) {
            (Some(rest), Some(home)) => home.join(rest),
            _ => call.dir.join(word),
        };
        let path = clean(&path);
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

/// The commits made in a checkout, oldest first, with their times. Merges, rebases and cherry-picks
/// bring in work done elsewhere, and an amended commit replaces the one before it.
fn commits(dir: &Path) -> Vec<(String, f64)> {
    let log = run(dir, &["log", "--no-show-signature", "-g", COMMITS, "--date=unix", "--format=%H%x09%gd%x09%gs"]).unwrap_or_default();
    let mut out = Vec::new();
    let mut replaced = false;
    for line in log.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(hash), Some(at), Some(what)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let skip = std::mem::replace(&mut replaced, what.starts_with("commit (amend)"));
        let made = ["commit:", "commit (initial):", "commit (amend):"].iter().any(|kind| what.starts_with(kind));
        let at = at.split_once('{').and_then(|(_, at)| at.trim_end_matches('}').parse::<f64>().ok());
        if let Some(at) = at.filter(|_| made && !skip) {
            out.push((hash.to_owned(), at * 1000.0));
        }
    }
    out.reverse();
    out
}

const DIFF: [&str; 7] = ["--no-ext-diff", "--no-textconv", "--no-color", "--no-renames", "--src-prefix=a/", "--dst-prefix=b/", "-U1000000"];

/// One change per file with text to show, named relative to the checkout.
fn changes(diff: &str) -> Vec<Change> {
    let mut out = Vec::new();
    // Every line of a file's text starts with a space, + or -, so this only finds headers.
    for part in diff.split("\ndiff --git ") {
        let Some(at) = part.find("\n--- ") else { continue }; // Binary, or only its mode changed.
        let (head, patch) = (&part[..at], &part[at + 1..]);
        let mut names = patch.lines().take(2).map(|l| l[4..].trim_end_matches('\t'));
        let (Some(old), Some(new)) = (names.next(), names.next()) else { continue };
        let Some(file) = new.strip_prefix("b/").or_else(|| old.strip_prefix("a/")) else { continue };
        let count = |sign: char| patch.lines().skip(2).filter(|l| l.starts_with(sign)).count() as u32;
        out.push(Change {
            file: file.to_owned(),
            additions: count('+'),
            deletions: count('-'),
            status: if head.contains("\nnew file") { Status::Added } else if head.contains("\ndeleted file") { Status::Deleted } else { Status::Modified },
            truncated: false,
            patch: if patch.ends_with('\n') { patch.into() } else { format!("{patch}\n").into() },
        });
    }
    out
}

/// A commit never changes, so each is read once.
fn commit_changes(dir: &Path, hash: &str) -> Arc<Vec<Change>> {
    static SEEN: LazyLock<Mutex<HashMap<String, Arc<Vec<Change>>>>> = LazyLock::new(Mutex::default);
    if let Some(known) = SEEN.lock().ok().and_then(|seen| seen.get(hash).cloned()) {
        return known;
    }
    let mut args = vec!["show", "--no-show-signature", "--format="];
    args.extend(DIFF);
    args.push(hash);
    let found = Arc::new(run(dir, &args).map(|diff| changes(&format!("\n{diff}"))).unwrap_or_default());
    if let Ok(mut seen) = SEEN.lock() {
        if seen.len() >= 512 {
            seen.clear();
        }
        seen.insert(hash.to_owned(), found.clone());
    }
    found
}

/// When a path last changed, as far as the disk says. In whole milliseconds, like OpenCode's times:
/// a file written in a call's last one is its own. A deleted file leaves the time to its folder,
/// and a moved one keeps its old time, so a `new` path goes by when it got there.
pub fn changed_at(path: &Path, new: bool) -> Option<f64> {
    let Ok(meta) = path.symlink_metadata() else {
        let folder = path.ancestors().skip(1).find_map(|dir| dir.metadata().ok())?;
        return millis(folder.modified().ok()?);
    };
    let written = millis(meta.modified().ok()?)?;
    #[cfg(unix)]
    if new {
        use std::os::unix::fs::MetadataExt;
        return Some(written.max((meta.ctime() * 1000 + meta.ctime_nsec() / 1_000_000) as f64));
    }
    let _ = new;
    Some(written)
}

fn millis(at: std::time::SystemTime) -> Option<f64> {
    Some(at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as f64)
}

/// Uncommitted changes to files `ours` accepts.
fn uncommitted(dir: &Path, ours: impl Fn(&str, bool) -> bool, mut visit: impl FnMut(Change) -> ControlFlow<()>) -> ControlFlow<()> {
    let untracked = if show_untracked(dir) { "-uall" } else { "-uno" };
    let status = run(dir, &["status", "--ignore-submodules=all", "--porcelain", "-z", untracked, "--no-renames"]).unwrap_or_default();
    let mut tracked = Vec::new();
    for entry in status.split('\0').filter(|e| e.len() > 3 && e.is_char_boundary(3)) {
        let (kind, file) = entry.split_at(3);
        if !ours(file, kind.starts_with(['?', 'A'])) {
            continue;
        }
        if kind != "?? " {
            tracked.push(file);
        } else if dir.join(file).symlink_metadata().is_ok_and(|m| m.is_file() && m.len() <= MAX_FILE)
            && let Ok(text) = std::fs::read_to_string(dir.join(file))
            && !text.contains('\0')
        {
            visit(work::written(file, &text, true))?;
        }
    }
    if !tracked.is_empty() {
        let mut args = vec!["--literal-pathspecs", "diff", "HEAD"];
        args.extend(DIFF);
        args.push("--");
        args.extend(tracked);
        if let Some(diff) = run(dir, &args) {
            changes(&format!("\n{diff}")).into_iter().try_for_each(visit)?;
        }
    }
    ControlFlow::Continue(())
}

/// The commits a command says it made: `[branch 1a2b3c4] subject`.
fn announced(output: &str) -> impl Iterator<Item = &str> {
    output.lines().filter_map(|line| {
        let (inside, _) = line.strip_prefix('[')?.split_once("] ")?;
        let (_, hash) = inside.rsplit_once(' ')?;
        (hash.len() >= 7 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hash)
    })
}

/// The folder of a removed worktree a command worked in: its topmost missing folder.
fn removed(call: &Call, paths: &[PathBuf]) -> Option<PathBuf> {
    // Relative words are often just text, such as a commit message.
    paths.iter().filter(|p| **p == clean(&call.dir) || call.command.contains(&*p.to_string_lossy()))
        .find_map(|p| p.ancestors().take_while(|a| !a.exists()).last().map(Path::to_owned))
}

pub fn show_untracked(dir: &Path) -> bool {
    let Ok(out) = git(dir).args(["config", "--get", "status.showUntrackedFiles"]).output() else { return false };
    out.status.code() == Some(1) || (out.status.success() && !String::from_utf8_lossy(&out.stdout).trim().eq_ignore_ascii_case("no"))
}

/// The checkouts a command names or runs in.
pub fn checkouts(call: &Call) -> HashSet<PathBuf> {
    paths(call).iter().filter(|p| p.exists()).filter_map(|p| git_root(p)).map(Path::to_owned).collect()
}

/// Commands that write files, as far as a glance can tell. A long test run shouldn't be blamed for
/// what an editor did meanwhile.
fn writes(command: &str) -> bool {
    const SIGNS: [&str; 26] = ["write", "edit ", ".edit(", ">", "sed -i", "perl -", "mv ", "cp ", "rm ", "tee ", "touch ", "patch", "fmt", "format", "prettier", "--fix", "--write",
        "git apply", "git commit", "git checkout", "git restore", "git stash", "python", "node ", "stylua", "ruff"];
    SIGNS.iter().any(|sign| command.contains(sign))
}

/// Commands that only look, so whatever changed meanwhile was someone else.
pub fn only_reads(command: &str) -> bool {
    const LOOKS: [&str; 30] = ["cat", "cd", "cut", "diff", "du", "echo", "false", "file", "gh", "grep", "head", "jq", "ls", "nl", "printf", "ps", "pwd", "rg", "sleep",
        "sort", "stat", "tail", "test", "tr", "true", "uniq", "wait", "wc", "which", "tree"];
    const GIT: [&str; 14] = ["blame", "branch", "cat-file", "diff", "fetch", "grep", "log", "ls-files", "merge-base", "push", "remote", "rev-parse", "show", "status"];
    let command = ["2>&1", "2>/dev/null", ">/dev/null", "> /dev/null"].iter().fold(command.to_owned(), |text, quiet| text.replace(quiet, ""));
    !command.contains(['>', '`']) && !command.contains("$(") && command.split(['\n', ';', '|', '&']).all(|part| {
        // A variable set in front isn't the command. Anything in quotes just isn't recognized.
        let mut words = part.split_whitespace().skip_while(|word| *word == "export" || word.split_once('=').is_some_and(|(name, _)| name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')));
        match words.next() {
            None => true,
            Some("git") => {
                let mut rest = words.skip_while(|word| word.starts_with(['-', '/', '.']));
                rest.next().is_some_and(|word| GIT.contains(&word))
            }
            Some("sed") => words.next() == Some("-n"),
            Some(word) => LOOKS.contains(&word),
        }
    })
}

/// Whether a command writes files itself, beyond committing what's there.
fn authors(call: &Call, file: &str) -> bool {
    let command = call.command.replace("git commit", "");
    let name = file.rsplit('/').next().unwrap_or(file);
    command.contains(name) && writes(&command)
}

/// How well a call explains a change to `file` that happened while it ran.
fn evidence(call: &Call, dir: &Path, file: &str) -> u8 {
    let name = file.rsplit('/').next().unwrap_or(file);
    let named = |text: &str| text.contains(file) || (name.len() > 3 && text.contains(name));
    // `rm -rf old` or `fmt src` names the file by its folder.
    let folder = || call.command.split(|c: char| c.is_whitespace() || "'\"=;|&()<>,".contains(c)).map(|word| word.trim_start_matches("./").trim_end_matches('/'))
        .any(|word| !word.is_empty() && file.strip_prefix(word).is_some_and(|rest| rest.starts_with('/')));
    4 * u8::from(named(&call.command) || (writes(&call.command) && folder())) + 2 * u8::from(named(&call.output) || writes(&call.command)) + u8::from(call.dir.starts_with(dir))
}

/// The call that explains a change best, and whether that's unsure: another agent's explains it
/// just as well, or little speaks for this one.
fn best<'a>(calls: impl Iterator<Item = &'a Call>, dir: &Path, file: &str) -> Option<(&'a Call, bool)> {
    let mut found: Option<(&Call, u8, bool)> = None;
    for call in calls.filter(|call| !only_reads(&call.command)) {
        let score = evidence(call, dir, file);
        found = Some(match found {
            Some((held, top, shared)) if score < top => (held, top, shared),
            // The same agent's later command is the likelier one.
            Some((held, top, shared)) if score == top => {
                (if call.start >= held.start { call } else { held }, top, shared || held.session != call.session)
            }
            _ => (call, score, false),
        });
    }
    // Nothing but the time and place ties it to the call.
    found.map(|(call, score, shared)| (call, shared || score < 2))
}

/// Everything `calls` changed in checkouts other than `root`'s, by absolute path. `wanted` picks the
/// calls whose checkouts matter; the others there help tell who did what. A change no call
/// explains comes without a session, to say what the file held.
pub fn find(calls: &[Call], root: &Path, store: Option<&Path>, wanted: impl Fn(&Call) -> bool) -> WorktreeHistory {
    let own = git_root(root);
    let allowed = own.and_then(|dir| recorder::common_dir(dir).map(|project| recorder::worktrees(dir, &project))).unwrap_or_default();
    let mut recorded = store.map(recorder::known).unwrap_or_default();
    recorded.retain(|dir| !dir.join(".git").exists());
    let mut repos: Vec<(PathBuf, Vec<&Call>, bool)> = Vec::new();
    let mut gone: Vec<(&Call, PathBuf)> = Vec::new();
    for call in calls.iter().filter(|c| !only_reads(&c.command)) {
        let paths = paths(call);
        let mut dirs: HashSet<PathBuf> = paths.iter().filter(|p| p.exists()).filter_map(|p| git_root(p))
            .filter_map(|dir| dir.canonicalize().ok()).filter(|dir| allowed.contains(dir)).collect();
        if !recorded.is_empty() {
            let resolved: Vec<PathBuf> = paths.iter().filter_map(|p| gone_path(p)).collect();
            dirs.extend(recorded.iter().filter(|dir| resolved.iter().any(|p| p.starts_with(dir))).cloned());
        }
        for dir in dirs {
            if Some(dir.as_path()) == own {
                continue;
            }
            if let Some((_, calls, want)) = repos.iter_mut().find(|(known, ..)| *known == dir) {
                calls.push(call);
                *want |= wanted(call);
            } else {
                repos.push((dir, vec![call], wanted(call)));
            }
        }
        if wanted(call) && announced(&call.output).next().is_some() && let Some(dir) = removed(call, &paths) {
            gone.push((call, dir));
        }
    }
    repos.retain(|(.., want)| *want);
    repos.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut history = WorktreeHistory { limited: repos.len() > REPOS, ..WorktreeHistory::default() };
    repos.truncate(REPOS);

    let mut recordings_limited = false;
    let mut budget = recorder::ReadBudget::default();
    let mut seen: HashSet<String> = HashSet::new();
    // The caps are shared: every checkout's selected writes get priority over any older context.
    'passes: for pass in [ReadPass::Selected, ReadPass::Context] {
        let in_pass = |owner: Option<(&Call, bool)>| owner.is_some_and(|(call, _)| wanted(call)) == (pass == ReadPass::Selected);
        if let Some(store) = store && !recordings_limited {
            for (dir, calls, _) in &repos {
                let first = calls.iter().map(|c| c.start).fold(f64::INFINITY, f64::min);
                let start = calls.iter().filter(|c| wanted(c)).map(|c| c.ran).fold(f64::INFINITY, f64::min);
                let last = calls.iter().filter(|c| wanted(c)).map(|c| c.end).fold(f64::NEG_INFINITY, f64::max);
                let (first, start) = (first - FILE_CLOCK_SLACK_MS, start - FILE_CLOCK_SLACK_MS);
                let since = if pass == ReadPass::Selected { first.max(start) } else { first };
                let versions = recorder::versions(store, dir, since..=last)
                    .filter(|v| v.at < start || in_pass(during(calls, dir, v.at, &v.file)));
                let result = recorder::read(store, dir, pass, versions, &mut budget, |v, before, after| {
                    if let Some(change) = work::change(&v.file, before, after) {
                        history.add(dir, during(calls, dir, v.at, &v.file), v.at, change, true)?;
                    }
                    ControlFlow::Continue(())
                });
                if result.is_break() {
                    history.limited = true;
                    recordings_limited = true;
                    break;
                }
            }
        }

        for (dir, calls, _) in repos.iter().filter(|(dir, ..)| allowed.contains(dir)) {
            let last = calls.iter().filter(|c| wanted(c)).map(|c| c.end).fold(f64::NEG_INFINITY, f64::max);
            let result = git_writes(dir, calls, pass, last, in_pass, &mut seen, &mut history);
            if result.is_break() { break 'passes; }
        }

        // A removed worktree leaves its commits in the repository it belonged to.
        if pass == ReadPass::Selected && let Some(own) = own.filter(|_| !gone.is_empty()) {
            seen.extend(commits(own).into_iter().map(|(hash, _)| hash));
            for (call, dir) in &gone {
                for hash in announced(&call.output).filter(|hash| !seen.iter().any(|s| s.starts_with(hash))) {
                    for change in commit_changes(own, hash).iter() {
                        if history.add(dir, Some((*call, false)).filter(|(c, _)| !c.main || authors(c, &change.file)), call.end, change.clone(), false).is_break() {
                            break 'passes;
                        }
                    }
                }
            }
        }
    }
    // settle sorts by time; exact versions must come first when a fallback has the same time.
    history.writes.sort_by_key(|w| !w.exact);
    history
}

fn during<'a>(calls: &[&'a Call], dir: &Path, at: f64, file: &str) -> Option<(&'a Call, bool)> {
    let pick = |slack| best(calls.iter().copied().filter(|c| at >= c.ran - slack && at <= c.end), dir, file);
    // Prefer a command that was already running when the file was stamped.
    pick(0.0).or_else(|| pick(FILE_CLOCK_SLACK_MS))
}

fn git_writes(
    dir: &Path, calls: &[&Call], pass: ReadPass, last: f64, in_pass: impl Fn(Option<(&Call, bool)>) -> bool,
    seen: &mut HashSet<String>, history: &mut WorktreeHistory,
) -> ControlFlow<()> {
    let time = |file: &str, new: bool| changed_at(&dir.join(file), new);
    let mut add = |owner, at, change| {
        if at <= last && in_pass(owner) { history.add(dir, owner, at, change, false) }
        else { ControlFlow::Continue(()) }
    };
    let first = calls.iter().map(|c| c.start).fold(f64::INFINITY, f64::min);
    let earliest = if pass == ReadPass::Selected {
        calls.iter().filter(|c| in_pass(Some((c, false)))).map(|c| c.ran).fold(f64::INFINITY, f64::min)
    } else {
        first
    };
    for (hash, at) in commits(dir) {
        // Git keeps whole seconds.
        if at < first - 1000.0 { continue; }
        if at >= earliest - 1000.0 {
            for change in commit_changes(dir, &hash).iter() {
                // The main agent may be committing your own work, or a subagent's.
                let committed = || best(calls.iter().copied().filter(|c| at >= c.ran - 1000.0 && at <= c.end), dir, &change.file)
                    .filter(|(c, _)| !c.main || authors(c, &change.file));
                // Untouched since the commit, the file still has the time it was written.
                match time(&change.file, change.status == Status::Added).filter(|written| *written < at + 1000.0) {
                    Some(written) => add(during(calls, dir, written, &change.file).or_else(committed), written, change.clone())?,
                    None => add(committed(), at, change.clone())?,
                }
            }
        }
        if pass == ReadPass::Selected { seen.insert(hash); }
    }
    if calls.iter().any(|c| in_pass(Some((c, false)))) {
        uncommitted(dir, |file, new| time(file, new).filter(|at| *at <= last)
            .and_then(|at| during(calls, dir, at, file)).is_some_and(|owner| in_pass(Some(owner))), |change| {
            if let Some(at) = time(&change.file, change.status == Status::Added) {
                add(during(calls, dir, at, &change.file), at, change)?;
            }
            ControlFlow::Continue(())
        })?;
    }
    ControlFlow::Continue(())
}

const MAX_HISTORY_PATCH_BYTES: usize = 32 << 20;
const MAX_HISTORY_WRITES: usize = 4000;

#[derive(Default)]
pub struct WorktreeHistory {
    pub writes: Vec<Write>,
    pub limited: bool,
    patch_bytes: usize,
}

impl WorktreeHistory {
    fn add(&mut self, dir: &Path, owner: Option<(&Call, bool)>, at: f64, change: Change, exact: bool) -> ControlFlow<()> {
        if self.patch_bytes + change.patch.len() > MAX_HISTORY_PATCH_BYTES || self.writes.len() >= MAX_HISTORY_WRITES {
            self.limited = true;
            return ControlFlow::Break(());
        }
        self.patch_bytes += change.patch.len();
        let file = dir.join(&change.file).to_string_lossy().into_owned();
        let patch = Change { file, ..change };
        let (session, call, shared) = owner.map_or_else(Default::default, |(call, shared)| (call.session.clone(), call.start, shared));
        self.writes.push(Write { session, call, at, change: patch, exact, recorded: false, shared });
        ControlFlow::Continue(())
    }
}

/// Where OpenCode keeps a project's snapshots: one bare repository per checkout.
pub fn snapshot_repos(project: &str) -> Vec<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()).map(PathBuf::from)
        .or_else(|| Some(std::env::home_dir()?.join(".local").join("share")));
    let plain = !project.is_empty() && project.bytes().all(|b| b.is_ascii_alphanumeric());
    data.filter(|_| plain).and_then(|data| std::fs::read_dir(data.join("opencode").join("snapshot").join(project)).ok())
        .into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.join("HEAD").is_file()).collect()
}

fn snapshot_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

type Diffs = LazyLock<Mutex<HashMap<(String, String), Arc<Vec<Change>>>>>;

/// What commands changed in the session's own folder, step by step, by absolute path.
/// `edits` are the recorded ones: a file edited while a command ran isn't the command's, unless it
/// names the file.
pub fn between_snapshots(steps: &[&Snapshots], edits: &[(PathBuf, f64)], repos: &[PathBuf], root: &Path) -> Vec<Write> {
    static SEEN: Diffs = LazyLock::new(Mutex::default);
    let Some(own) = git_root(root) else { return Vec::new() };
    let mut out: Vec<(Write, u8)> = Vec::new();
    for step in steps {
        if !snapshot_id(&step.from) || !snapshot_id(&step.to) { continue; }
        let key = (step.from.clone(), step.to.clone());
        let known = SEEN.lock().ok().and_then(|seen| seen.get(&key).cloned());
        let found = known.or_else(|| {
            let found = repos.iter().find_map(|repo| {
                answer(git(repo).arg("--git-dir").arg(repo).args(["diff-tree", "-r", "-p"]).args(DIFF).arg("--end-of-options").args([&step.from, &step.to]))
            })?;
            let found = Arc::new(changes(&format!("\n{found}")));
            if let Ok(mut seen) = SEEN.lock() {
                if seen.len() >= 512 {
                    seen.clear();
                }
                seen.insert(key, found.clone());
            }
            Some(found)
        }).unwrap_or_default();
        for change in found.iter() {
            let Some((call, _)) = best(step.calls.iter(), own, &change.file) else { continue };
            let score = evidence(call, own, &change.file);
            let file = own.join(&change.file);
            if score < 4 && edits.iter().any(|(edited, at)| *edited == file && *at >= step.start && *at <= step.at) {
                continue;
            }
            let file = file.to_string_lossy().into_owned();
            let write = Write {
                session: call.session.clone(), call: call.start, at: step.at,
                change: Change { file, ..change.clone() }, exact: true, recorded: false, shared: false,
            };
            // Two agents' steps can both span one change.
            match out.iter_mut().find(|(w, _)| w.session != write.session && w.change == write.change) {
                Some((held, top)) if score > *top => (*held, *top) = (write, score),
                Some((held, top)) => held.shared |= score == *top,
                None => out.push((write, score)),
            }
        }
    }
    out.into_iter().map(|(w, _)| w).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn sh(dir: &Path, script: &str) -> Call {
        let now = crate::state::wall_clock_ms;
        let start = now();
        let out = Command::new("sh").args(["-ec", script]).current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .envs([("GIT_AUTHOR_NAME", "t"), ("GIT_AUTHOR_EMAIL", "t@example.com"), ("GIT_COMMITTER_NAME", "t"), ("GIT_COMMITTER_EMAIL", "t@example.com")])
            .output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let output = String::from_utf8_lossy(&out.stdout).into_owned();
        Call { session: "ses_1".into(), main: false, start, ran: start, end: now(), dir: dir.to_owned(), command: script.to_owned(), output }
    }

    #[test]
    #[cfg(unix)]
    fn finds_what_commands_changed_in_a_worktree() {
        let base = std::env::current_dir().unwrap().join("target").join(format!("test-shell-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("repo");
        std::fs::create_dir_all(&root).unwrap();
        sh(&root, "git init -q; printf 'one\\ntwo\\n' > a.txt; echo x > b.txt; echo x > c.txt; git add .; git commit -qm start; git worktree add -q ../wt -b feature");
        let pause = || std::thread::sleep(std::time::Duration::from_millis(1100));
        let files = |calls: &[Call]| {
            let mut f: Vec<_> = find(calls, &root, None, |_| true).writes.into_iter().filter(|w| !w.session.is_empty()).map(|w| w.change.file.strip_prefix(base.to_str().unwrap()).unwrap().to_owned()).collect();
            f.sort();
            f
        };
        pause();
        let commit = sh(&root, "cd ../wt && sed 's/two/2/' a.txt > t && mv t a.txt && git commit -qam edit");
        pause();
        let loose = sh(&root, "cd ../wt && echo y > b.txt && echo new > new.txt");
        pause();
        // Someone else: neither its file nor its time belongs to the two calls.
        sh(&root, "cd ../wt && echo z > c.txt");
        let calls = [commit.clone(), loose.clone()];
        assert_eq!(files(&calls), ["/wt/a.txt", "/wt/b.txt", "/wt/new.txt"]);
        let found = find(&calls, &root, None, |_| true).writes;
        assert_eq!(found[0].call, commit.start);
        assert!(found[0].change.patch.ends_with("@@ -1,2 +1,2 @@\n one\n-two\n+2\n"), "{}", found[0].change.patch);
        assert_eq!((found[0].change.additions, found[0].change.deletions, found[0].change.status), (1, 1, Status::Modified));
        assert_eq!(files(&[Call { command: "ls".into(), ..loose.clone() }]), Vec::<String>::new(), "a command elsewhere isn't blamed");

        // Committed later by someone else, the files still belong to the command that wrote them.
        sh(&root, "cd ../wt && git add . && git commit -qm rest");
        assert_eq!(files(&calls), ["/wt/a.txt", "/wt/b.txt", "/wt/new.txt"]);

        // The worktree is gone, but the commit it announced isn't.
        pause();
        let last = sh(&root, "cd ../wt && echo q > b.txt && git commit -am last");
        sh(&root, "git worktree remove ../wt");
        let last = Call { command: last.command.replace("../wt", base.join("wt").to_str().unwrap()), ..last };
        assert_eq!(files(&[last]), ["/wt/b.txt"]);
        // A commit in the session's own folder is in its snapshot already.
        let own = sh(&root, "echo own > b.txt; git commit -am 'own /no/such/path'");
        assert_eq!(files(&[own]), Vec::<String>::new());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    fn base(name: &str) -> PathBuf {
        let base = std::env::current_dir().unwrap().join("target").join(format!("test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("repo")).unwrap();
        base
    }

    /// (file, what it held before, what it held after), relative to the worktree.
    #[cfg(unix)]
    fn steps(found: &[Write], wt: &Path) -> Vec<(String, String, String)> {
        found.iter().map(|w| {
            let (old, new, _) = crate::map::sides(&w.change.patch);
            (w.change.file.strip_prefix(wt.to_str().unwrap()).unwrap()[1..].to_owned(), old, new)
        }).collect()
    }

    #[test]
    #[cfg(unix)]
    fn recorded_versions_survive_being_overwritten_deleted_and_removed() {
        let base = base("record");
        let (root, wt, store) = (base.join("repo"), base.join("wt"), base.join("store"));
        sh(&root, "git init -q; echo 1 > a.txt; echo old > pulled.txt; git add .; git commit -qm start; git worktree add -q ../wt -b feature");
        let look = || recorder::capture(&store, &wt).expect("capture");
        let status = || sh(&wt, "git status --porcelain; git count-objects").output;
        look();
        let before = status();
        let mut calls = Vec::new();
        for script in ["echo 2 > a.txt; echo n > new.txt", "echo 3 > a.txt; rm new.txt", "git checkout a.txt"] {
            calls.push(sh(&wt, script));
            look();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(status(), before, "the worktree's own repository is untouched");
        // What a commit brings in is Git's to explain.
        sh(&wt, "echo new > pulled.txt; git commit -qam pull");
        look();
        let found = || find(&calls, &root, Some(&store), |_| true).writes.into_iter().filter(|w| w.exact).collect::<Vec<_>>();
        let expect = [("a.txt", "1
", "2
"), ("new.txt", "", "n
"), ("a.txt", "2
", "3
"), ("new.txt", "n
", ""), ("a.txt", "3
", "1
")]
            .map(|(f, a, b)| (f.to_owned(), a.to_owned(), b.to_owned()));
        assert_eq!(steps(&found(), &wt), expect);
        assert!(found().iter().zip([0, 0, 1, 1, 2]).all(|(w, i)| w.call == calls[i].start && !w.shared));
        sh(&root, "git worktree remove --force ../wt; git branch -D feature");
        assert_eq!(steps(&found(), &wt), expect, "even with the worktree gone");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn attributes_early_worktree_writes_despite_clock_lag() {
        let base = base("clock-lag");
        let (root, wt, store) = (base.join("repo"), base.join("wt"), base.join("store"));
        sh(&root, "git init -q; git commit --allow-empty -qm start; git worktree add -q ../wt -b feature");
        assert_eq!(recorder::capture(&store, &wt), Some(false));
        let mut call = sh(&wt, "echo new > early.txt");
        assert_eq!(recorder::capture(&store, &wt), Some(true));
        let at = changed_at(&wt.join("early.txt"), true).unwrap();

        for source in [None, Some(store.as_path())] {
            for (start, end, expected) in [(at + 5.0, at + 20.0, true), (at + 11.0, at + 20.0, false), (at - 5.0, at - 1.0, false)] {
                (call.start, call.ran, call.end) = (start, start, end);
                let found = find(std::slice::from_ref(&call), &root, source, |_| true).writes;
                assert_eq!(found.iter().any(|w| w.call == start && w.exact == source.is_some()), expected, "offset {}, recorded: {}", start - at, source.is_some());
            }
            let active = Call { start: at - 5.0, ran: at - 5.0, end: at, ..call.clone() };
            let later = Call { start: at + 5.0, ran: at + 5.0, end: at + 20.0, ..call.clone() };
            let found = find(&[active, later], &root, source, |_| true).writes;
            let owners: Vec<_> = found.iter().filter(|w| w.exact == source.is_some()).map(|w| w.call).collect();
            assert_eq!(owners, [at - 5.0]);
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_change_goes_to_the_call_that_explains_it_best() {
        let wt = Path::new("/wt");
        let call = |session: &str, start: f64, command: &str| Call { session: session.into(), start, end: 9.0, dir: wt.into(), command: command.into(), ..Call::default() };
        let (sed, test, fmt) = (call("ses_1", 1.0, "sed -i s/a/b/ src/lib.rs"), call("ses_2", 2.0, "cargo test"), call("ses_2", 3.0, "cargo fmt"));
        let pick = |calls: &[&Call], file: &str| best(calls.iter().copied(), wt, file).map(|(c, shared)| (c.start, shared));
        assert_eq!(pick(&[&sed, &test, &fmt], "src/lib.rs"), Some((1.0, false)), "it names the file");
        assert_eq!(pick(&[&test, &fmt], "src/x.rs"), Some((3.0, false)), "it writes files");
        assert_eq!(pick(&[&sed, &fmt], "src/x.rs"), Some((3.0, true)), "either could have");
        let folder = call("ses_1", 1.0, "rm -rf ./src/");
        assert_eq!(pick(&[&folder, &fmt], "src/x.rs"), Some((1.0, false)), "it names its folder");
        assert_eq!(pick(&[&test], "src/x.rs"), Some((2.0, true)), "it was only there at the time");
        assert_eq!(pick(&[], "src/x.rs"), None);
        for looks in ["sed -n 1,5p src/x.rs", "cd /wt && git -C /wt diff 2>&1 | head -3; ls", "A=1 grep -rn x ."] {
            assert_eq!(pick(&[&call("ses_1", 1.0, looks)], "src/x.rs"), None, "{looks}");
        }
        for unsure in ["sed -i s/a/b/ y", "cat a > b", "echo $(make)", "git pull", "make; ls"] {
            assert!(!only_reads(unsure), "{unsure}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn moved_and_deleted_files_go_to_the_command_that_did_it() {
        let base = base("moved");
        let (root, wt) = (base.join("repo"), base.join("wt"));
        let pause = || std::thread::sleep(std::time::Duration::from_millis(30));
        sh(&root, "git init -q; mkdir a b; echo 1 > a/old.txt; echo 2 > b/gone.txt; echo 3 > b/keep.txt; git add .; git commit -qm start; git worktree add -q ../wt -b feature");
        pause();
        let moved = sh(&wt, "git mv a/old.txt new.txt");
        pause();
        let deleted = sh(&wt, "rm b/gone.txt");
        pause();
        let later = sh(&wt, "make || true");
        let calls = [moved, deleted, later];
        let mut found: Vec<_> = find(&calls, &root, None, |_| true).writes.into_iter().map(|w| (w.change.file.rsplit('/').next().unwrap().to_owned(), w.change.status, w.call)).collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(found, [("gone.txt".into(), Status::Deleted, calls[1].start), ("new.txt".into(), Status::Added, calls[0].start), ("old.txt".into(), Status::Deleted, calls[0].start)]);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn the_main_agent_committing_your_work_doesnt_make_it_its_own() {
        let base = base("yours");
        let root = base.join("repo");
        sh(&root, "git init -q; echo 1 > a.txt; git add .; git commit -qm start; git worktree add -q ../wt -b feature");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        sh(&root, "echo yours > ../wt/a.txt");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let commit = Call { main: true, ..sh(&root, "cd ../wt && git commit -qam yours") };
        let owners = |call: Call| find(&[call], &root, None, |_| true).writes.into_iter().map(|w| w.session).collect::<Vec<_>>();
        assert_eq!(owners(commit.clone()), [""]);
        assert_eq!(owners(Call { main: false, ..commit }), ["ses_1"], "a subagent's commit is shown with it");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn snapshots_around_a_step_show_what_its_commands_changed() {
        let base = base("steps");
        let root = base.join("repo");
        let from = sh(&root, "git init -q; echo 1 > a.txt; echo 1 > b.txt; git add .; git write-tree").output.trim().to_owned();
        let call = sh(&root, "echo 2 > a.txt; echo 2 > b.txt");
        let to = sh(&root, "git add .; git write-tree").output.trim().to_owned();
        let step = |calls: Vec<Call>| Snapshots { from: from.clone(), to: to.clone(), start: 1.0, at: 5.0, calls };
        let other = Call { session: "ses_2".into(), command: "python x.py; touch b.txt".into(), ..call.clone() };
        let (one, two) = (step(vec![Call { command: "python y.py".into(), ..call }]), step(vec![other]));
        let found = between_snapshots(&[&one, &two], &[], &[root.join(".git")], &root);
        assert_eq!(steps(&found, &root), ["a.txt", "b.txt"].map(|f| (f.to_owned(), "1\n".to_owned(), "2\n".to_owned())));
        assert_eq!(found.iter().map(|w| (w.session.as_str(), w.shared)).collect::<Vec<_>>(), [("ses_1", true), ("ses_2", false)]);
        let edited = [(root.join("a.txt"), 3.0), (root.join("b.txt"), 3.0)];
        let found = between_snapshots(&[&two], &edited, &[root.join(".git")], &root);
        assert_eq!(found.len(), 1, "an edit explains a.txt, and the command names b.txt");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn snapshot_ids_are_full_object_names() {
        for size in [40, 64] {
            assert!(snapshot_id(&"a".repeat(size)));
            assert!(!snapshot_id(&"z".repeat(size)));
        }
        assert!(!snapshot_id(&"0".repeat(39)));
        assert!(!snapshot_id("--output=file"));
    }

    #[test]
    #[cfg(unix)]
    fn only_project_worktrees_and_visible_files_are_recorded() {
        let base = base("scope");
        let (root, wt, store) = (base.join("repo"), base.join("wt"), base.join("store"));
        sh(&root, "git init -q; git commit -qm start --allow-empty; git worktree add -q ../wt -b feature; git init -q ../other");
        let call = sh(&root, "echo x > ../other/private");
        assert!(find(&[call], &root, None, |_| true).writes.is_empty());
        assert_eq!(recorder::worktrees(&root, &recorder::common_dir(&root).unwrap()), HashSet::from([wt.canonicalize().unwrap()]));
        sh(&wt, "echo x > visible");
        assert_eq!(recorder::capture(&store, &wt), Some(true));
        sh(&wt, "git config status.showUntrackedFiles no; echo changed > visible; echo x > private");
        assert_eq!(recorder::capture(&store, &wt), Some(false));
        assert!(uncommitted(&wt, |_, _| true, |_| ControlFlow::Break(())).is_continue());
        sh(&root, "mv ../wt ../moved; git init -q ../wt");
        assert!(recorder::worktrees(&root, &recorder::common_dir(&root).unwrap()).is_empty());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn shows_recordings_from_removed_temporary_worktrees() {
        let base = base("removed-temp");
        let root = base.join("repo");
        let store = base.join("store");
        let path = Path::new("/tmp").join(format!("test-removed-worktree-{}", std::process::id()));
        sh(&root, &format!("git init -q; echo one > a; git add .; git commit -qm first; git worktree add -qb feature '{}'", path.display()));
        let wt = path.canonicalize().unwrap();
        assert_eq!(recorder::capture(&store, &wt), Some(false));
        let call = sh(&path, "echo two > a");
        assert_eq!(recorder::capture(&store, &wt), Some(true));
        let found = || find(std::slice::from_ref(&call), &root, Some(&store), |_| true).writes.into_iter().filter(|w| w.exact).collect::<Vec<_>>();
        assert_eq!(found().len(), 1);
        sh(&root, &format!("git worktree remove --force '{}'", path.display()));
        assert!(is_scratch(&wt));
        assert_eq!(found().len(), 1);
        std::fs::create_dir(&wt).unwrap();
        assert_eq!(found().len(), 1, "an empty folder at that path is no longer a checkout");
        std::fs::remove_dir(&wt).unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn large_later_recordings_do_not_hide_earlier_turn_edits() {
        let base = base("recorded-range");
        let (root, wt, store) = (base.join("repo"), base.join("wt"), base.join("store"));
        sh(&root, "git init -q; echo one > a.txt; git add .; git commit -qm first; git worktree add -qb feature ../wt");
        assert_eq!(recorder::capture(&store, &wt), Some(false));
        let early = sh(&wt, "echo two > a.txt");
        assert_eq!(recorder::capture(&store, &wt), Some(true));
        let bulk = sh(&wt, "for n in 1 2 3 4 5 6 7 8 9; do { printf '%s' \"$n\"; dd if=/dev/zero bs=1024 count=2047 2>/dev/null | tr '\\000' x; } > \"large-$n.txt\"; done");
        assert_eq!(recorder::capture(&store, &wt), Some(true));
        let late = sh(&wt, "echo three > a.txt");
        assert_eq!(recorder::capture(&store, &wt), Some(true));

        let first = early.start;
        let calls = [early, bulk, late];
        let found = find(&calls, &root, Some(&store), |c| c.start == first).writes;
        let edits: Vec<_> = found.into_iter().filter(|w| w.exact).collect();
        assert_eq!(steps(&edits, &wt), [("a.txt".into(), "one\n".into(), "two\n".into())]);

        let found = find(&calls, &root, Some(&store), |_| true);
        assert!(!found.limited);
        let edits = found.writes.iter().filter(|w| w.exact && w.change.file.ends_with("/a.txt")).map(|w| (&w.change, false));
        let net = work::net(edits);
        assert_eq!(net.len(), 1);
        let (old, new, _) = crate::map::sides(&net[0].0.patch);
        assert_eq!((old.as_str(), new.as_str()), ("one\n", "three\n"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn prioritizes_selected_calls_in_all_worktrees_before_large_context() {
        let base = base("recorded-budget");
        let (root, wt, store) = (base.join("repo"), base.join("wt"), base.join("store"));
        let other = base.join("wt-later");
        sh(&root, "git init -q; echo one > a.txt; git add .; git commit -qm first; git worktree add -qb feature ../wt; git worktree add -qb other ../wt-later");
        assert_eq!(recorder::capture(&store, &wt), Some(false));
        assert_eq!(recorder::capture(&store, &other), Some(false));
        let bulk = sh(&wt, "for n in 00 01 02 03 04 05 06 07 08 09 10 11 12 13 14 15 16 17; do { printf '%s' \"$n\"; dd if=/dev/zero bs=1024 count=2020 2>/dev/null | tr '\\000' x; } | fold -w 128 > \"large-$n.txt\"; done");
        assert_eq!(recorder::capture(&store, &wt), Some(true));
        let late = sh(&wt, "echo two > a.txt; echo three > ../wt-later/a.txt");
        assert_eq!(recorder::capture(&store, &wt), Some(true));
        assert_eq!(recorder::capture(&store, &other), Some(true));
        let fallback = sh(&other, "echo committed > committed.txt; git add committed.txt; git commit -qm fallback; echo fallback > new.txt");

        let last = late.start;
        let fallback_at = fallback.start;
        let calls = [bulk, late, fallback];
        let all = find(&calls, &root, Some(&store), |_| true);
        assert!(all.limited);
        assert!(all.writes.iter().filter(|w| w.exact).count() < 19);
        assert!(all.writes.iter().map(|w| w.change.patch.len()).sum::<usize>() <= MAX_HISTORY_PATCH_BYTES);

        let selected = find(&calls, &root, Some(&store), |c| c.start >= last);
        assert!(selected.limited, "some prior context was too large");
        for (dir, text) in [(&wt, "two\n"), (&other, "three\n")] {
            let edits = selected.writes.iter().filter(|w| w.exact && w.call == last && Path::new(&w.change.file).starts_with(dir)).cloned().collect::<Vec<_>>();
            assert_eq!(steps(&edits, dir), [("a.txt".into(), "one\n".into(), text.into())], "{}", dir.display());
        }
        for file in ["committed.txt", "new.txt"] {
            assert!(selected.writes.iter().any(|w| !w.exact && w.call == fallback_at && Path::new(&w.change.file) == other.join(file)), "{file}");
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn checks_retained_patch_bytes_even_when_the_source_text_fits() {
        let change = work::change("a.txt", Some("one\n"), Some("two\n")).unwrap();
        let mut history = WorktreeHistory {
            patch_bytes: MAX_HISTORY_PATCH_BYTES - change.patch.len(),
            ..WorktreeHistory::default()
        };
        let dir = Path::new("/repo");
        assert!(history.add(dir, None, 1.0, change.clone(), true).is_continue());
        assert!(history.add(dir, None, 2.0, change, true).is_break());
        assert!(history.limited);
        assert_eq!(history.writes.len(), 1);
    }

    #[test]
    fn diffs_split_by_file_and_skip_binaries() {
        let c = changes("\ndiff --git a/a b/a\nindex 1..2 100644\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-diff --git a\n+x\ndiff --git a/i.png b/i.png\nBinary files differ\ndiff --git a/gone b/gone\ndeleted file mode 100644\n--- a/gone\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n");
        assert_eq!(c.iter().map(|c| (c.file.as_str(), c.status)).collect::<Vec<_>>(), [("a", Status::Modified), ("gone", Status::Deleted)]);
    }
}
