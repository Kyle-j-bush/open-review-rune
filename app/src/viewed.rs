//! Remembers which file changes you've marked viewed, on this machine only.
//!
//! A mark is tied to the exact patch: if the agent changes the file again, the mark clears,
//! like GitHub's "Viewed" box. Marks live in one text file, one per line, written by a
//! background thread so the UI never waits on the disk.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

/// Oldest marks are dropped past this many.
const MAX_MARKS: usize = 20_000;

pub struct Viewed {
    order: Vec<String>,
    set: HashSet<String>,
    saver: Option<Saver>,
}

/// The background writer: one pending snapshot (newer replaces older), or `None` to stop.
pub(crate) struct Saver {
    slot: Arc<(Mutex<Slot>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Slot {
    pending: Option<String>,
    stop: bool,
}

impl Saver {
    pub(crate) fn start(path: PathBuf) -> Option<Saver> {
        let writer = path.file_stem()?.to_string_lossy().into_owned();
        let slot: Arc<(Mutex<Slot>, Condvar)> = Arc::default();
        let shared = Arc::clone(&slot);
        let thread = std::thread::Builder::new()
            .name(format!("{writer}-writer"))
            .spawn(move || {
                let (lock, ready) = &*shared;
                loop {
                    let (snapshot, stop) = {
                        let Ok(mut slot) = lock.lock() else { return };
                        while slot.pending.is_none() && !slot.stop {
                            let Ok(next) = ready.wait(slot) else { return };
                            slot = next;
                        }
                        (slot.pending.take(), slot.stop)
                    };
                    if let Some(snapshot) = snapshot {
                        write_atomically(&path, &snapshot);
                    }
                    if stop {
                        return;
                    }
                }
            })
            .map_err(|e| eprintln!("open-review: couldn't start {writer} writer: {e}"))
            .ok()?;
        Some(Saver { slot, thread: Some(thread) })
    }

    pub(crate) fn save(&self, snapshot: String) {
        let (lock, ready) = &*self.slot;
        if let Ok(mut slot) = lock.lock() {
            slot.pending = Some(snapshot);
            ready.notify_one();
        }
    }

    /// Writes anything pending and waits for the disk.
    pub(crate) fn finish(&mut self) {
        let (lock, ready) = &*self.slot;
        if let Ok(mut slot) = lock.lock() {
            slot.stop = true;
            ready.notify_one();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn write_atomically(path: &Path, text: &str) {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&tmp, text));
    if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, path)) {
        eprintln!("open-review: couldn't save {}: {e}", path.display());
    }
}

/// A stable 64-bit FNV-1a hash (std's hasher may change between Rust releases).
pub(crate) fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// The mark for `file`'s `patch`, scoped to a session or folder.
pub fn mark(scope: &str, file: &str, patch: &str) -> String {
    format!("{}\t{}\t{:016x}", one_field(scope), one_field(file), fnv(patch))
}

/// Keeps a mark on one line with three fields: a name with a tab or line break in it is stored
/// as its bytes in hex. Ordinary names (Windows backslashes included) are left exactly as they are.
fn one_field(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains(['\t', '\n', '\r']) {
        return text.into();
    }
    let mut out = String::from("hex:");
    for b in text.bytes() {
        out.push_str(&format!("{b:02x}"));
    }
    out.into()
}

pub(crate) fn data_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OPEN_REVIEW_DATA").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    if cfg!(windows) {
        return Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Open Review"));
    }
    let home = std::env::home_dir()?;
    let dir = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Open Review")
    } else {
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share")).join("open-review")
    };
    Some(dir)
}

impl Viewed {
    /// An empty store that never touches the disk (tests and snapshots).
    pub fn in_memory() -> Viewed {
        Viewed { order: Vec::new(), set: HashSet::new(), saver: None }
    }

    /// Loads saved marks and starts the background writer.
    pub fn load() -> Viewed {
        let Some(dir) = data_dir() else { return Viewed::in_memory() };
        let path = dir.join("viewed.txt");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut viewed = Viewed::in_memory();
        for line in text.lines().filter(|l| !l.is_empty()) {
            viewed.insert(line.to_owned());
        }
        viewed.saver = Saver::start(path);
        viewed
    }

    pub fn contains(&self, mark: &str) -> bool {
        self.set.contains(mark)
    }

    fn insert(&mut self, mark: String) {
        if self.set.insert(mark.clone()) {
            self.order.push(mark);
        }
        if self.order.len() > MAX_MARKS {
            let extra = self.order.len() - MAX_MARKS;
            for old in self.order.drain(..extra) {
                self.set.remove(&old);
            }
        }
    }

    /// Marks or unmarks, then saves in the background. Returns whether it's now viewed.
    pub fn toggle(&mut self, mark: String) -> bool {
        let now = if self.set.remove(&mark) {
            self.order.retain(|m| *m != mark);
            false
        } else {
            self.insert(mark);
            true
        };
        if let Some(saver) = &self.saver {
            let mut snapshot = self.order.join("\n");
            snapshot.push('\n');
            saver.save(snapshot);
        }
        now
    }

    /// Flushes pending marks to disk; call when the app quits.
    pub fn finish(&mut self) {
        if let Some(saver) = &mut self.saver {
            saver.finish();
        }
        self.saver = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_patch_clears_the_mark() {
        let mut v = Viewed::in_memory();
        let first = mark("ses_1", "a.rs", "+one");
        assert!(v.toggle(first.clone()));
        assert!(v.contains(&first));
        assert!(!v.contains(&mark("ses_1", "a.rs", "+one\n+two")));
        assert!(!v.toggle(first.clone()));
        assert!(!v.contains(&first));
    }

    #[test]
    fn odd_file_names_make_one_line() {
        let m = mark("ses_1", "a\tb\nc.rs", "+x");
        assert!(!m.contains('\n') && m.split('\t').count() == 3);
        assert_ne!(m, mark("ses_1", "a\\tb\\nc.rs", "+x"), "doesn't collide with literal backslashes");
        assert_eq!(mark("ses_1", r"src\a.rs", "+x"), format!("ses_1\tsrc\\a.rs\t{:016x}", fnv("+x")), "Windows paths are unchanged");
        assert_eq!(mark("ses_1", "src/a.rs", "+x"), format!("ses_1\tsrc/a.rs\t{:016x}", fnv("+x")), "plain names are unchanged");
    }

    #[test]
    fn keeps_the_newest_marks() {
        let mut v = Viewed::in_memory();
        for i in 0..MAX_MARKS + 5 {
            v.toggle(format!("m{i}"));
        }
        assert!(!v.contains("m0") && !v.contains("m4"));
        assert!(v.contains("m5") && v.contains(&format!("m{}", MAX_MARKS + 4)));
    }
}
