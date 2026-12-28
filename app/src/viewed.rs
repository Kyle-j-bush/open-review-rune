//! Remembers which file changes you've marked viewed, on this machine only.
//!
//! A mark is tied to the exact patch: if the agent changes the file again, the mark clears,
//! like GitHub's "Viewed" box. Marks live in one text file, one per line, written by a
//! background thread so the UI never waits on the disk.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

/// Oldest marks are dropped past this many.
const MAX_MARKS: usize = 20_000;

pub struct Viewed {
    order: Vec<String>,
    set: HashSet<String>,
    saver: Option<Saver<(String, bool)>>,
}

/// The background writer drains pending changes in batches.
pub(crate) struct Saver<T> {
    slot: Arc<(Mutex<Slot<T>>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

struct Slot<T> {
    pending: Vec<T>,
    stop: bool,
}

impl<T: Send + 'static> Saver<T> {
    pub(crate) fn start(path: PathBuf, write: fn(&Path, Vec<T>) -> io::Result<()>) -> Option<Self> {
        let writer = path.file_stem()?.to_string_lossy().into_owned();
        let slot = Arc::new((Mutex::new(Slot { pending: Vec::new(), stop: false }), Condvar::new()));
        let shared = Arc::clone(&slot);
        let thread = std::thread::Builder::new()
            .name(format!("{writer}-writer"))
            .spawn(move || {
                let (lock, ready) = &*shared;
                loop {
                    let (pending, stop) = {
                        let Ok(mut slot) = lock.lock() else { return };
                        while slot.pending.is_empty() && !slot.stop {
                            let Ok(next) = ready.wait(slot) else { return };
                            slot = next;
                        }
                        (std::mem::take(&mut slot.pending), slot.stop)
                    };
                    if !pending.is_empty()
                        && let Err(e) = path.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| write(&path, pending))
                    {
                        eprintln!("open-review: couldn't save {}: {e}", path.display());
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

    pub(crate) fn save(&self, change: T) {
        let (lock, ready) = &*self.slot;
        if let Ok(mut slot) = lock.lock() {
            slot.pending.push(change);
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

pub(crate) fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
}

fn read_marks(path: &Path) -> io::Result<Viewed> {
    let mut marks = Viewed::in_memory();
    match fs::read_to_string(path) {
        Ok(text) => {
            for line in text.lines().filter(|l| !l.is_empty()) {
                marks.insert(line.to_owned());
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(marks)
}

fn write_marks(path: &Path, changes: Vec<(String, bool)>) -> io::Result<()> {
    // Lock a separate file so replacing viewed.txt doesn't swap out the locked inode.
    let lock = File::options().write(true).create(true).truncate(false).open(path.with_extension("lock"))?;
    lock.lock()?;
    let mut marks = read_marks(path)?;
    for (mark, viewed) in changes {
        marks.set_mark(&mark, viewed);
    }
    let mut text = marks.order.join("\n");
    text.push('\n');
    write_atomically(path, &text)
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
    if cfg!(target_os = "macos") {
        Some(std::env::home_dir()?.join("Library/Application Support/Open Review"))
    } else {
        xdg_data_dir(std::env::var_os("XDG_DATA_HOME").map(PathBuf::from), std::env::home_dir())
    }
}

fn xdg_data_dir(xdg: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    xdg.filter(|dir| dir.is_absolute())
        .or_else(|| home.map(|home| home.join(".local/share")))
        .map(|dir| dir.join("open-review"))
}

impl Viewed {
    /// An empty store that never touches the disk (tests and snapshots).
    pub fn in_memory() -> Viewed {
        Viewed { order: Vec::new(), set: HashSet::new(), saver: None }
    }

    /// Loads saved marks and starts the background writer.
    pub fn load() -> Viewed {
        let Some(dir) = data_dir() else { return Viewed::in_memory() };
        Viewed::load_from(dir.join("viewed.txt"))
    }

    fn load_from(path: PathBuf) -> Viewed {
        let mut viewed = match read_marks(&path) {
            Ok(viewed) => viewed,
            Err(e) => {
                eprintln!("open-review: couldn't load {}: {e}", path.display());
                return Viewed::in_memory();
            }
        };
        viewed.saver = Saver::start(path, write_marks);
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

    fn set_mark(&mut self, mark: &str, viewed: bool) {
        if viewed {
            self.insert(mark.to_owned());
        } else if self.set.remove(mark) {
            self.order.retain(|m| m != mark);
        }
    }

    /// Marks or unmarks, then saves in the background. Returns whether it's now viewed.
    pub fn toggle(&mut self, mark: String) -> bool {
        let now = !self.contains(&mark);
        self.set_mark(&mark, now);
        if let Some(saver) = &self.saver {
            saver.save((mark, now));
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

    #[test]
    fn stale_windows_preserve_each_others_additions_and_removals() -> std::io::Result<()> {
        let dir = PathBuf::from("target").join(format!("test-viewed-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("viewed.txt");
        std::fs::write(&path, "old\n")?;
        let mut first = Viewed::load_from(path.clone());
        let mut second = Viewed::load_from(path.clone());
        assert!(!first.toggle("old".into()));
        assert!(first.toggle("first".into()));
        first.finish();
        assert!(second.toggle("second".into()));
        second.finish();
        let text = std::fs::read_to_string(&path)?;
        assert_eq!(text, "first\nsecond\n");

        let mut first = Viewed::load_from(path.clone());
        let mut second = Viewed::load_from(path.clone());
        assert!(first.toggle("third".into()));
        assert!(second.toggle("fourth".into()));
        first.finish();
        second.finish();
        let text = std::fs::read_to_string(path)?;
        std::fs::remove_dir_all(dir)?;
        assert_eq!(text.lines().collect::<HashSet<_>>(), HashSet::from(["first", "second", "third", "fourth"]));
        Ok(())
    }

    #[test]
    fn unreadable_marks_are_never_overwritten() -> std::io::Result<()> {
        let dir = PathBuf::from("target").join(format!("test-unreadable-marks-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("viewed.txt");
        let invalid = [0xff];
        std::fs::write(&path, invalid)?;
        let mut failed_at_load = Viewed::load_from(path.clone());
        failed_at_load.toggle("new".into());
        failed_at_load.finish();
        let after_load = std::fs::read(&path)?;

        std::fs::write(&path, "old\n")?;
        let mut failed_at_save = Viewed::load_from(path.clone());
        std::fs::write(&path, invalid)?;
        failed_at_save.toggle("new".into());
        failed_at_save.finish();
        let after_save = std::fs::read(path)?;
        std::fs::remove_dir_all(dir)?;
        assert_eq!(after_load, invalid);
        assert_eq!(after_save, invalid);
        Ok(())
    }

    #[test]
    fn xdg_data_home_must_be_absolute() -> std::io::Result<()> {
        let home = std::env::current_dir()?;
        let fallback = home.join(".local/share/open-review");
        for xdg in [None, Some("".into()), Some("relative".into())] {
            assert_eq!(xdg_data_dir(xdg, Some(home.clone())), Some(fallback.clone()));
        }
        assert_eq!(xdg_data_dir(Some(home.clone()), None), Some(home.join("open-review")));
        assert_eq!(xdg_data_dir(None, None), None);
        Ok(())
    }
}
