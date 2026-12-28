# Input, keyboard, focus and accessibility

Purpose: wire presses, keys, focus, text fields and screen-reader names in a Rune app without stealing keys from text fields.

Source: pinned Rune rev `0762f07`. `crates/rune/README.md:298` ("Key routing"), `docs/api-index.md`, `crates/rune-core/src/keys.rs`, `crates/rune-el/src/el/{focus.rs,input.rs,handlers/press_drag.rs,handlers/keymap.rs,a11y/properties.rs}`, `crates/rune-host/src/app/{spec.rs,options.rs,keymap.rs}`, and the real app `app/src/state.rs` (`on_key`), `app/src/ui.rs` (presses).

Excerpts from `code/examples/03-input-and-focus_*.rs`:

| Example | Shows |
|---|---|
| `_presses` | press forms, Shift/Cmd-click, double press, hover, background press |
| `_list` | Up/Down + Shift range list, `j`/`k`/`/` shortcuts, labelled search field |
| `_keys` | `Key` shapes, `is_command`, preview vs on_key vs `on_input_key`, `modifier_keys` |
| `_actions` | `Keymap`, `on_action_id`, `key_context` |

## 1. Presses

Rule: `on_press` takes a closure over state, optionally with `&mut Tx`; ask `tx.mods()` which modifiers were held.

```rust
.on_press(|s: &mut State, tx: &mut Tx| {
    if tx.mods().shift {
        s.shifted += 1;
    }
})
```

| API | Notes | Source |
|---|---|---|
| `El::on_press(impl IntoPressHandler)` | Accepts `Fn(&mut S)`, `Fn(&mut S, &mut Tx)` or a pre-erased `TxHandler`. Replaces any earlier handler. Promotes role `"group"` to `"button"`. | `press_drag.rs:35`, `into_press.rs:75` |
| `El::chain_on_press` | Keeps the previous handler and adds yours. | `press_drag.rs:65` |
| `El::on_press_with(Mods::CMD, f)` | Pointer-only. Distinct chords stack; plain clicks keep their normal handlers. | `press_drag.rs:141-159` |
| `El::on_double_press` | Runs on the second press (within the system interval and 4 pt). `on_press` still runs on both presses. | `press_drag.rs:109` |
| `El::on_middle_press` | Middle click. | `press_drag.rs:125` |
| `El::on_secondary_press` | Right-click / Ctrl-click, gives the window point (context-menu anchor). | `press_drag.rs:181` |
| `El::on_background_press` | Press on the pane itself, no focus taken. | `press_drag.rs:78` |
| `Tx::mods() -> Mods` | Modifiers held while the handler runs. | `tx/keys.rs:148` |

`Mods` has `shift`, `cmd`, `alt`, `ctrl`, `logo` and consts `Mods::NONE/SHIFT/CMD/ALT/CTRL/LOGO` (`crates/rune-core/src/keys.rs:103`). `cmd` is the platform primary modifier: Command on macOS, Ctrl elsewhere (and then `ctrl` is also set).

### Hover

```rust
.hover_fill(accent.alpha(0.25))
.on_hover_change(|s: &mut State, on: bool, _tx: &mut Tx| s.hovered = on)
```

`on_hover_change` fires on enter/leave of the element including descendants (`layout/pointer.rs:252`). `on_hover` fires once on enter (`:239`). Prefer `hover_fill` for looks; use the callback only when state must change.

### Pitfalls

- A closure that names no state type fails with "expected `Fn(&mut S)`...": annotate `|s: &mut State|`.
- Give clickable controls keyboard focus and an accessible name (sections 6 and 8).
- Shift/Cmd must be read inside the press handler. State captured earlier is stale.

## 2. Keyboard: who sees a key first

Rule: pick the narrowest hook. Text typed into a focused field is the field's; it never reaches your app-level handler.

Order (abridged from `crates/rune/README.md:298`):

1. `App::on_key_capture` (window-wide; skipped during IME composition)
2. `El::on_key_preview` (outermost to focused element, also sees keys going to a text field)
3. `El::on_key` (innermost first, skipped while a text field is focused)
4. default button (`Return`)
5. `El::on_input_key` on the focused field, then `El::on_escape` surfaces
6. `AppSpec.on_key` when **nothing** is focused
7. built-in focus navigation (Tab, group arrows, Space)
8. the text editor itself
9. `AppSpec.on_key` again, for keys the focused control passed up (check `tx.focused()`)

| Hook | Use for | Source |
|---|---|---|
| `AppSpec.on_key: Option<fn(&mut S, &KeyEvent, &mut Tx) -> bool>` | App-wide shortcuts. Keys the focused control did not handle, or every key if nothing is focused. `fn` pointer, not a closure. | `rune-host/src/app/spec.rs:50` |
| `El::on_key` | Keys while this element or a child has focus (a list that owns Up/Down). With `focusable(true)` a click inside focuses it. | `focus.rs:245` |
| `El::on_key_preview` | Intercept before inner handlers, even over text fields (an Escape closer). Does not make the element focusable. | `focus.rs:293` |
| `El::on_input_key` | A text field's key before the editor. | `input.rs:375` |
| `App::on_key_capture` | Capture before focused routing. Use sparingly. | `rune-host/src/app/options.rs:174` |
| `El::on_key_any` | Same as `on_key`, no state type (reusable components). | `focus.rs:267` |
| `El::on_key_up` | Releases. | `canvas_input.rs:785` |

All handlers return `bool`: `true` consumes the key, `false` lets it continue.

### KeyEvent and Key

`KeyEvent` has public fields `key: Key` and `mods: Mods` (`keys.rs:468`).

| `Key` variant | Meaning |
|---|---|
| `Key::Text(String)` | Layout-produced text. Shift+J can yield `"J"`; inspect `mods.shift` separately (`rune-host/src/window/keys.rs:188-200`). |
| `Key::Command(char)` | Character typed with Cmd (Ctrl off macOS), lowercased. |
| `Key::Up/Down/Left/Right/Home/End/PageUp/PageDown` | Navigation. |
| `Key::Enter/Escape/Tab/Backspace/Delete` | Editing keys. |
| `Key::Function(u8)` | F1 to F24. |
| `Key::Modifier { modifier, pressed }` | A bare modifier press/release. Only sent after `App::modifier_keys()`. |

`Key` is `#[non_exhaustive]`: always end a `match` with `_`. `KeyEvent::is_command('k')` matches Cmd/Ctrl+K whatever else is held (`keys.rs:477`); check `mods.shift` yourself for Shift chords.

```rust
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
```

`Tx` helpers inside key handlers: `text_focused()`, `focused() -> Option<&str>`, `key_repeat()`, `key_base()` (`tx/keys.rs`). `Tx::text_focused` is true only for a field that takes typing.

### Pitfalls

- `on_key` on `AppSpec` is a plain `fn`. It cannot capture; put logic on `State` and call `State::on_key` (as `on_key` in [`app/src/main.rs`](../../app/src/main.rs) does).
- Return `false` for keys you do not use, or Tab, Space and Return stop working.
- Space presses any focused control; Return presses only list and link rows. Add `.press_on_return()` to a focusable `role("button")` row that should act on Return (`El::press_on_return`, `rune-el/src/el/focus.rs`; checked in `rune-runtime/src/runtime/input/focus/query.rs` `takes_return`).
- Bail out on `mods.cmd || mods.ctrl || mods.alt` for plain-letter shortcuts, so Cmd+C is never swallowed.
- `Key::Text` with Cmd held is mostly `Key::Command`; match with `is_command`, not by comparing text.

## 3. Keyboard-driven list with Shift range

Rule: keep `anchor` and `cursor` in state. Plain move collapses the range, Shift keeps the anchor. Clicks use the same code path via `tx.mods()`.

```rust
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
```

Up/Down live in the `AppSpec.on_key` handler: `Key::Up => self.move_by(-1, ev.mods.shift, tx)`. Full program: `_list`. In the app, `State::on_key` in [`app/src/state.rs`](../../app/src/state.rs) passes `ev.mods.shift` to `step_turn`, and `turn_list` in [`app/src/ui.rs`](../../app/src/ui.rs) passes `tx.mods().shift` to `click_turn`.

Alternative for a list that should own its keys: put `.focusable(true).on_key(...)` on the list container (handler runs only while focus is inside, a click inside focuses it).

Alternative for roving focus: `El::focus_group()` makes arrows move among focusable children and Tab visit one stop; add `focus_follows()` so focus also presses the item (`focus.rs:388`, `:464`). That gives you focus movement, not range selection: you still need the Shift logic above.

## 4. Global shortcuts (j/k) that leave text fields alone

Rule: guard typing and modifier chords before matching letters. `_list` matches lowercase `j` and `k` only.

```rust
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
```

Why it is safe: while a field is focused its editor consumes printable keys before step 9, and `text_focused()` guards the rest. `Tx::focus(key, ring)` is in `tx/focus.rs:51`; `Tx::blur()` (`:42`) hands focus back.

Pitfalls: a field that is `read_only` or disabled makes `text_focused()` false, so shortcuts work there (usually what you want). Do not use `App::on_key_capture` for letter shortcuts: it runs before fields and will eat typing.

## 5. Actions and keymaps (for configurable shortcuts)

Rule: bind chords to string command ids once; handle ids where focus lives.

```rust
fn main() {
    let keymap = Keymap::new()
        .bind("mod+s", "file.save")
        .bind_when("mod+shift+p", "Editor", "palette.toggle");
    let spec = AppSpec::<State>::new("Actions", (420.0, 200.0), State::default, view);
    App::new(spec).keymap(keymap).run();
}
```

| API | Notes | Source |
|---|---|---|
| `Keymap::new/bind/bind_when/bind_alternatives/bind_action::<A>` | `bind` panics on a bad chord string; `try_bind` returns a `Result`. | `rune-el/src/input/keymap.rs:188` |
| `El::on_action_id(id, f)` | Focus-scoped; bubbles from the focused element up; `true` consumes, `false` bubbles on. | `handlers/keymap.rs:208` |
| `El::on_action::<S, A: Action>` | Typed id via `trait Action { const ID: &'static str }`. | `handlers/keymap.rs:196` |
| `El::key_context(tag)` / `key_context_kv` | Context tags used in `bind_when` predicates. | `handlers/keymap.rs:144`, `:155` |
| `Tx::set_keymap(Keymap)` / `clear_keymap()` | Replace or remove bindings; cancel pending prefixes. | `rune-el/src/el/tx/keymap.rs:63,69` |

Keymaps run after preview and before `on_key`, `on_input_key` and text editing (`rune-host/src/app/keymap.rs:8-15`).

Pitfall: handlers only run if the focus path reaches the element that registers them. A handler on an element nothing inside has focus in never fires (the `_actions` example makes the container focusable).

## 6. Focus

Rule: opt in with `focusable(true)`; Tab visits focusables in order; focus ring shows for keyboard focus only.

| API | What it does | Source |
|---|---|---|
| `El::focusable(bool)` | Keyboard + pointer focus. Text fields are focusable by default. | `focus.rs:753` |
| `El::keyboard_focus_only()` | Tab-reachable, but clicks run `on_press` without taking focus (AppKit button feel). | `focus.rs:313` |
| `El::tab_index(i32)` | Positive jumps ahead; negative skips Tab only. | `focus.rs:319` |
| `El::focus_ring(width, offset, color)` | Keyboard-only ring. | `focus/ring.rs:13` |
| `El::focus_within_ring(...)` | Ring while focus is on or inside (field boxes). | `focus/ring.rs:52` |
| `El::focus_fill`, `focus_border`, `focus_highlight` | Focus styling alternatives for rows. | `focus.rs:498`, `:517`, `:493` |
| `El::focus_group()` | Arrows rove, Tab enters once. `focus_group_axis`, `focus_group_wrap`, `focus_group_memory`. | `focus.rs:388` |
| `El::autofocus()` | Which control a `modal` focuses when it opens. Takes effect when a modal (or focus-taking popover) opens. | `focus.rs:669` |
| `El::focus_return(trigger_key)` | Return focus to the trigger when this is removed. | `focus.rs:647` |
| `El::default_button()` | Return presses it unless the focused control claims Return. | `focus.rs:590` |
| `El::on_focus_change(f)` | `(&mut S, bool, &mut Tx)` on gain/loss. | `focus.rs:541` |
| `Tx::focus(key, ring)`, `focus_when_shown`, `blur`, `focused()`, `focus_within(key)` | Programmatic focus. `focus_when_shown` is for elements not built yet. | `tx/focus.rs`, `tx/keys.rs:236` |

`Tx::focus` takes the element's `.key(..)`, so give anything you focus by code a stable key.

Use `Tx::focus_when_shown` for a panel still loading. An `on_key` handler that consumes arrows prevents group navigation.

## 7. Text input

Rule: own a `TextEdit` in state, render it with `text_input`, route edits back with `on_edit`.

```rust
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
```

| API | Notes | Source |
|---|---|---|
| `text_input(&TextEdit, TextStyle) -> El` | Multi-line by default. `type_::BODY` etc. are `TextStyle`s. | `el/input.rs:94` |
| `TextEdit::new(text)`, `.text`, `.focused` | `text` is a public `String`; `focused` follows real focus through `on_edit`. | `rune-edit/src/lib.rs:97` |
| `El::on_edit(\|s\| &mut s.field)` | Binds the field. Without it the field shows text but typing does nothing durable. | `field.rs:162` |
| `El::on_edit_opt` | For a field that may vanish (dialog, removed row). | `field.rs:174` |
| `El::on_submit` | Return submitted. | `field.rs:188` |
| `El::return_inserts_newline(true)` | Editors: Return inserts a newline, Cmd/Ctrl+Return submits. | `el/input.rs:228` |
| `El::single_line`, `placeholder(text, color)` | One line, hint text. | `text/wrap.rs:467`, `field.rs:74` |
| `El::on_input_key` | Intercept a key before the editor (arrows for a result list). | `input.rs:375` |

Pitfall: in a multi-line field plain Return submits by default (Shift+Return inserts `\n`). Chat boxes want that; document editors want `return_inserts_newline(true)`.

## 8. Accessibility

Rule: every focusable control needs a name. Set `role` and `label`; add `checked`, `description`, `help` as needed.

| API | Use | Source |
|---|---|---|
| `El::role(&'static str)` | `"button"`, `"option"`, `"listbox"`, `"textbox"`, `"tab"`... `on_press` already sets `"button"`. | `a11y/properties.rs:16` |
| `El::label(impl Into<String>)` | Accessible name (`label_static` for literals, no copy). | `:24`, `:256` |
| `El::labelled_by(key)` | Name comes from another element's text. | `:50` |
| `El::description(text)` | Longer text read after the label (what a setting does, its shortcut). | `:40` |
| `El::checked(bool)` / `checked_mixed()` | Toggle/selection state. Use it for selected list rows. | `:77`, `:79` |
| `El::disabled(bool)` | Announced dimmed. | `:443` |
| `El::expanded(bool)` | Disclosure state. | `:263` |
| `El::a11y_hidden()` | Leave decoration out of the tree. | `:211` |
| `El::help(text)` | Hover tooltip; also usable as a name fallback. Add `help_keys(["Cmd","K"])` for keycaps. | `help.rs:289`, `:384` |
| `El::shortcut_hint("Cmd+S")` | Tells assistive tech the shortcut. | `a11y/actions.rs:10` |
| `El::a11y_action(id, label, f)` | Extra VoiceOver/AT-SPI action. | `a11y/actions.rs:78` |

### The warning "a focusable text field has no name"

Debug builds warn once per normalized path (`crates/rune-runtime-a11y/src/a11y/node/relations.rs:148-171`). Field values and placeholders do **not** supply a name. Use `label` or `labelled_by` (section 7). Buttons can use child text; non-truncation `help` is a fallback.

## Common mistakes

| Mistake | Symptom | Fix |
|---|---|---|
| Letter shortcuts in `AppSpec.on_key` without a guard | Cmd+C or typing eats keys | Return `false` for `cmd/ctrl/alt`; check `tx.text_focused()` |
| Handler returns `true` for everything | Tab, Space, Return stop working | Return `false` for unhandled keys |
| `on_key` closure captured into `AppSpec.on_key` | Compile error (it is a `fn`) | Use a free fn calling `State::on_key` |
| Text field without `on_edit` | Typing does not stick | `.on_edit(\|s: &mut State\| &mut s.field)` |
| Text field without `label` | stderr warning "focusable text field has no name" | `.label("...")` |
| Clickable row without `focusable(true)` | Cannot Tab to it, no ring, no keyboard press | Add `.focusable(true)` and a label |
| Reading modifiers outside the handler | Shift-click acts as a plain click | `tx.mods()` inside `on_press` |
| `match ev.key` without `_` arm | Compile error (`Key` is non_exhaustive) | Add `_ => false` |
| Matching `Key::Text("k")` for Cmd+K | Shortcut never fires | `ev.is_command('k')` |
| `on_press_with` for a plain click | Nothing happens | Use `on_press`; `on_press_with` needs a non-empty chord |
| Expecting `modifier_keys` events by default | `Key::Modifier` never arrives | `App::new(spec).modifier_keys()` |
| `autofocus` on a non-modal control | Likely nothing is focused | `tx.focus_when_shown(key, true)` |
| Action registered on an element never in the focus path | `on_action_id` never runs | Make it focusable or register on an ancestor of the focused control |
| Selected list state only in colour | Screen reader cannot tell the selection | `.checked(selected)` |
| Shortcut via `on_key_capture` | Fields lose typed letters | Use `AppSpec.on_key` with a `text_focused()` guard |

## Checklist

- [ ] Every focusable control has a label, visible text or `help`; no a11y warning in a debug run.
- [ ] Clickable elements: `focusable(true)`, role, `on_press` (state-only or with `Tx`).
- [ ] Modifier-aware clicks read `tx.mods()` and share code with the keyboard path.
- [ ] `AppSpec.on_key` guards `cmd/ctrl/alt` and `tx.text_focused()`, and returns `false` by default.
- [ ] `match` on `Key` ends with `_`; Cmd shortcuts use `is_command`.
- [ ] Text fields: `TextEdit` in state, `on_edit`, `label`, `single_line` unless multi-line is intended, `on_submit` or `return_inserts_newline` chosen deliberately.
- [ ] Anything focused from code has a stable `.key(..)`.
- [ ] Selection and toggle state exposed via `checked`; `scroll_into_view` after keyboard moves.
- [ ] Run once with the keyboard only (Tab, Shift+Tab, arrows, Return, Space, Escape).
