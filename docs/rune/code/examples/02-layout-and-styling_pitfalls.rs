//! Sizing pitfalls: a scroll list under `max_h_frac`, tight-space eliding, help tooltips.

#![forbid(unsafe_code)]

use rune::tok::{self, radius, space, type_};
use rune::{AppSpec, Cx, El, ScrollSpec, col, row, text};

struct State;

fn lines(n: usize, color: rune::Color) -> Vec<El> {
    (0..n)
        .map(|i| text(format!("Line {i}")).key(format!("line-{i}")).font(type_::BODY).color(color))
        .collect()
}

fn view(_: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());

    // WRONG: the column is sized only by `max_h_frac`, so `grow` has no definite height to
    // share and the list collapses to 0.
    let collapsed = col()
        .key("collapsed")
        .max_h_frac(0.4)
        .child(
            col()
                .key("list-a")
                .grow(1.0)
                .scroll(ScrollSpec::default())
                .children(lines(30, t.text)),
        );

    // RIGHT: `shrink` lets the list take its content height, capped by the parent.
    let fixed = col()
        .key("fixed")
        .max_h_frac(0.4)
        .child(
            col()
                .key("list-b")
                .shrink()
                .scroll(ScrollSpec::default())
                .children(lines(30, t.text)),
        );

    // Shrink and elide only where space is tight: here the label is the only flexible child.
    let path_row = row()
        .key("path-row")
        .w_full()
        .gap(space::S2)
        .items_center()
        .child(text("src/").font(type_::LABEL).color(t.text_secondary))
        .child(
            text("crates/very/long/path/to/some/file.rs")
                .font(type_::LABEL)
                .color(t.text)
                .shrink()
                .elide_middle()
                .help("Full path appears here"),
        )
        .child(text("+12 -3").font(type_::LABEL).color(t.text_secondary));

    col()
        .w_full()
        .h_full()
        .padding(space::S3)
        .gap(space::S3)
        .fill(t.bg)
        .radius(radius::MD)
        .child(collapsed)
        .child(fixed)
        .child(path_row)
}

fn main() {
    rune::run(AppSpec::new("Pitfalls", (420.0, 480.0), || State, view));
}

#[allow(dead_code)]
fn tooltip_demo(t: tok::Theme) -> El {
    el_tip(t)
}

fn el_tip(t: tok::Theme) -> El {
    rune::el().size(24.0, 24.0).fill(t.card).help("Toggle review").help_keys(["Ctrl", "Shift", "R"])
}
