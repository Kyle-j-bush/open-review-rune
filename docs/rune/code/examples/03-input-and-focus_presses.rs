//! Presses: handler forms, modifier clicks, double press, background press, hover.
//! `cargo run --example 03-input-and-focus_presses -- --snap presses.png`

#![forbid(unsafe_code)]

use rune::tok::{self, radius, type_};
use rune::{AppSpec, Cx, El, Mods, Tx, col, el, row, text};

#[derive(Default)]
struct State {
    plain: u32,
    shifted: u32,
    cmd: u32,
    opens: u32,
    hovered: bool,
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    let accent = tok::accent(0, true);

    // 1. State-only closure: the simplest form. `on_press` also promotes the
    //    element's role from "group" to "button", so a screen reader says "button".
    let plain = el()
        .key("plain")
        .role("button")
        .label("Plain press")
        .focusable(true)
        .size(140.0, 32.0)
        .center()
        .radius(radius::SM)
        .fill(t.card)
        .hover_fill(t.control_off)
        .on_press(|s: &mut State| s.plain += 1)
        .child(text(format!("plain {}", s.plain)).font(type_::LABEL).color(t.text));

    // 2. State plus transaction: `tx.mods()` says which modifiers were held.
    let modified = el()
        .key("modified")
        .role("button")
        .label("Shift-click me")
        .focusable(true)
        .size(140.0, 32.0)
        .center()
        .radius(radius::SM)
        .fill(t.card)
        .hover_fill(t.control_off)
        .on_press(|s: &mut State, tx: &mut Tx| {
            if tx.mods().shift {
                s.shifted += 1;
            }
        })
        .child(text(format!("shift {}", s.shifted)).font(type_::LABEL).color(t.text));

    // 3. `on_press_with` binds one modifier chord and does not promote the role:
    //    a plain click on it does nothing.
    let cmd_click = el()
        .key("cmd")
        .role("button")
        .label("Command-click me")
        .focusable(true)
        .size(140.0, 32.0)
        .center()
        .radius(radius::SM)
        .fill(t.card)
        .hover_fill(t.control_off)
        .on_press_with(Mods::CMD, |s: &mut State| s.cmd += 1)
        .child(text(format!("cmd {}", s.cmd)).font(type_::LABEL).color(t.text));

    // 4. Double press runs on the second press; `on_press` still runs for each press.
    let opener = row()
        .key("opener")
        .role("button")
        .label("Open (double-click)")
        .focusable(true)
        .h(32.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .radius(radius::SM)
        .fill(t.card)
        .hover_fill(t.control_off)
        .on_press(|_: &mut State| {})
        .on_double_press(|s: &mut State| s.opens += 1)
        .child(text("Double-click").font(type_::LABEL).color(t.text))
        .child(text(format!("{}", s.opens)).font(type_::LABEL).color(accent));

    // 5. Hover: `hover_fill` is the declarative style; `on_hover_change` gives the
    //    boolean when you need state (a delayed reveal, a status line).
    let hover = el()
        .key("hover")
        .size(180.0, 32.0)
        .center()
        .radius(radius::SM)
        .fill(t.card)
        .hover_fill(accent.alpha(0.25))
        .on_hover_change(|s: &mut State, on: bool, _tx: &mut Tx| s.hovered = on)
        .child(
            text(if s.hovered { "hovering" } else { "hover me" })
                .font(type_::LABEL)
                .color(t.text),
        );

    // 6. A press on the pane itself: keeps the pane's role, takes no focus.
    col()
        .key("pane")
        .w_full()
        .h_full()
        .padding(24.0)
        .gap(12.0)
        .fill(t.bg)
        .on_background_press(|s: &mut State| s.hovered = false)
        .child(text("Presses").font(type_::TITLE).color(t.text))
        .child(row().gap(12.0).child(plain).child(modified).child(cmd_click))
        .child(opener)
        .child(hover)
}

fn main() {
    rune::run(AppSpec::<State> {
        ..AppSpec::new("Presses", (520.0, 260.0), State::default, view)
    });
}
