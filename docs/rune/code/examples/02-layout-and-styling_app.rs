//! Three-pane app layout: sidebar, virtualized list and detail inspector.

#![forbid(unsafe_code)]

use std::borrow::Cow;

use rune::tok::{self, radius, space, type_};
use rune::{
    AppSpec, Color, Cx, El, GrowthSpec, ScrollSpec, TextStyle, Tx, col, el, hairline, row, text,
};

struct Item {
    id: u32,
    title: String,
    preview: String,
    unread: usize,
}

struct State {
    items: Vec<Item>,
    keys: Vec<String>,
    selected: usize,
}

impl Default for State {
    fn default() -> Self {
        let items: Vec<Item> = (0..200)
            .map(|i| Item {
                id: i as u32,
                title: format!("Conversation {}", i + 1),
                preview: "A short preview of the latest message in this thread.".to_string(),
                unread: if i % 7 == 0 { i % 5 + 1 } else { 0 },
            })
            .collect();
        let keys = items.iter().map(|item| format!("item-{}", item.id)).collect();
        State { items, keys, selected: 0 }
    }
}

fn nav_item(key: &str, label: &str, active: bool, t: tok::Theme, accent: Color) -> El {
    row()
        .key(key)
        .w_full()
        .h(32.0)
        .px(space::S2)
        .radius(radius::SM)
        .items_center()
        .fill(if active { accent.alpha(0.18) } else { Color::TRANSPARENT })
        .hover_fill(t.hover)
        .child(
            text(label)
                .font(type_::LABEL)
                .color(if active { accent } else { t.text_secondary }),
        )
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let t = tok::theme(dark);
    let accent = tok::accent(0, dark);
    let selected = &s.items[s.selected];

    let sidebar = col()
        .key("sidebar")
        .w(200.0)
        .h_full()
        .px(space::S3)
        .py(space::S3)
        .gap(space::S2)
        .fill(t.card)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.separator)
        .border_layout()
        .child(text("Workspace").font(type_::SECTION).color(t.text_secondary))
        .child(nav_item("nav-inbox", "Inbox", true, t, accent))
        .child(nav_item("nav-sent", "Sent", false, t, accent))
        .child(nav_item("nav-archive", "Archive", false, t, accent))
        .child(el().grow(1.0))
        .child(
            row()
                .key("account")
                .w_full()
                .gap(space::S2)
                .items_center()
                .child(el().size(24.0, 24.0).radius(12.0).fill(accent))
                .child(text("Local user").font(type_::LABEL).color(t.text).truncate()),
        );

    let rows = col()
        .key("item-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            s.items.len(),
            44.0,
            |s: &State, i| Cow::Borrowed(s.keys[i].as_str()),
            move |s: &State, i| {
                let item = &s.items[i];
                let id = item.id;
                let is_selected = s.selected == i;
                row()
                    .key(format!("row-{id}"))
                    .w_full()
                    .h(44.0)
                    .px(space::S3)
                    .gap(space::S2)
                    .items_center()
                    .fill(if is_selected { t.control_off } else { Color::TRANSPARENT })
                    .hover_fill(t.hover)
                    .on_press(move |s: &mut State, _tx: &mut Tx| s.selected = id as usize)
                    .child(
                        el()
                            .size(6.0, 6.0)
                            .radius(3.0)
                            .fill(if item.unread > 0 { accent } else { Color::TRANSPARENT }),
                    )
                    .child(
                        text(item.title.clone())
                            .font(type_::BODY)
                            .color(t.text)
                            .grow(1.0)
                            .truncate(),
                    )
                    .child(
                        text(format!("{}", item.id + 1))
                            .font(TextStyle::new(11.5, 500.0).mono())
                            .color(t.text_secondary)
                            .font_features([(*b"tnum", 1)]),
                    )
            },
        );

    let list_pane = col()
        .key("list-pane")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(t.bg)
        .child(
            row()
                .key("list-header")
                .w_full()
                .h(44.0)
                .px(space::S3)
                .items_center()
                .justify_between()
                .child(text("Inbox").font(type_::TITLE).color(t.text))
                .child(
                    text(format!("{} items", s.items.len()))
                        .font(type_::LABEL)
                        .color(t.text_secondary),
                ),
        )
        .child(hairline(t.separator).w_full())
        .child(
            col()
                .key("list-viewport")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .padding(space::S2)
                .child(rows),
        );

    let avatar = el()
        .key("avatar")
        .size(40.0, 40.0)
        .radius(20.0)
        .fill(accent)
        .child(
            el()
                .key("online-dot")
                .absolute(28.0, 28.0)
                .size(10.0, 10.0)
                .radius(5.0)
                .fill(t.knob)
                .border(2.0, t.card)
                .paint_order(1),
        );

    let detail = col()
        .key("detail")
        .w(280.0)
        .h_full()
        .px(space::S3)
        .py(space::S3)
        .gap(space::S3)
        .fill(t.card)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.separator)
        .border_layout()
        .child(
            row()
                .key("detail-header")
                .w_full()
                .gap(space::S2)
                .items_center()
                .child(avatar)
                .child(
                    col()
                        .gap(2.0)
                        .shrink()
                        .child(
                            text(selected.title.clone())
                                .font(type_::TITLE)
                                .color(t.text)
                                .truncate(),
                        )
                        .child(
                            text(format!("#{}", selected.id + 1))
                                .font(TextStyle::new(11.5, 500.0).mono())
                                .color(t.text_secondary),
                        ),
                ),
        )
        .child(hairline(t.separator).w_full())
        .child(
            col()
                .key("detail-body")
                .gap(space::S2)
                .grow(1.0)
                .min_h(0.0)
                .child(
                    text(selected.preview.clone())
                        .font(type_::BODY)
                        .color(t.text)
                        .wrap(),
                )
                .child(
                    text(
                        "Flex panes stretch on the cross axis; the middle pane grows, and the \
                         list scrolls inside a bounded height.",
                    )
                    .font(type_::BODY)
                    .color(t.text_secondary)
                    .wrap(),
                ),
        );

    let panes = row()
        .key("panes")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(sidebar)
        .child(list_pane)
        .child(detail);

    let status = row()
        .key("status")
        .w_full()
        .h(24.0)
        .px(space::S3)
        .items_center()
        .justify_between()
        .fill(t.card)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.separator)
        .border_layout()
        .child(text("Ready").font(type_::LABEL).color(t.text_secondary))
        .child(
            text(format!("{} / {}", s.selected + 1, s.items.len()))
                .font(type_::LABEL)
                .color(t.text_secondary)
                .font_features([(*b"tnum", 1)]),
        );

    col()
        .key("window")
        .w_full()
        .h_full()
        .fill(t.bg)
        .child(panes)
        .child(status)
        // Pinned floating action: out of flow, takes no layout room; `raise()` paints it
        // above everything else.
        .child(
            row()
                .key("new-message")
                .pin(None, None, Some(16.0), Some(16.0))
                .h(36.0)
                .px(space::S3)
                .radius(radius::LG)
                .items_center()
                .fill(accent)
                .hover_fill(accent.brightness(0.92))
                .role("button")
                .label("New message")
                .focusable(true)
                .on_press(|s: &mut State, _tx: &mut Tx| s.selected = (s.selected + 1) % s.items.len())
                .raise()
                .child(text("New message").font(type_::LABEL).color(Color::WHITE)),
        )
}

fn main() {
    rune::run(AppSpec::new("Three-pane layout", (900.0, 560.0), State::default, view));
}
