//! Keymap + actions: bind chords to command ids once, handle them where focus lives.
#![forbid(unsafe_code)]

use rune::tok::{self, radius, type_};
use rune::{App, AppSpec, Cx, El, Keymap, Tx, col, el, text};

#[derive(Default)]
struct State {
    saves: u32,
    palette: bool,
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    col()
        .w_full()
        .h_full()
        .padding(24.0)
        .gap(8.0)
        .fill(t.bg)
        // A context tag: bindings written `Editor && ...` only fire while focus is inside.
        .key_context("Editor")
        .focusable(true)
        .key("editor")
        .role("group")
        .label("Editor")
        .on_action_id("file.save", |s: &mut State, _tx: &mut Tx| {
            s.saves += 1;
            true // consumed; return false to let an ancestor handle it
        })
        .on_action_id("palette.toggle", |s: &mut State, _tx: &mut Tx| {
            s.palette = !s.palette;
            true
        })
        .child(text(format!("saved {} times", s.saves)).font(type_::TITLE).color(t.text))
        .child(
            el()
                .h(28.0)
                .px(10.0)
                .radius(radius::SM)
                .fill(t.card)
                .child(text(if s.palette { "palette open" } else { "palette closed" }).font(type_::LABEL).color(t.text)),
        )
}

fn main() {
    let keymap = Keymap::new()
        .bind("mod+s", "file.save")
        .bind_when("mod+shift+p", "Editor", "palette.toggle");
    let spec = AppSpec::<State>::new("Actions", (420.0, 200.0), State::default, view);
    App::new(spec).keymap(keymap).run();
}
