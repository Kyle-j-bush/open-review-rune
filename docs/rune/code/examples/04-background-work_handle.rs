//! `App::handle()` -> `AppHandle`: drive state from any thread with `update`,
//! `update_if`, and `wake` (wake just schedules `poll`). No `setup` / `Waker` needed.
//! Run headless: `cargo run --example 04-background-work_handle -- --snap out.png`

#![forbid(unsafe_code)]

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use rune::tok::{self, type_};
use rune::{App, AppSpec, Cx, El, Tx, col, text};

struct State {
    ticks: u64,
    note: String,
    pings: u32,
    rx: mpsc::Receiver<u32>,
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
        .child(text("AppHandle").font(type_::TITLE).color(t.text))
        .child(
            text(format!("{} ticks from update_if", s.ticks))
                .font(type_::BODY)
                .color(t.text),
        )
        .child(
            text(format!("{} pings drained by poll", s.pings))
                .font(type_::BODY)
                .color(t.text),
        )
        .child(text(s.note.clone()).font(type_::BODY).color(t.text_secondary))
}

fn poll(s: &mut State, _: f64, _: &mut Tx) -> bool {
    let mut changed = false;
    while let Ok(ping) = s.rx.try_recv() {
        s.pings += ping;
        changed = true;
    }
    changed
}

fn main() {
    let mut spec = AppSpec::without_init("AppHandle", (420.0, 300.0), view);
    spec.poll = Some(poll);
    let app = App::new(spec);
    // Handle can be cloned and sent to threads; calls before `run` apply once it starts.
    let handle = app.handle();
    let (tx, rx) = mpsc::channel();
    let app = app.init(move || State {
        ticks: 0,
        note: "starting".into(),
        pings: 0,
        rx,
    });

    let worker = handle.clone();
    thread::spawn(move || {
        for i in 0..30u64 {
            thread::sleep(Duration::from_millis(200));

            // `update_if`: runs on the UI thread; false skips redraw, true commits.
            worker.update_if(|s, _| {
                s.ticks += 1;
                true
            });

            // `update`: always marks the view dirty.
            worker.update(move |s, _| s.note = format!("worker step {i}"));

            // `wake` only wakes the event loop so `poll` runs; it does not touch state.
            if tx.send(1).is_ok() {
                worker.wake();
            }
        }
    });

    app.run();
}
