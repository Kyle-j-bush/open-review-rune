//! Scroll viewports, virtual rows, virtualize and stable keys.

#![forbid(unsafe_code)]

use std::borrow::Cow;

use rune::tok::{self, radius, space, type_};
use rune::{AppSpec, Cx, El, GrowthSpec, ScrollSpec, col, row, text};

struct Item {
    id: u32,
    title: String,
}

struct State {
    items: Vec<Item>,
    keys: Vec<String>,
    selected: usize,
}

impl Default for State {
    fn default() -> Self {
        let items: Vec<Item> = (0..5_000)
            .map(|i| Item { id: i as u32, title: format!("Message {}", i + 1) })
            .collect();
        let keys = items.iter().map(|item| format!("row-{}", item.id)).collect();
        State { items, keys, selected: 0 }
    }
}

fn row_view(s: &State, i: usize) -> El {
    let t = tok::theme(true);
    let item = &s.items[i];
    let id = item.id;
    let selected = s.selected == i;
    row()
        .w_full()
        .h(36.0)
        .px(space::S3)
        .gap(space::S2)
        .items_center()
        .radius(radius::SM)
        .fill(if selected { t.control_off } else { t.card })
        .hover_fill(t.hover)
        .on_press(move |s: &mut State| s.selected = id as usize)
        .child(
            text(format!("{}", id + 1))
                .font(type_::LABEL.mono())
                .color(t.text_secondary),
        )
        .child(
            text(item.title.clone())
                .font(type_::BODY)
                .color(t.text)
                .grow(1.0)
                .truncate(),
        )
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    let rows = col()
        .key("rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            s.items.len(),
            36.0,
            |s: &State, i| Cow::Borrowed(s.keys[i].as_str()),
            |s: &State, i| row_view(s, i),
        );

    col()
        .w_full()
        .h_full()
        .fill(t.bg)
        .child(
            row()
                .key("header")
                .w_full()
                .h(44.0)
                .px(space::S3)
                .items_center()
                .child(text("Inbox").font(type_::TITLE).color(t.text)),
        )
        .child(
            col()
                .key("viewport")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .padding(space::S2)
                .child(rows),
        )
}

// For short lists whose row views are cheap to build: hand `virtualize` the prebuilt rows
// inside a growth stack and a scroll viewport.
#[allow(dead_code)]
fn virtualize_demo(s: &State, t: tok::Theme) -> El {
    let rows: Vec<El> = s
        .items
        .iter()
        .take(40)
        .map(|item| {
            text(item.title.clone())
                .key(format!("item-{}", item.id))
                .font(type_::BODY)
                .color(t.text)
        })
        .collect();
    col()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .key("short-rows")
                .growth(GrowthSpec::default())
                .virtualize(32.0)
                .children(rows),
        )
}

fn main() {
    rune::run(AppSpec::new("Lists", (420.0, 360.0), State::default, view));
}
