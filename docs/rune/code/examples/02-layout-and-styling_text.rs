//! Text styling: fonts, colours, wrapping, truncation, tabular numbers and mono.

#![forbid(unsafe_code)]

use rune::tok::{self, type_};
use rune::{AppSpec, Cx, El, TextStyle, col, text};

struct State;

fn view(_: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let t = tok::theme(dark);
    let mono = TextStyle::new(12.0, 500.0).mono();

    col()
        .w_full()
        .h_full()
        .padding(20.0)
        .gap(10.0)
        .fill(t.bg)
        .child(
            text("Title stays on one line")
                .font(type_::TITLE)
                .color(t.text)
                .nowrap(),
        )
        .child(
            text(
                "Body copy is single-line by default. Add wrap() to break at the width, and \
                 max_lines(2) to clamp with an ellipsis when the text is longer.",
            )
            .font(type_::BODY)
            .color(t.text_secondary)
            .max_lines(2),
        )
        .child(
            text("/Users/you/Documents/projects/open-review/very/long/path/report.xlsx")
                .font(mono)
                .color(t.text)
                .w(260.0)
                .elide_middle(),
        )
        .child(
            text("1250.00")
                .font(TextStyle::new(13.0, 500.0))
                .color(t.text)
                .font_features([(*b"tnum", 1)]),
        )
        .child(
            text("cargo run --example text")
                .font(type_::BODY.mono().lh(18.0))
                .color(t.text_secondary),
        )
}

fn main() {
    rune::run(AppSpec::new("Text styling", (440.0, 300.0), || State, view));
}
