//! Minimal Rune app: one state struct, one pure view, one scene.
//! `cargo run --example 01-app-structure_minimal -- --snap out.png --scene counted`

use rune::tok::{self, type_};
use rune::{AppSpec, Cx, El, col, el, text};

#[derive(Default)]
struct State {
    count: u32,
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let t = tok::theme(dark);
    let title = text(format!("{} taps", s.count))
        .font(type_::TITLE)
        .color(t.text);
    let button = el()
        .key("tap")
        .role("button")
        .label("Tap")
        .focusable(true)
        .size(120.0, 36.0)
        .radius(10.0)
        .fill(tok::accent(0, dark))
        .on_press(|s: &mut State| s.count += 1)
        .child(text("Tap").font(type_::LABEL).color(t.bg));
    col()
        .w_full()
        .h_full()
        .center()
        .gap(16.0)
        .fill(t.bg)
        .child(title)
        .child(button)
}

fn main() {
    rune::run(AppSpec::<State> {
        scenes: &[("counted", |s| s.count = 3)],
        ..AppSpec::new("Minimal", (320.0, 200.0), State::default, view)
    });
}
