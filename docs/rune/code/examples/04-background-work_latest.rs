//! `rune::Latest`: debounced search work runs off the UI thread; only the newest
//! query's answer lands, `poll` takes it on the UI thread, and a `Waker` woke `poll`.
//! Run headless: `cargo run --example 04-background-work_latest -- --snap out.png`

#![forbid(unsafe_code)]

use std::time::Duration;

use rune::tok::{self, type_};
use rune::{App, AppSpec, Cx, El, Latest, TextEdit, Tx, col, el, row, text, text_input};

struct State {
    query: TextEdit,
    hits: Vec<String>,
    results: Latest<Vec<String>>,
}

fn init() -> State {
    State {
        query: TextEdit::new("ru"),
        hits: Vec::new(),
        // Built in `init`, so the debounce is set once; `setup` attaches the waker.
        results: Latest::default().debounce(Duration::from_millis(120)),
    }
}

// Blocking work: pretend this is an index lookup or a socket call.
fn search(query: String) -> Vec<String> {
    std::thread::sleep(Duration::from_millis(30));
    let corpus = ["rune", "runner", "rust", "rubber", "route", "layout", "gpu"];
    corpus
        .iter()
        .filter(|word| word.contains(&query))
        .map(|word| (*word).to_owned())
        .collect()
}

fn request_if_changed(s: &mut State) {
    let query = s.query.text.trim().to_owned();
    // Same key as the last `request_if_changed` does not restart work or reset its debounce.
    s.results.request_if_changed(&query, search);
}

fn refresh(s: &mut State) {
    let query = s.query.text.trim().to_owned();
    // `request` always supersedes, even for an unchanged input (a Retry/Refresh button).
    s.results.request(query, search);
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    let status = if s.results.is_pending() {
        "Searching…"
    } else if s.hits.is_empty() {
        "No matches"
    } else {
        "Matches"
    };
    let field = text_input(&s.query, type_::BODY)
        .key("query")
        .label("Query")
        .grow(1.0)
        .h(40.0)
        .padding(10.0)
        .radius(8.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .color(t.text)
        .on_edit(|s: &mut State| &mut s.query)
        .on_input_change(|s: &mut State, _| request_if_changed(s))
        .on_submit(|s: &mut State, _| refresh(s));
    let button = el()
        .key("refresh")
        .role("button")
        .label("Search again")
        .h(40.0)
        .px(16.0)
        .center()
        .radius(8.0)
        .fill(t.control_off)
        .on_press(|s: &mut State| refresh(s))
        .child(text("Search again").font(type_::LABEL).color(t.text));
    col()
        .w_full()
        .h_full()
        .px(16.0)
        .py(16.0)
        .gap(12.0)
        .fill(t.bg)
        .child(text("Latest search").font(type_::TITLE).color(t.text))
        .child(row().w_full().gap(8.0).child(field).child(button))
        .child(text(status).font(type_::LABEL).color(t.text_secondary))
        .child(
            col()
                .key("hits")
                .w_full()
                .grow(1.0)
                .gap(4.0)
                .padding(12.0)
                .radius(8.0)
                .fill(t.card)
                .children(s.hits.iter().map(|hit| {
                    text(hit.clone()).font(type_::BODY).color(t.text)
                })),
        )
}

fn poll(s: &mut State, _: f64, _: &mut Tx) -> bool {
    // Runs on the UI thread. Only the newest request's answer can be here.
    let Some(hits) = s.results.take() else {
        return false;
    };
    s.hits = hits;
    true
}

fn main() {
    let app = App::new(AppSpec {
        setup: Some(|s: &mut State, waker| s.results.set_waker(waker)),
        poll: Some(poll),
        ..AppSpec::new("Latest Search", (480.0, 420.0), init, view)
    })
    // State outlives a closed window; stop pending requests when the window closes.
    .on_close(|s: &mut State, _| s.results.cancel());
    app.run();
}
