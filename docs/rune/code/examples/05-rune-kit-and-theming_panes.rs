//! SplitPane, Popover and Table in one window.
//! `cargo run --example 05-rune-kit-and-theming_panes -- --snap out.png --size 760x460`

use std::borrow::Cow;

use rune::{AppSpec, Cx, El, col, row, text};
use rune_kit::{Button, ButtonVariant, Cell, Popover, root, SplitPane, Table, TableColumn, TableState};

struct State {
    ratio: f32,
    menu_open: bool,
    rows: Vec<(String, u32)>,
    table: TableState,
}

fn init() -> State {
    State {
        ratio: 0.35,
        menu_open: false,
        rows: (0..50).map(|i| (format!("file-{i}.rs"), i * 7)).collect(),
        table: TableState::new(),
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = rune_theme_opencode::kit(cx.system_dark()).clone();
    let mut layer = Vec::new();

    let popover = Popover::new("filters")
        .trigger(Button::new("Filters").variant(ButtonVariant::Outline).on_press(|s: &mut State| s.menu_open = !s.menu_open).build(&k))
        .title("Filters")
        .child(text("Only changed files").font(k.ty.ui).color(k.c.text_base))
        .open(s.menu_open)
        .on_close(|s: &mut State| s.menu_open = false)
        .build(&k, &mut layer);

    let table = Table::new(
        |s: &State| &s.table,
        |s: &mut State| &mut s.table,
        |s: &State| s.rows.len(),
        |s: &State, i| Cow::Borrowed(s.rows[i].0.as_str()),
    )
    .name("Files")
    .column(TableColumn::new("name", "File").flex(1.0).min(120.0))
    .column(TableColumn::new("lines", "Lines").width(70.0))
    .cell(|s: &State, i, col| match col {
        "name" => Cell::text(&s.rows[i].0),
        _ => Cell::text(s.rows[i].1.to_string()).mono(),
    })
    .build(s, &k)
    .grow(1.0)
    .min_h(0.0);

    let split = SplitPane::horizontal(
        s.ratio,
        col().w_full().h_full().padding(12.0).child(popover),
        col().w_full().h_full().child(table),
    )
    .key("main-split")
    .min_sizes(180.0, 240.0)
    .label("Resize panes")
    .on_change(|s: &mut State, r| s.ratio = r)
    .on_double_press(|s: &mut State| s.ratio = 0.35)
    .build(&k);

    root(row().w_full().h_full().child(split), layer)
}

fn main() {
    rune::run(AppSpec::new("Panes", (760.0, 460.0), init, view));
}
