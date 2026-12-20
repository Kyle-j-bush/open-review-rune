//! Keyboard list: click, Shift-click, Cmd-click, Up/Down, Shift+Up/Down range extend,
//! and j/k global shortcuts that never fire while the search field has focus.

#![forbid(unsafe_code)]

use rune::tok::{self, radius, type_};
use rune::{AppSpec, Cx, El, Key, KeyEvent, Mods, TextEdit, Tx, col, el, row, text, text_input};

struct State {
    items: Vec<String>,
    /// Range is `anchor..=cursor` (either order). `anchor` stays put when extending.
    anchor: usize,
    cursor: usize,
    search: TextEdit,
}

impl State {
    fn new() -> Self {
        Self {
            items: (1..=12).map(|i| format!("Item {i}")).collect(),
            anchor: 0,
            cursor: 0,
            search: TextEdit::new(""),
        }
    }

    fn range(&self) -> std::ops::RangeInclusive<usize> {
        self.anchor.min(self.cursor)..=self.anchor.max(self.cursor)
    }

    /// Move the cursor. `extend` keeps the anchor (Shift), otherwise collapses the range.
    fn move_by(&mut self, delta: isize, extend: bool, tx: &mut Tx) {
        let last = self.items.len().saturating_sub(1);
        self.cursor = self.cursor.saturating_add_signed(delta).min(last);
        if !extend {
            self.anchor = self.cursor;
        }
        tx.scroll_into_view(format!("item-{}", self.cursor));
    }

    fn click(&mut self, i: usize, mods: Mods) {
        self.cursor = i;
        if !mods.shift {
            self.anchor = i;
        }
    }

    fn on_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        // Leave chords (Cmd+C ...) to the platform and to menus.
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
            return false;
        }
        // Belt and braces: never act on a plain letter while a field takes typing.
        if tx.text_focused() {
            return false;
        }
        let extend = ev.mods.shift;
        match &ev.key {
            Key::Up => self.move_by(-1, extend, tx),
            Key::Down => self.move_by(1, extend, tx),
            Key::Text(t) => match t.as_str() {
                "j" => self.move_by(1, false, tx),
                "k" => self.move_by(-1, false, tx),
                "/" => tx.focus("search", true),
                _ => return false,
            },
            _ => return false,
        }
        true
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    let accent = tok::accent(0, true);
    let range = s.range();

    let search = text_input(&s.search, type_::BODY)
        .key("search")
        .label("Search items") // fixes the "focusable text field has no name" warning
        .single_line()
        .placeholder("Press / to search", t.text_secondary)
        .h(32.0)
        .px(8.0)
        .fill(t.card)
        .radius(radius::SM)
        .on_edit(|s: &mut State| &mut s.search);

    let query = s.search.text.to_lowercase();
    let rows = s.items.iter().enumerate().filter(|(_, n)| n.to_lowercase().contains(&query));
    let list = rows.fold(col().gap(2.0), |list, (i, name)| {
        let selected = range.contains(&i);
        list.child(
            row()
                .key(format!("item-{i}"))
                .role("option")
                .label(name.clone())
                .checked(selected)
                .focusable(true)
                .h(28.0)
                .px(10.0)
                .center_y()
                .radius(radius::SM)
                .fill(if selected { accent.alpha(0.25) } else { t.bg })
                .hover_fill(t.control_off)
                .on_press(move |s: &mut State, tx: &mut Tx| s.click(i, tx.mods()))
                .child(text(name.clone()).font(type_::LABEL).color(t.text)),
        )
    });

    col()
        .w_full()
        .h_full()
        .padding(16.0)
        .gap(8.0)
        .fill(t.bg)
        .child(search)
        .child(el().role("listbox").label("Items").child(list))
        .child(
            text(format!("selected {}..={}", range.start() + 1, range.end() + 1))
                .font(type_::LABEL)
                .color(t.text_secondary),
        )
}

fn main() {
    rune::run(AppSpec::<State> {
        on_key: Some(State::on_key),
        ..AppSpec::new("Keyboard list", (360.0, 520.0), State::new, view)
    });
}
