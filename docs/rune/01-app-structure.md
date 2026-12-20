# 01 - App structure and lifecycle

Purpose: how a Rune app is laid out, started, and shut down, and what every app gets for free from the CLI.

Sources (rev `0762f07`, paths under the Rune checkout): `crates/rune-host/src/app/spec.rs`, `app/run.rs`, `app/hooks.rs`, `app/start.rs`, `app/flags.rs`, `crates/rune/README.md` ("Launching fast", "Agent tooling"), `docs/api-index.md`. Compile-checked examples: `code/examples/01-app-structure_*.rs`.

## The shape of an app

Rune is single-threaded and immediate in style: **state in, `El` tree out.**

| Piece | Type | Rule |
|---|---|---|
| State | your struct `S` | All app data. Handlers mutate it. |
| View | `fn(&S, &mut Cx<S>) -> El` | Pure and cheap. Reads state, returns a tree. |
| Handlers | `.on_press(\|s: &mut S\| ...)` | The only place state changes (plus `poll`, `on_key`, hooks). |
| Background | threads + `Waker` | Never touch state directly; see topic 04. |

```rust
use rune::tok::{self, type_};
use rune::{AppSpec, Cx, El, col, el, text};

#[derive(Default)]
struct State {
    count: u32,
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let t = tok::theme(dark);
    let title = text(format!("{} taps", s.count))
        .font(type_::TITLE)
        .color(t.text);
    let button = el()
        .key("tap")
        .role("button")
        .label("Tap")
        .focusable(true)
        .size(120.0, 36.0)
        .radius(10.0)
        .fill(tok::accent(0, dark))
        .on_press(|s: &mut State| s.count += 1)
        .child(text("Tap").font(type_::LABEL).color(t.bg));
    col()
        .w_full()
        .h_full()
        .center()
        .gap(16.0)
        .fill(t.bg)
        .child(title)
        .child(button)
}

fn main() {
    rune::run(AppSpec::<State> {
        scenes: &[("counted", |s| s.count = 3)],
        ..AppSpec::new("Minimal", (320.0, 200.0), State::default, view)
    });
}
```

Full program: `code/examples/01-app-structure_minimal.rs`. `rune::run(spec)` is `App::new(spec).run()` (`crates/rune-host/src/app/start.rs:20`).

## AppSpec

Required parts come from a constructor; everything else is a struct field you set with `..` update syntax.

| Field | Type | Meaning |
|---|---|---|
| `title` | `Cow<'static, str>` | Window title. `spec.rs:10` |
| `size` | `(f32, f32)` | Initial content size in points. `spec.rs:11` |
| `min_size` | `Option<(f32, f32)>` | Smallest resize; `None` = 420x400. `spec.rs:13` |
| `init` | `fn() -> S` | Stateless initial state. `spec.rs:22` |
| `view` | `fn(&S, &mut Cx<S>) -> El` | The view. `spec.rs:23` |
| `scenes` | `&'static [(&'static str, fn(&mut S))]` | Named states for `--scene`. `spec.rs:26` |
| `fonts` | `&'static [&'static [u8]]` | Replace built-in Inter. `spec.rs:31` |
| `families` | `(&'static str, &'static str)` | Native defaults: `("Inter", "ui-monospace")`. `spec.rs:32` |
| `setup` | `Option<fn(&mut S, Waker)>` | Startup and hot patches. `spec.rs:36` |
| `poll` | `Option<fn(&mut S, f64, &mut Tx) -> bool>` | Frame start and up to four follow-ups after input; seconds since start. `spec.rs:37-46` |
| `on_key` | `Option<fn(&mut S, &KeyEvent, &mut Tx) -> bool>` | Keys the focused control did not take; `true` consumes. `spec.rs:50` |

Constructors (`spec.rs:56`, `spec.rs:85`):

- `AppSpec::new(title, size, init_fn, view)` when `S` can be built by a plain `fn() -> S` (for example `State::default`).
- `AppSpec::without_init(title, size, view)` when state needs captured values; you must then supply state with `App::init`, `App::new_with`, `AppSpec::with_init` or `AppSpec::with_state`. Skipping that panics at startup.

Pitfalls:

- `AppSpec` is built as a struct literal, so `..AppSpec::new(...)` must come last.
- `poll` must return `true` only when visible state changed. Returning `true` every frame keeps the window redrawing forever (`crates/rune/README.md`, "Launching fast").
- `fonts`/`families` pair: if you supply font bytes, also set `families` to the names inside them.

## Starting the app: run vs App

`App` is the builder for everything beyond the spec.

```rust
App::new(spec)
    .init(|| State {
        title: "Starting".into(),
        ticks: 0,
        due: Some(0.5),
    })
    .on_ready(|_window| {
        // Start network, indexing, and tray work here.
    })
    .run();
```

Full program with `setup`, `poll`, `on_key`: `code/examples/01-app-structure_lifecycle.rs`.

| Call | Use | Source |
|---|---|---|
| `rune::run(spec)` | Simple apps, stateless `init` | `rune-host/src/app/start.rs:20` |
| `App::new(spec)` | Start a builder | `rune-host/src/app.rs:333` |
| `App::init(closure)` | Build state from a closure that moves captured handles in | `app/run.rs:156` |
| `App::new_with(spec, closure)` | `new` + `init` in one call | `app.rs:482` |
| `AppSpec::with_state(state)` | Seed with a prebuilt value | `app/spec.rs:107` |
| `App::init_send(prewarm, finish)` | Build part of the state on a worker thread during startup | `app/run.rs:172` |
| `App::modifier_keys()` | Deliver bare modifier presses to `on_key` | `app/options.rs:200` |
| `.run()` | Block until quit | `app/run.rs:292` |

Scenes (`--scene`) and saved-state restore apply on top of whichever initializer you use.

## Lifecycle hooks

Order on a normal run: `init` -> `setup` -> first `view` -> frame 1 -> `on_ready` -> frames (`poll`, handlers, `view`) -> `on_close`/`on_quit`.

| Hook | Signature | Runs | Source |
|---|---|---|---|
| `setup` (field) | `fn(&mut S, Waker)` | Before the first frame; repeated on hot patches. | `spec.rs:36` |
| `App::on_ready` | `impl FnMut(&WindowHandle)` | Normally after first submission. For confirmed display use `App::on_frame_presented`. | `app/hooks.rs:656-671` |
| `App::on_close` | `fn(&mut S, &mut Tx)` | Each time the window closes. | `app/hooks.rs:254` |
| `App::on_close_request` | `fn(&mut S, &mut Tx) -> CloseResponse` | User asked to close; can veto. | `app/hooks.rs:245` |
| `App::on_quit` | `fn(&mut S, &mut Tx)` | App is quitting (every open window; also last window close). | `app/hooks.rs:275` |
| `App::on_quit_request` | `fn(&mut S, &mut Tx) -> QuitResponse` | Quit asked for; can veto. | `app/quit_request.rs:102` |

Rules:

- Slow startup work (network, indexing, scans) goes in `on_ready`, not `setup`/`init`. Land results that arrive right after launch with `tx.instant()` so the first second stays still.
- `on_ready` is skipped in headless runs unless `--realtime` is passed. Do not put required initialization there.
- `on_quit`/`on_close` are plain `fn` pointers, not closures. Share data through `S`.

### Flush background writers on quit

```rust
fn on_quit(s: &mut State, _tx: &mut Tx) {
    s.writer.finish();
}
```

Full program: `code/examples/01-app-structure_guarded.rs`. Queued writes can be lost when the process exits.

## State struct design

Rule: one struct, plain data, cheap to read from `view`.

- Derive or implement `Default` only when `AppSpec::new` needs `State::default`; otherwise use `without_init` and `App::init`.
- Keep pending time in state as plain values (`due: Option<f64>`) and advance them in `poll`, using `Tx::wake_at` (`rune-el/src/el/tx.rs:556`) or `Tx::wake_after` (`tx.rs:397`) so Rune wakes you.
- Model modes as one `enum`, not several booleans. Rune's own rule (`AGENTS.md`, "State").
- Hold OS handles (channels, writers, file stores) in state so `on_quit` can reach them.
- State is `'static`, owned by the UI thread. Send data between threads with channels, then pull it in `poll`.

## The view function

Rule: pure, deterministic, cheap. It can run on every state change.

- No file I/O, network, `std::process`, or sleeping in `view`. (`AGENTS.md`: no file I/O in the frame loop.)
- Do not mutate state; you only get `&S`. Mutate via handlers.
- Give interactive elements a stable `.key("...")`; layout reads and focus depend on keys.
- Build only what is visible for long lists (virtual lists, topic 02).

## Cx essentials

`Cx<S>` is read-mostly context passed to `view`.

| Method | Returns | Source |
|---|---|---|
| `cx.system_dark()` | `bool`, OS appearance (or `--theme`) | `rune-el/src/runtime/cx.rs:637` |
| `cx.window_size()` | `(w, h)` in points | `runtime/cx/window.rs:153` |
| `cx.safe_area()` | `[top, right, bottom, left]` | `runtime/cx.rs:642` |
| `cx.layout_size(key)` | `Option<[w, h]>` of last commit | `runtime/layout_read/cx_reads.rs:58` |
| `cx.layout_with(key, f)` | `Option<T>`; tracks changes to `f(rect)` | `cx_reads.rs:49` |
| `cx.layout(key)` | `Option<[x, y, w, h]>` | `cx_reads.rs:31` |

```rust
let (w, h) = cx.window_size();
let [top, right, bottom, left] = cx.safe_area();
// Last commit's rect for the element keyed "sidebar"; None on the first frame.
let sidebar_w = cx.layout_size("sidebar").map_or(0.0, |size| size[0]);
```

Full program: `code/examples/01-app-structure_cx.rs`.

Pitfalls:

- Layout reads return `None` on the first frame. Always handle it.
- Prefer `layout_size`/`layout_with` over `layout`: a scroll changes the full rect every frame, which rebuilds the view each time (`AGENTS.md`, "Performance").

## Tx essentials

`Tx` is the change context given to handlers, `poll`, `on_key`, and hooks.

| Method | Effect | Source |
|---|---|---|
| `tx.quit()` | Quit after this handler | `rune-el/src/el/tx/quit.rs:22` |
| `tx.request_quit()` | Quit via `on_quit_request` | `tx/quit.rs:43` |
| `tx.close_window()` | Close, runs `on_close` | `tx/window.rs:76` |
| `tx.instant()` | Apply with no animation | `el/tx.rs:669` |
| `tx.live_only()` | Only live values changed; skip view rebuild | `el/tx.rs:601` |
| `tx.clock()` | Logical seconds | `el/tx.rs:493` |
| `tx.wake_at(due)` / `tx.wake_after(d)` | Schedule a `poll` | `el/tx.rs:556`, `el/tx.rs:397` |

`on_press` handlers can take `|s: &mut State|` or add a `&mut Tx` when they need one.

## Scenes and snapshots

Rule: a scene is a named function that edits the initial state with made-up data. It is how you get deterministic screenshots.

```rust
scenes: &[("demo", |s| s.status = "demo data".into())],
```

- `--scene NAME` applies it after `init`. `--list-scenes` prints the names.
- Scenes must not need network, disk, or the user's data.
- Guard real connections in `setup`:

```rust
fn has_arg(name: &str) -> bool {
    std::env::args().any(|a| a == name)
}

fn setup(s: &mut State, _wake: Waker) {
    // Scenes are made-up data: never touch the network or user files for them.
    if !has_arg("--scene") {
        s.status = "connecting".into();
        // Start threads here; call `_wake()` from them when data arrives.
    }
}
```

Also keep capture runs from writing user data. The real app treats `--scene`, `--snap`, `--tree` and `--script` as "capture" and swaps persistent stores for in-memory ones.

## CLI flags every app gets

Host flags (`crates/rune-host/src/app/flags.rs:8-11`): enable `tooling` for all profiles. Default `devtools` suffices in debug.

| Flag | Value | What it does | `flags.rs` |
|---|---|---|---|
| `--snap` | `OUT.png` | Render offscreen (no window) to PNG | 151 |
| `--tree` | `OUT.json` | Dump element tree, rects, styles, a11y | 397 |
| `--scene` | `NAME` | Start from a scene | 161 |
| `--list-scenes` | none | Print scene names, exit | `ListScenes` |
| `--script` | `FILE.json` | Replay timestamped input headlessly | `Script` |
| `--size` | `WxH` | Viewport size in points | 256 |
| `--scale` | `N` | Device scale (default 2) | 266 |
| `--theme` | `dark\|light` | System appearance | `Theme` |
| `--at` | `SECONDS` or `mark:NAME` | Virtual capture time | 251 |
| `--settle` | none | Settle layout callbacks before capture | 246 |

Typical loop:

```sh
APP=target/debug/my-app
$APP --list-scenes
$APP --snap out.png --scene demo --size 1200x800 --theme dark --settle
$APP --tree tree.json --scene demo --settle
```

Other flags exist (`--frames`, `--video`, `--prefer`, `--text-scale`, `--realtime`); grep `flags.rs`.

Pitfalls:

- `--snap --at N` runs on virtual time. Data from threads or the network usually has not arrived, so snapshot made-up data with `--scene`, not a live connection.
- Without a flag-aware guard in `setup`, a `--snap` run still connects to the network.

## Project setup

`Cargo.toml` (mirrors the real app):

```toml
[package]
name = "my-app"
version = "0.1.0"
edition = "2024"

[dependencies]
rune = { git = "https://github.com/anomalyco/rune", rev = "0762f0724dee1661040455f44d7d7178e71410d8", default-features = false, features = [
  "accessibility", "animated", "cpu-boot", "desktop-shell", "devtools", "json",
  "macos-standard-menus", "metal-backend", "metal-wgsl-compiler", "tooling",
  "layer-effects", "partial-damage", "retained-paint", "text-edit", "text-full",
  "text-selection", "uber-shaders", "virtual-list",
] }

# Standalone: not part of any parent workspace.
[workspace]

[profile.dev]
debug = "line-tables-only"
[profile.dev.package."*"]
opt-level = 2
debug = false
[profile.dev.build-override]
opt-level = 0
debug = false
```

`rust-toolchain.toml`:

```toml
[toolchain]
channel = "1.99.1"
components = ["clippy", "rustfmt"]
```

| Item | Why |
|---|---|
| Pin `rev`, not a branch | `dev` is never rewritten; a rev is reproducible. No `[patch.crates-io]` needed. |
| `default-features = false` + list | Keeps the build lean; you choose exactly what ships. |
| `metal-backend` | macOS GPU rendering. Built-in shaders work without `metal-wgsl-compiler` (`crates/rune/Cargo.toml:387-406`). |
| `tooling` | `--tree`, `--script`, and headless flags in release builds. |
| `accessibility` | OS adapters plus `a11y-tree`. For tree output alone, `a11y-tree` suffices (`crates/rune/Cargo.toml:427-437`). |
| `[workspace]` | Stops Cargo from adopting a parent workspace. |
| dev `opt-level = 2` for deps | Matches the app's dev profile. |
| Toolchain 1.99.1 | Matches what the pinned rev builds with. |

Optional on macOS: call `rune::prewarm_gpu()` first in `main` to overlap GPU setup with startup (`crates/rune/README.md`, "Launching fast"; defined at `rune-host/src/render/device/policy.rs:25`).

## Common mistakes

| Mistake | Symptom | Fix |
|---|---|---|
| `AppSpec::without_init` with no `App::init` | Panic at startup | Call `.init(\|\| ...)` or `App::new_with` |
| `AppSpec::new(.., State::default, ..)` on a type without `Default` | Compile error | Use `without_init` + `App::init` |
| `..AppSpec::new(...)` not last in the literal | Syntax/field error | Put the update base last |
| Snapshot of live data with `--snap --at N` | Empty or loading screen | Snapshot a `--scene` with fixture data |
| Connecting to network in `setup` during `--scene` | Flaky or slow captures, real data in screenshots | Skip when `--scene` is in args |
| Capture runs write user files | Marks/prefs change after screenshots | Use in-memory stores when capturing |
| Writer thread not joined | Last writes lost on exit | Flush in `App::on_quit` |
| Slow work in `setup`/`init` | Slow first frame | Move to `App::on_ready` |
| `poll` always returns `true` | Window redraws constantly at idle | Return `true` only on visible change |
| File I/O or network in `view` | Jank, stalls | Move to a worker thread |
| Reading `cx.layout(key)` and assuming `Some` | Wrong layout on frame 1 | Handle `None`; prefer `layout_size` |
| Relying on `on_ready` in headless runs | Never runs under `--snap` | Pass `--realtime` or avoid depending on it |
| Parent workspace adopts the crate | Odd resolver/profile behavior | Add an empty `[workspace]` |

## Checklist

- [ ] `Cargo.toml` pins `rev`, lists features, has `[workspace]` and the dev profile.
- [ ] `rust-toolchain.toml` is 1.99.1.
- [ ] macOS GPU builds enable `metal-backend`.
- [ ] Enable `tooling` for release captures and `a11y-tree` for accessibility output.
- [ ] State is one struct; `view` is pure and cheap.
- [ ] Interactive elements have `.key(...)`.
- [ ] Scenes cover each screen you want to snapshot, using fixture data only.
- [ ] `setup` skips network and user data when `--scene` is present.
- [ ] Slow startup work is in `on_ready`.
- [ ] `poll` returns `true` only when something visible changed.
- [ ] `on_quit` flushes every background writer.
- [ ] `--snap`, `--tree`, `--list-scenes` run clean.
