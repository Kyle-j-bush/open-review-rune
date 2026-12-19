//! Full lifecycle: setup, poll, on_key, a closure-built state, and on_ready.
//! `cargo run --example 01-app-structure_lifecycle -- --snap out.png --scene busy`

use std::time::Duration;

use rune::tok::{self, type_};
use rune::{App, AppSpec, Cx, El, Key, KeyEvent, Tx, Waker, col, text};

struct State {
    title: String,
    ticks: u64,
    due: Option<f64>,
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    let insets = cx.safe_area();
    col()
        .w_full()
        .h_full()
        .pt(insets[0])
        .pr(insets[1])
        .pb(insets[2])
        .pl(insets[3])
        .center()
        .gap(8.0)
        .fill(t.bg)
        .child(text(&s.title).font(type_::TITLE).color(t.text))
        .child(text(format!("{} ticks", s.ticks)).color(t.text_secondary))
}

/// Runs once at startup with a waker other threads call when data arrives.
fn setup(s: &mut State, wake: Waker) {
    s.title = "Lifecycle".into();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        wake();
    });
}

/// Runs at the start of every frame; return true only when visible state changed.
fn poll(s: &mut State, now: f64, _tx: &mut Tx) -> bool {
    if s.due.is_some_and(|due| now >= due) {
        s.due = None;
        s.ticks += 1;
        return true;
    }
    false
}

/// Keys the focused control did not consume. Return true to consume the key.
fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match &ev.key {
        Key::Escape => tx.quit(),
        Key::Text(t) if t == "r" => {
            s.ticks = 0;
            s.due = Some(0.5);
        }
        _ => return false,
    }
    true
}

fn main() {
    let spec = AppSpec::<State> {
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        scenes: &[("busy", |s| {
            s.title = "Busy".into();
            s.ticks = 7;
        })],
        ..AppSpec::without_init("Lifecycle", (360.0, 240.0), view)
    };
    App::new(spec)
        .init(|| State {
            title: "Starting".into(),
            ticks: 0,
            due: Some(0.5),
        })
        .on_ready(|_window| {
            // Start network, indexing, and tray work here.
        })
        .run();
}
