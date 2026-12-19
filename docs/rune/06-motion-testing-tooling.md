# Motion, testing and tooling

How to animate, test without a window, capture snapshots, and run the dev loop.
Sources (rev `0762f07`): `crates/rune-motion/src/{tokens,cycle}.rs`, `crates/rune-core/src/tok.rs`, `crates/rune-el/src/el/{motion,tx}.rs`, `crates/rune-runtime/src/runtime/{elements/queries,input/api}.rs`, `crates/rune-devtools/src/tooling/{script,perf_warn}.rs`, `crates/rune-host/src/app/flags.rs`, `crates/rune-cli/README.md`, `examples/hello/src/main.rs`.
Rust excerpts: `code/examples/06-motion-testing-tooling_*.rs`.

## 1. Motion

### Spring presets

Rule: pick a preset by role, not by feel. Every spring is `Spring::new(duration, bounce)`.

| Preset | Duration / bounce | Use for |
|---|---|---|
| `INSTANT` | 0.1 / 0 | Pointer-tied things (drag follow, hover in) |
| `SNAP` (`SNAPPY`) | 0.25 / 0 | Switches, indicators, small controls |
| `SETTLE` (`DEFAULT`) | 0.3 / 0 | Default state change |
| `REFLOW` | 0.4 / 0 | Siblings sliding into a gap |
| `GLIDE` | 0.32 / 0 | Drawers, sheets, pages |
| `MORPH` | 0.3 / 0.16 | A chip opening into a panel |
| `POP` | 0.25 / 0.15 | Press release, confirmation. Sparingly |
| `DRIFT` | 0.85 / 0 | Slow reveals, never utility UI |

Each primary preset has a `*_EXIT` spring and a `tok::motion::pair::*` holding both (`crates/rune-motion/src/tokens.rs:11-73`). `INSTANT_EXIT` has the same duration as `INSTANT`.

### Put a spring on the element that changes

Rule: `El::motion(spring)` sets the spring for that subtree's layout and colour changes; it is inherited (`crates/rune-el/src/el/motion.rs:340`).

```rust
let switch = el().key("switch").role("switch").label("Lights").checked(s.on).focusable(true)
    .size(38.0, 22.0).radius(11.0)
    .fill(if s.on { tok::accent(0, true) } else { t.control_off })
    .motion(motion::SNAP)
    .on_press(|s: &mut State| s.on = !s.on)
    .child(knob);
```

Full program: `06-motion-testing-tooling_motion.rs`.

Pitfalls:
- Animated values come from layout. Move a knob by changing its `absolute(x, y)`, not by timers.
- Reduce Motion snaps spatial changes; color and presence may still fade (`rune-motion/src/props.rs:65-85`).

### Per-change override: `Tx::motion`, `Tx::instant`

| Call | Effect | Source |
|---|---|---|
| `tx.instant()` | This change snaps (direct manipulation: drags, typing) | `crates/rune-el/src/el/tx.rs:669` |
| `tx.motion(spring)` | This change uses `spring` instead of each element's own | `tx.rs:689` |
| `tx.motion_curve(anim)` | Same, with a spring or a fixed-duration tween | `tx.rs:700` |

```rust
.on_press(|s: &mut State, tx: &mut Tx| {
    tx.instant();
    s.drag_x += 8.0;
});
```

Pitfalls:
- `on_press`, `on_key` and `on_submit` animate by default. Call `tx.instant()` when the user is dragging.
- Typing into a text field and drag moves are already instant.

### Looping opacity: `Cycle`

Rule: one small element, a `const Cycle`, `.cycle(c)`. Reduced motion holds `still`.

```rust
const PULSE: Cycle = Cycle {
    period: 1.6,
    phase: 0.0,
    stops: &[(0.0, 1.0), (0.5, 0.35), (1.0, 1.0)],
    still: 1.0,
    fps: Cycle::DISPLAY_RATE,
};
```

`Cycle::sample(t)` is pure, so you can unit-test the curve (`crates/rune-motion/src/cycle.rs:24`; `El::cycle` at `visuals/motion.rs:496`). Use `phase` to offset.

Pitfalls:
- A positive `fps` is a stepped indicator. Leave `DISPLAY_RATE` for smooth loops.
- Loops keep the window drawing. Run one, on the smallest element that shows "busy".

### Hover motion

`El::hover_motion(enter, exit)` gives the hover track its own curves (`visuals/motion.rs:391`). Both args take anything `Into<Anim>`, including springs.

```rust
let hoverable = el().key("hover").size(80.0, 28.0).radius(6.0).fill(t.control_off)
    .hover_motion(motion::INSTANT, motion::SNAP_EXIT);
```

### What not to animate

| Do not animate | Why | Do instead |
|---|---|---|
| Reordering a long list | Every row moves; the eye can't follow | Plain reorder; key rows by identity |
| Content that arrives from the network | It lands on every refresh | Let it appear; use the default fade only |
| Anything the user is dragging | Lag feels broken | `tx.instant()` |
| Text being typed | Already instant | Nothing |
| Many loops at once | Constant redraw | One `Cycle` |

## 2. Testing without a window

### Put logic in pure state methods

Rule: handlers call `State` methods; tests call the same methods. No Runtime needed.

```rust
#[test]
fn pure_state_needs_no_runtime() {
    let mut s = State::default();
    demo(&mut s);
    s.next();
    s.next();
    s.next();
    assert_eq!(s.selected, 2, "clamped at the last row");
}
```

### Headless `Runtime`

Rule: `Runtime::new(state, view, size, env)`, call `frame(0.0)` once, then drive input and read results.

```rust
fn tapping_a_row_selects_it() {
    let mut rt = runtime();
    let (x, y) = rt.find("row-gamma.rs").expect("row is laid out");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.selected, 2);
}
```

| API | Does | Source |
|---|---|---|
| `Runtime::new` | Builds a window-less runtime | `crates/rune-runtime/src/runtime.rs:447` |
| `rt.frame(dt: f64) -> bool` | Step by `dt` seconds | `runtime/api/frame.rs:29` |
| `rt.find(key)` | Centre `(x, y)` of a keyed element | `runtime/elements/queries.rs:118` |
| `rt.presented(key)` | Drawn `[x, y, w, h]` and effective opacity, even while animating or exiting | `queries.rs:226` |
| `rt.pointer_down(x, y)` / `rt.pointer_up(x, y)` | Primary press and release; `f32` points | `runtime/input/api.rs:98-99` |
| `rt.key(ev)` / `rt.key_up(ev)` | Both take `KeyEvent` by value; only `key_up` returns `bool` | `input/api.rs:303,207` |
| `rt.state` | Public; assert on it directly | |

Full program: `06-motion-testing-tooling_tests.rs` (4 tests pass, 1 `#[ignore]`).

Assert motion, not just the end state (from `examples/hello/src/main.rs`): read `presented` after a few frames, then after 60 more. The value must be between the start and end.

Pitfalls:
- `find` returns `None` for unkeyed elements. Key everything a test touches.
- `frame(0.0)` first. Nothing is laid out before it.
- Time is virtual: nothing happens between `frame` calls, and background threads (HTTP, timers) are not waited for. Keep network work behind state methods and test those with canned data.

### Live and integration tests

Rule: tests that need a real service are `#[ignore]` and run on demand.

```rust
/// Placeholder for a live test: `cargo test --examples -- --ignored live`.
#[test]
#[ignore]
fn live_talks_to_the_real_service() {}
```

Poll with a wall-clock deadline (not an unbounded loop) and print what you saw.

## 3. Snapshots and scripted captures

Rule: an app with `AppSpec::scenes` renders offscreen to PNG, so docs and review captures never need a window or real data.

```rust
rune::run(AppSpec::<State> {
    scenes: &[("demo", demo)],
    ..AppSpec::new("Tests", (320.0, 240.0), State::default, view)
});
```

```sh
app --list-scenes
app --scene demo --snap out.png --at 0.4 --size 960x640 --scale 2 --theme dark
app --scene demo --tree tree.json                    # element tree + animated values
app --scene demo --script steps.json --snap out.png --at 1.5
app --scene demo --prefer reduce-motion --snap still.png
```

Flags: `crates/rune-host/src/app/flags.rs:151-405`.

### Script format

A JSON array or an object with an `events` array (`tooling/events.rs:407`). `t` defaults to 0 seconds (range 0–86400); pointer events default to `tap` (`crates/rune-devtools/src/tooling/script.rs:19-545`). For the `_tests` demo:

```sh
cat > steps.json <<'JSON'
[
  {"t": 0.2, "type": "tap",  "key": "row-gamma.rs"},
  {"t": 0.6, "focus_key": "row-beta.rs"},
  {"t": 1.0, "type": "mark", "name": "after"}
]
JSON
```

| Step | Fields |
|---|---|
| `tap` / `click` | `key` (element) or `x`,`y`; `hold`; `button` |
| `move`, `down`, `up`, `drag`, `scroll` | `key` or `x`,`y`; drag takes `to` or `dx`,`dy`, `dur` |
| `key`, `key-up` | `name`; `shift`, `ctrl`, `alt`, `logo`, `cmd` (portable primary modifier) |
| `type` | `text`, `every`; sends to the focused element only |
| `focus_key` | Top-level string field naming the element, no `type` (`script.rs:81-95`) |
| `mark` | `name`; later use `--at mark:after` |
| any with `key` | `wait_s` waits for the element to exist |

Pitfalls:
- `type` does not focus. `tap` or `focus_key` the field first.
- Use `"cmd": true` for shortcuts; `"ctrl": true` is physical Control only.
- `--at` advances virtual time without waiting for network responses. Drive state from a scene.
- Scenes must be made-up data. Never capture a scene that reads a user's real sessions or paths.

### Build features

| Need | Feature |
|---|---|
| `--snap`, `--tree`, `--script` | `tooling`, or `devtools` in debug (`flags.rs:8-11`) |
| macOS GPU rendering | `metal-backend`; built-in shaders can use precompiled archives (`rune/Cargo.toml:405`) |

## 4. Debug-build warnings

Debug builds deduplicate performance and missing-name warnings on stderr. Duplicate key repair also runs in release.

| Warning | Meaning | Fix |
|---|---|---|
| `unkeyed sibling shift under "..." (n -> m unkeyed children)` | Insert or remove ahead of unkeyed siblings reassigns identity (`runtime/commit/apply/unkeyed.rs:112`) | `.key(id)` on dynamic siblings |
| `memo("id", ..) ... replaced its root's key` | `memo` overwrote a key you set (`perf_warn.rs:282`) | Look up by the memo id, or key the memo with the id you want |
| `memo id ... already used` | Same memo id twice in one view build; it ran uncached (`perf_warn.rs:293`) | Make ids unique (include the row id) |
| callback blocked the main thread (`STALL_MS` = 8, `perf_warn.rs:34`) | A handler or `poll` waited, not computed | Move I/O to a background thread |
| control named by nothing (`RUNE_A11Y_WARN`) | Focusable control a screen reader would call just "button" | `.label("...")` (`rune-runtime-a11y/.../relations.rs:152`) |
| duplicate sibling key | Repaired automatically | Fix the keys; `RUNE_STRICT_KEYS=1` enables strict panics (`key_diagnostics.rs:132-134`) |

Set before launch: `RUNE_PERF_WARN=0` silences performance warnings (`perf_warn.rs:45-56`); `RUNE_A11Y_WARN=0` silences missing-name warnings (`relations.rs:148-171`). Both default on in debug and cache the setting.

## 5. Tooling

### rune-cli

| Command | Does |
|---|---|
| `rune new <name>` | Scaffold with a pinned rune rev, `hot` feature, `[profile.rune-hot]`, `src/view.rs`, a headless spring test |
| `rune dev` | Dev loop. Hot-patches function bodies when `dx` 0.7.10 and `[features] hot` exist, else watch + rebuild + restart |
| `rune dev --mode hot` / `--mode restart` | Require one or the other |
| `rune check`, `rune pins sync/check` | Verify and align the pinned rev and `Cargo.lock` |
| `rune doctor` | Check rustc, cargo, platform libs, `dx` |
| `rune bundle` | Package `.app`, `.dmg`, `.msix`, `.deb`, ... |

Install: `cargo install --git https://github.com/anomalyco/rune --rev <rev> rune-cli`. Config in `rune.toml` (`[dev] patch = ["src/view.rs"]`). Source: `crates/rune-cli/README.md`.

Hot patching reloads function bodies only. State and struct changes trigger a rebuild and relaunch.

### Watch, rebuild, restart (without `dx`)

```sh
rune dev --mode restart        # watch, rebuild, relaunch
```

A hand-rolled loop (rebuild on save, kill, relaunch) works too. Keep scenes deterministic so the restart lands on the same screen (`--scene demo`).

### Fast dev profile

```toml
[profile.dev]
debug = "line-tables-only"

[profile.dev.package."*"]
opt-level = 2      # dependencies optimized: smooth UI in dev builds
debug = false

[profile.dev.build-override]
opt-level = 0
debug = false
```

### Lints

Upstream's shared lints (`clippy.toml` in the rune repo) and the app's `Cargo.toml`:

```toml
[lints.rust]
unsafe_code = "forbid"
[lints.clippy]
unwrap_used = "warn"
expect_used = "warn"
dbg_macro = "deny"
```

```toml
# clippy.toml
allow-unwrap-in-tests = true
allow-expect-in-tests = true
allow-panic-in-tests = true
allow-dbg-in-tests = true
```

Upstream also bans `std::env::var`, `SystemTime::now` and `Instant::now` through `disallowed-methods`; use `rune::env::var` and `rune::time::{now, system_now}` so headless and wasm clocks work.

## Common mistakes

| Mistake | Symptom | Fix |
|---|---|---|
| Animating a drag with a spring | Handle lags the hand | `tx.instant()` in the handler |
| Looping many elements | CPU use while idle | One `Cycle` on one small element |
| No `.key()` on elements tests touch | `find`/`presented` return `None` | Key by identity |
| Skipping the first `rt.frame(0.0)` | Nothing laid out | Call it right after `Runtime::new` |
| Expecting network data in `--at` captures | Empty screen | Use scenes with made-up data |
| `type` step without focusing | Text goes nowhere | `tap` or `focus_key` first |
| `--tree` unavailable in release | No tooling flags | Enable `tooling` |
| Index keys on a reordering list | Wrong row animates | Key by id |
| `memo` on an element already keyed | "replaced its root's key" | Key the memo, query by memo id |
| `.unwrap()` in app code | clippy warning | `?`, `if let`, or `map_or`; unwrap only in tests |
| Live test not `#[ignore]` | CI fails offline | Mark `#[ignore]`, run with `--ignored` |

## Checklist

- [ ] Spring chosen by role (`SNAP` controls, `SETTLE` default, `GLIDE` surfaces); `POP` only for releases.
- [ ] Drags and direct manipulation call `tx.instant()`.
- [ ] At most one `Cycle`, with `still` set for Reduce Motion.
- [ ] Logic is in `State` methods with plain `#[test]`s.
- [ ] Headless tests start with `rt.frame(0.0)` and key every element they touch.
- [ ] Live tests are `#[ignore]`.
- [ ] Scenes use made-up data and are listed in `AppSpec::scenes`.
- [ ] Debug run is clean of the warnings in section 4.
- [ ] `[profile.dev]` optimizes dependencies; clippy lints and `clippy.toml` copied.
