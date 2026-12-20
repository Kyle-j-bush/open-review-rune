//! Small state saved off the UI thread: newest snapshot wins, written to a temp file then
//! renamed, and flushed from `on_quit`. Run: `cargo run --example 04-background-work_persist`

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use rune::tok::{self, type_};
use rune::{App, AppSpec, Cx, El, Tx, col, row, text};

#[derive(Default)]
struct Slot {
    pending: Option<String>,
    stop: bool,
}

struct Saver {
    slot: Arc<(Mutex<Slot>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

fn write_atomically(path: &Path, text: &str) {
    let tmp = path.with_extension("tmp");
    let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&tmp, text));
    if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, path)) {
        eprintln!("couldn't save {}: {e}", path.display());
    }
}

impl Saver {
    fn start(path: PathBuf) -> Option<Saver> {
        let slot: Arc<(Mutex<Slot>, Condvar)> = Arc::default();
        let shared = Arc::clone(&slot);
        let thread = std::thread::Builder::new()
            .name("saver".into())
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
            .ok()?;
        Some(Saver { slot, thread: Some(thread) })
    }

    /// Replaces any snapshot the writer hasn't picked up yet.
    fn save(&self, snapshot: String) {
        let (lock, ready) = &*self.slot;
        if let Ok(mut slot) = lock.lock() {
            slot.pending = Some(snapshot);
            ready.notify_one();
        }
    }

    /// Writes what is pending, then waits for the disk. Call from `on_quit`.
    fn finish(&mut self) {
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

struct State {
    count: u32,
    saver: Option<Saver>,
}

fn init() -> State {
    let path = std::env::temp_dir().join("rune-docs-persist").join("count.txt");
    let count = std::fs::read_to_string(&path).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
    State { count, saver: Saver::start(path) }
}

fn bump(s: &mut State) {
    s.count += 1;
    if let Some(saver) = &s.saver {
        saver.save(s.count.to_string());
    }
}

fn on_quit(s: &mut State, _: &mut Tx) {
    if let Some(saver) = &mut s.saver {
        saver.finish();
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    let button = row().px(12.0).py(6.0).radius(6.0).fill(t.card).key("bump").on_press(bump)
        .child(text("Count").font(type_::BODY).color(t.text));
    col().w_full().h_full().px(16.0).py(16.0).gap(12.0).fill(t.bg)
        .child(text(format!("Saved count: {}", s.count)).font(type_::BODY).color(t.text))
        .child(button)
}

fn main() {
    App::new(AppSpec::new("Persist", (320.0, 200.0), init, view)).on_quit(on_quit).run();
}
