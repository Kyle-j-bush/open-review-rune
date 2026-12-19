//! Cx essentials: appearance, safe area, window size, and a retained layout read.
//! `cargo run --example 01-app-structure_cx -- --snap out.png --theme light --size 480x320`

use rune::tok::{self, type_};
use rune::{AppSpec, Cx, El, col, el, row, text};

#[derive(Default)]
struct State {
    compact: bool,
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let t = tok::theme(dark);
    let (w, h) = cx.window_size();
    let [top, right, bottom, left] = cx.safe_area();
    // Last commit's rect for the element keyed "sidebar"; None on the first frame.
    let sidebar_w = cx.layout_size("sidebar").map_or(0.0, |size| size[0]);
    let compact = s.compact || w < 600.0;

    let sidebar = el()
        .key("sidebar")
        .size(if compact { 0.0 } else { 220.0 }, h)
        .fill(t.card);
    let content = col()
        .key("content")
        .grow(1.0)
        .h_full()
        .padding(16.0)
        .gap(8.0)
        .child(
            text(if dark { "Dark" } else { "Light" })
                .font(type_::TITLE)
                .color(t.text),
        )
        .child(text(format!("{w:.0} x {h:.0}")).color(t.text_secondary))
        .child(text(format!("sidebar {sidebar_w:.0}")).color(t.text_secondary));

    row()
        .w_full()
        .h_full()
        .pt(top)
        .pr(right)
        .pb(bottom)
        .pl(left)
        .fill(t.bg)
        .child(sidebar)
        .child(content)
}

fn main() {
    rune::run(AppSpec::<State> {
        scenes: &[("compact", |s| s.compact = true)],
        ..AppSpec::new("Cx", (720.0, 420.0), State::default, view)
    });
}
