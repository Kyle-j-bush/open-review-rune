//! Layout basics: builders, sizing, alignment, spacing, paint and tokens.

#![forbid(unsafe_code)]

use rune::tok::{self, radius, space, type_};
use rune::{AppSpec, Cx, El, TextStyle, col, el, hairline, row, text};

#[derive(Default)]
struct State {
    active: usize,
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let t = tok::theme(dark);
    let accent = tok::accent(0, dark);

    let badge = el()
        .key("badge")
        .absolute(8.0, 8.0)
        .size(10.0, 10.0)
        .radius(5.0)
        .fill(accent)
        .paint_order(1);

    let preview = el()
        .key("preview")
        .w(160.0)
        .h(96.0)
        .radius(radius::MD)
        .fill(t.card)
        .border(1.0, t.card_border)
        .child(badge)
        .child(
            col()
                .padding(space::S3)
                .gap(space::S1)
                .child(text("Preview").font(type_::SECTION).color(t.text_secondary))
                .child(
                    text("160 × 96")
                        .font(TextStyle::new(11.5, 500.0).mono())
                        .color(t.text),
                ),
        );

    let meter = el().w_frac(0.6).h(4.0).radius(2.0).fill(accent);

    let sidebar = col()
        .key("sidebar")
        .w(180.0)
        .shrink()
        .gap(space::S2)
        .child(preview)
        .child(
            row()
                .w_full()
                .gap(space::S2)
                .items_center()
                .child(meter)
                .child(text("60%").font(type_::LABEL).color(t.text_secondary)),
        );

    let item = |i: usize, label: &str| {
        let selected = s.active == i;
        row()
            .key(format!("item-{i}"))
            .w_full()
            .h(32.0)
            .px(space::S2)
            .gap(space::S2)
            .items_center()
            .radius(radius::SM)
            .fill(if selected { accent.alpha(0.18) } else { t.card })
            .hover_fill(t.hover)
            .on_press(move |s: &mut State| s.active = i)
            .child(
                text(label)
                    .font(type_::BODY)
                    .color(if selected { accent } else { t.text })
                    .truncate(),
            )
    };

    let list = col()
        .key("list")
        .grow(1.0)
        .min_w(0.0)
        .flex_basis(120.0)
        .max_w(360.0)
        .gap(space::S1)
        .children([item(0, "Overview"), item(1, "Layout"), item(2, "Styling")]);

    col()
        .key("panel")
        .w_full()
        .h_full()
        .padding(space::S3)
        .gap(space::S3)
        .fill(t.bg)
        .child(
            row()
                .key("toolbar")
                .w_full()
                .h(44.0)
                .items_center()
                .justify_between()
                .child(text("Layout basics").font(type_::TITLE).color(t.text))
                .child(text("⌘K").font(type_::LABEL).color(t.text_secondary)),
        )
        .child(hairline(t.separator).w_full())
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .gap(space::S3)
                .child(sidebar)
                .child(list),
        )
}

fn main() {
    rune::run(AppSpec::new("Layout basics", (640.0, 320.0), State::default, view));
}
