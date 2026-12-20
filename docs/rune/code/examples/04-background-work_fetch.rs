//! Loading / error / ready list fetched with rune-http + rune-json through `Latest`.
//! Answers carry the URL that asked, so a stale answer is never shown for a new URL.
//! Run headless: `cargo run --example 04-background-work_fetch -- --snap out.png`

#![forbid(unsafe_code)]

use std::time::Duration;

use rune::tok::{self, type_};
use rune::{App, AppSpec, Cx, El, Latest, Tx, col, row, text};
use rune_http::{Client, ClientConfig, ProxyConfig, Request};

fn local_origin(url: &str) -> Option<String> {
    let addr = url.strip_prefix("http://")?.parse::<std::net::SocketAddr>().ok()?;
    addr.ip().is_loopback().then(|| format!("http://{addr}"))
}

#[test]
fn only_loopback_origins() {
    assert!(local_origin("http://[::1]:8080").is_some());
    assert!(local_origin("http://192.0.2.1:8080").is_none());
    assert!(local_origin("http://127.0.0.1:80@example.org").is_none());
}

/// What the view draws. `Loading` is derived from `is_busy`, not stored.
enum Load {
    Idle,
    Ready(Vec<String>),
    Failed(String),
}

/// What the worker returns: the key it was asked for, plus the outcome.
struct Answer {
    url: String,
    result: Result<Vec<String>, String>,
}

struct State {
    url: String,
    load: Load,
    fetch: Latest<Answer>,
}

fn init() -> State {
    let origin = local_origin("http://127.0.0.1:8080").expect("fixed loopback origin");
    State { url: format!("{origin}/items.json"), load: Load::Idle, fetch: Latest::default() }
}

/// Blocking: runs on the worker pool, never on the UI thread.
fn fetch_items(url: String) -> Answer {
    let result = (|| {
        let config = ClientConfig::new().proxy(ProxyConfig::None).timeout(Some(Duration::from_secs(15)));
        let client = Client::with_config(config);
        let response = client.send(&Request::get(url.clone()).header("Accept", "application/json"))
            .map_err(|e| format!("Can't reach the server: {e}"))?;
        if response.status() != 200 {
            return Err(format!("Server answered {}", response.status()));
        }
        let body = response.read_to_end_limited(1 << 20).map_err(|e| format!("Response cut off: {e}"))?;
        let body = String::from_utf8(body).map_err(|_| "Response isn't text".to_owned())?;
        let doc = rune_json::parse(&body).map_err(|e| format!("Bad JSON: {e}"))?;
        let items = doc.root().get("items").and_then(|n| n.iter_array()).ok_or("No \"items\" array")?;
        Ok(items.filter_map(|n| n.get("name")?.as_str().map(str::to_owned)).collect())
    })();
    Answer { url, result }
}

fn refresh(s: &mut State) {
    // `request` always supersedes, even for the same URL: right for a Refresh button.
    s.fetch.request(s.url.clone(), fetch_items);
}

fn setup(s: &mut State, waker: rune::Waker) {
    s.fetch.set_waker(waker);
    refresh(s);
}

fn poll(s: &mut State, _: f64, _: &mut Tx) -> bool {
    let Some(answer) = s.fetch.take() else { return false };
    if answer.url != s.url {
        return false; // asked for a URL the user has since changed
    }
    s.load = match answer.result {
        Ok(items) => Load::Ready(items),
        Err(message) => Load::Failed(message),
    };
    true
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    let body = if s.fetch.is_busy() {
        col().child(text("Loading…").font(type_::BODY).color(t.text_secondary))
    } else {
        match &s.load {
            Load::Idle => col().child(text("Nothing loaded").font(type_::BODY).color(t.text_secondary)),
            Load::Failed(m) => col().child(text(m.clone()).font(type_::BODY).color(t.text)),
            Load::Ready(items) => col().gap(4.0).children(
                items.iter().map(|i| text(i.clone()).font(type_::BODY).color(t.text)),
            ),
        }
    };
    let button = row()
        .px(12.0)
        .py(6.0)
        .radius(6.0)
        .fill(t.card)
        .key("refresh")
        .on_press(refresh)
        .child(text("Refresh").font(type_::BODY).color(t.text));
    col().w_full().h_full().px(16.0).py(16.0).gap(12.0).fill(t.bg).child(button).child(body)
}

fn main() {
    App::new(AppSpec {
        setup: Some(setup),
        poll: Some(poll),
        ..AppSpec::new("Fetch", (420.0, 320.0), init, view)
    })
    // State outlives a closed window: stop asking when it closes.
    .on_close(|s: &mut State, _| s.fetch.cancel())
    .run();
}
