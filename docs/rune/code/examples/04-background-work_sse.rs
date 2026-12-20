//! Server-sent events on a long-lived thread, reconnecting quietly, stopping when the app is gone.
//! The thread sends over `mpsc`; `poll` drains. Run: `cargo run --example 04-background-work_sse`

#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader};
use std::sync::mpsc;
use std::time::Duration;

use rune::tok::{self, type_};
use rune::{AppSpec, Cx, El, Tx, col, text};
use rune_http::{Client, ClientConfig, Request};

const URL: &str = "http://127.0.0.1:8080/events";

struct State {
    events: Vec<String>,
    rx: mpsc::Receiver<String>,
    tx: mpsc::Sender<String>,
}

fn init() -> State {
    let (tx, rx) = mpsc::channel();
    State { events: Vec::new(), rx, tx }
}

/// Reads one connection. Returns when the stream ends, errors, times out, or `on_event` says stop.
fn read_stream(lifetime: Duration, mut on_event: impl FnMut(String) -> bool) {
    // No idle timeout exists: bound the whole connection, then the caller reconnects.
    let client = Client::with_config(ClientConfig::new().timeout(Some(lifetime)));
    let request = Request::get(URL).header("Accept", "text/event-stream");
    let Ok(response) = client.send(&request) else { return };
    if response.status() != 200 {
        return;
    }
    for line in BufReader::new(response.into_body()).lines() {
        let Ok(line) = line else { return };
        if let Some(data) = line.strip_prefix("data:")
            && !on_event(data.trim().to_owned())
        {
            return;
        }
    }
}

fn setup(s: &mut State, waker: rune::Waker) {
    let tx = s.tx.clone();
    let _ = std::thread::Builder::new().name("events".into()).spawn(move || {
        loop {
            let mut open = true;
            read_stream(Duration::from_secs(300), |data| {
                open = tx.send(data).is_ok(); // Err: receiver dropped, the app is quitting
                if open {
                    waker();
                }
                open // false ends the read loop
            });
            if !open {
                return;
            }
            std::thread::sleep(Duration::from_secs(2)); // quiet reconnect
        }
    });
}

fn poll(s: &mut State, _: f64, _: &mut Tx) -> bool {
    let mut changed = false;
    while let Ok(data) = s.rx.try_recv() {
        s.events.push(data);
        if s.events.len() > 20 {
            s.events.remove(0);
        }
        changed = true;
    }
    changed
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    col().w_full().h_full().px(16.0).py(16.0).gap(4.0).fill(t.bg).children(
        s.events.iter().map(|e| text(e.clone()).font(type_::BODY).color(t.text)),
    )
}

fn main() {
    rune::run(AppSpec { setup: Some(setup), poll: Some(poll), ..AppSpec::new("Events", (420.0, 320.0), init, view) });
}
