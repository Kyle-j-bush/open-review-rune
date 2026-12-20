//! Scenes stay offline, real runs connect, and on_quit flushes a background writer.
//! `cargo run --example 01-app-structure_guarded -- --snap out.png --scene demo`

use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;

use rune::tok::{self, type_};
use rune::{App, AppSpec, Cx, El, Tx, Waker, col, text};

struct Writer {
    tx: Option<Sender<String>>,
    join: Option<JoinHandle<()>>,
}

impl Writer {
    fn spawn() -> Self {
        let (tx, rx) = channel::<String>();
        let join = std::thread::spawn(move || {
            for line in rx {
                // Real code appends `line` to a file here.
                drop(line);
            }
        });
        Self { tx: Some(tx), join: Some(join) }
    }

    /// Closes the channel and waits for queued writes.
    fn finish(&mut self) {
        self.tx.take();
        if let Some(join) = self.join.take() {
            join.join().ok();
        }
    }
}

struct State {
    status: String,
    writer: Writer,
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    col()
        .w_full()
        .h_full()
        .center()
        .fill(t.bg)
        .child(text(&s.status).font(type_::TITLE).color(t.text))
}

fn has_arg(name: &str) -> bool {
    std::env::args().any(|a| a == name)
}

fn setup(s: &mut State, _wake: Waker) {
    // Scenes are made-up data: never touch the network or user files for them.
    if !has_arg("--scene") {
        s.status = "connecting".into();
        // Start threads here; call `_wake()` from them when data arrives.
    }
}

fn on_quit(s: &mut State, _tx: &mut Tx) {
    s.writer.finish();
}

fn main() {
    let spec = AppSpec::<State> {
        setup: Some(setup),
        scenes: &[("demo", |s| s.status = "demo data".into())],
        ..AppSpec::without_init("Guarded", (360.0, 200.0), view)
    };
    App::new(spec)
        .on_quit(on_quit)
        .init(|| State { status: "idle".into(), writer: Writer::spawn() })
        .run();
}
