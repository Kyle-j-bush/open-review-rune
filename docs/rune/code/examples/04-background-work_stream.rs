//! A long-lived worker thread feeds `std::sync::mpsc`; after each send it calls the
//! `Waker` stored from `AppSpec::setup`, so `poll` runs and drains the channel on the UI
//! thread. Run headless: `cargo run --example 04-background-work_stream -- --snap out.png`

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use rune::tok::{self, type_};
use rune::{App, AppSpec, Cx, El, Tx, col, text};

struct State {
    lines: Vec<String>,
    tx: mpsc::Sender<String>,
    rx: mpsc::Receiver<String>,
    stop: Arc<AtomicBool>,
}

fn init() -> State {
    let (tx, rx) = mpsc::channel();
    State {
        lines: Vec::new(),
        tx,
        rx,
        stop: Arc::new(AtomicBool::new(false)),
    }
}

fn start_worker(s: &mut State, waker: rune::Waker) {
    // `State` keeps `tx` to hand out more work; the thread gets its own clone.
    let tx = s.tx.clone();
    let stop = Arc::clone(&s.stop);
    // Long-lived thread: one per stream. The app's Waker wakes the event loop.
    let spawned = thread::Builder::new()
        .name("price-stream".into())
        .spawn(move || {
            for i in 0..60 {
                thread::sleep(Duration::from_millis(250));
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                if tx.send(format!("price tick {i}")).is_err() {
                    break; // the receiver (app state) is gone
                }
                waker();
            }
        });
    if let Err(err) = spawned {
        s.lines.push(format!("worker failed to start: {err}"));
    }
}

fn poll(s: &mut State, _: f64, _: &mut Tx) -> bool {
    // Runs on the UI thread, also while the window is hidden, after the waker fires.
    let mut changed = false;
    while let Ok(line) = s.rx.try_recv() {
        s.lines.push(line);
        if s.lines.len() > 8 {
            s.lines.remove(0);
        }
        changed = true;
    }
    changed
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    col()
        .w_full()
        .h_full()
        .px(16.0)
        .py(16.0)
        .gap(8.0)
        .fill(t.bg)
        .child(text("Stream").font(type_::TITLE).color(t.text))
        .child(
            col()
                .key("lines")
                .w_full()
                .grow(1.0)
                .gap(4.0)
                .padding(12.0)
                .radius(8.0)
                .fill(t.card)
                .children(
                    s.lines
                        .iter()
                        .map(|line| text(line.clone()).font(type_::BODY).color(t.text)),
                ),
        )
}

fn main() {
    App::new(AppSpec {
        setup: Some(start_worker),
        poll: Some(poll),
        ..AppSpec::new("Stream", (420.0, 320.0), init, view)
    })
    // State outlives a closed window: tell the thread to stop when the window closes.
    .on_close(|s: &mut State, _| s.stop.store(true, Ordering::Relaxed))
    .run();
}
