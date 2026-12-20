//! Key event shapes: Key::Text vs Key::Command, is_command, modifier-only keys,
//! on_key vs on_key_preview vs on_input_key on a text field.
#![forbid(unsafe_code)]

use rune::tok::{self, type_};
use rune::{App, AppSpec, Cx, El, Key, KeyEvent, TextEdit, Tx, col, text, text_input};

#[derive(Default)]
struct State {
    log: String,
    field: TextEdit,
    fn_down: bool,
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.is_command('k') {
        s.log = "Cmd+K (Ctrl+K off macOS)".into();
        return true;
    }
    match &ev.key {
        // Hold-to-talk style: only delivered after App::modifier_keys().
        Key::Modifier { .. } => {
            s.fn_down = ev.mods.shift;
            true
        }
        Key::Text(t) if !tx.text_focused() => {
            s.log = format!("text {t:?} shift={}", ev.mods.shift);
            true
        }
        _ => false,
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    col()
        .w_full()
        .h_full()
        .padding(24.0)
        .gap(8.0)
        .fill(t.bg)
        // Preview: sees keys first, even while the field below is focused.
        .on_key_preview(|s: &mut State, ev: &KeyEvent, _tx: &mut Tx| {
            if ev.key == Key::Escape {
                s.log = "preview saw Escape".into();
            }
            false // do not consume
        })
        .child(text(s.log.clone()).font(type_::LABEL).color(t.text))
        .child(
            text_input(&s.field, type_::BODY)
                .key("field")
                .label("Scratch field")
                .single_line()
                // Runs on the focused field before the editor; true consumes the key.
                .on_input_key(|s: &mut State, ev: &KeyEvent, _tx: &mut Tx| {
                    if ev.key == Key::Down {
                        s.log = "field: Down intercepted".into();
                        return true;
                    }
                    false
                })
                .on_submit(|s: &mut State, _tx: &mut Tx| s.log = "submitted".into())
                .on_edit(|s: &mut State| &mut s.field),
        )
}

fn main() {
    let spec = AppSpec::<State> {
        on_key: Some(on_key),
        ..AppSpec::new("Keys", (420.0, 200.0), State::default, view)
    };
    App::new(spec).modifier_keys().run();
}
