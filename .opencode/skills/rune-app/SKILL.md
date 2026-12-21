---
name: Rune App
description: Build, fix or review a standalone native Rust app on Anomaly's Rune framework (layout, input, background data, rune-kit, DiffView, tests, snapshots). Use for any Rune app work in this repo or a new Rune project.
---

# Rune App

Docs: `docs/rune/` (start at `docs/rune/README.md`). Checked examples: `docs/rune/code/examples/`. Reference app: `app/`.

## Workflow

1. **Pin.** Match the app's Rune rev for every Rune crate. Read APIs from that rev's checkout (`docs/api-index.md` there lists every `El`/`Cx`/`Tx`/`App`/`AppSpec` method with file:line). Never guess an API; grep it.
2. **Shape.** One `State` struct, a pure and cheap `view(&State, &mut Cx<State>) -> El`. Mutate on the UI thread in callbacks and lifecycle hooks (01).
3. **Data off the UI thread.** `Latest` for request/response, a thread + `mpsc` + `Waker` for streams. Key every answer to the input that asked for it and drop stale ones (04).
4. **Build the UI from parts.** `rune-kit` components and the Kit palette first, stable `.key()` on dynamic rows, `role`/`label` on everything interactive (02, 03, 05).
5. **Scenes.** Add `AppSpec.scenes` with made-up data. Keep scenes off the network and away from user files (01, 06).
6. **Verify.**
   - `cargo clippy --all-targets` and `cargo test`. For the docs crate, run `cargo check --examples` and `cargo test --examples`.
   - State logic tested without a window. Live tests `#[ignore]`d.
   - Capture each scene: `cargo run -- --scene <name> --snap out.png --size WxH --theme dark --at 1.2 --settle`, then look at the image.
   - Check one empty, one loading or error, and one populated state (06).
7. **Package and icon.** `sh package.sh` builds and packs this OS into `dist/` (macOS `.app` zip, Linux `.tar.gz`, Windows `.zip`). The icon lives in `app/assets/`:
   - Edit `icon.svg` only: 1024 px canvas, Apple's 824 px tile with `rx="185"` and a 100 px transparent margin, Kit colors (`docs/design-system.md`), no gradients, text or glow. Check it at 32 and 16 px.
   - Run `sh app/assets/make-icons.sh` on macOS. It rebuilds `icon.icns` (macOS bundle), `icon.res` (Windows) and `icon.png` (512 px, Linux and README) with built-in tools only. Commit all four.
   - `package.sh` copies `icon.icns` into the bundle and sets `CFBundleIconFile`. `app/build.rs` links `icon.res` into the `.exe` (MSVC takes a `.res` as a linker input, so no resource compiler or crate). Linux ships `icon.png` in the tarball.

## Rules that bite

| Rule | Why |
| --- | --- |
| macOS GPU: `metal-backend` (01) | Built-in shaders work without `metal-wgsl-compiler` |
| Captures: `tooling`, or `devtools` in debug (01, 06) | `a11y-tree` supplies semantics; `accessibility` adds OS adapters |
| Headless `--at` is virtual time (06) | It won't wait for live data |
| Avoid `Latest::debounce` on steady streams (04) | Superseded results drop; use dirty flags and `!is_busy()` |
| Keep `ClientConfig::timeout` bounded (04) | Default 60 s total; no separate stream idle timeout |
| Parse heavy data in the worker (04) | `poll` runs on the UI thread |
| Prefer `.shrink()` under `max_h_frac` alone (02) | `.grow()` starts from zero basis |
| `DiffState::set_files` resets per-file state (05) | Skip identical reloads; restore the current file by path |
| Moving drag handles use `Drag::dx` / `dy` | Window-space travel stays stable as the handle moves; restore the saved value on cancelled `Phase::Up` |
| Per-file full view: `expand(file, gap, Expand::All)` for gaps `0..=hunks.len()`; there's no per-file collapse, so fold one file with `set_gaps_expanded(false)` and re-expand the others' open gaps (`hidden == Some(0)`) (05) | A single-hunk patch from line 1 (OpenCode's default) is source-backed after `parse_folded`, so no extra fetch. Re-apply after `set_files`; check `can_expand` first |
| Replace a diff row with `DiffView::decorate_row` (match `DiffRowKind::Gap(g)`) (05) | Virtual-row keys come from the list, so a new `El` is safe; keep the 32 pt gap height |
| A focusable `role("button")` row that should act on Return needs `.press_on_return()` (03) | Space presses any focused control; Return presses only list/link rows unless opted in (`rune-runtime/.../focus/query.rs` `takes_return`) |
| Hover that changes text, not fill: `.hover_group_pointer()` on the row and `.group_color(c)` on the texts (02) | `hover_group` without `_pointer` also lights on keyboard focus; drop the row's `hover_fill` (set it to `TRANSPARENT`) if `list_row` gave it one |
| Inset keyboard ring on one element: `.focus_ring(2.0, -2.0, accent).focus_ring_radius(4.0)` (03) | A negative offset draws inside the border box; it shows only for keyboard focus |
| Reveal a row in one pane: `tx.scroll_into_view_in("pane-key", "row-key")` (03) | Minimal scroll, only viewports inside the scope; call it for the parent row first, then the target, to keep both in view when they fit |
| Tooltips are plain text: `.help(a).help_row(b)` for rows (02) | On macOS `.help` is AppKit's tooltip; a styled one (`Cx::help_look`) is app-wide only, with one font and no columns. There's no focus-change hook for a custom popover |
| Mixed fonts on one line: `.items_baseline()` on the row (02) | Inter and Plex Mono at the same size and line height still sit ~1 px apart when top-aligned |
| Mark a target line in a `DiffView` with `.marked_line(|s, file, side, line| ..)` (05) | Paints `DiffLook::selected` on that side only and is part of the row memo key; compute the target once per view and move it into the closure |
| Views that stay on get a toggle button with `checked` (`docs/design-system.md` §6) | Accent border and words while on; a fill alone is too faint in dark mode |
| Flush writers in `App::on_quit` (01, 04) | Detached threads die with the process |
| Use one accent (05) | Reserve semantic colors for status |
| Live lists: `col().key(K).growth(GrowthSpec::default()).virtualize(est)` inside a `stick_bottom` scroll, and `tx.grow_visible_tail(K)` only on a live arrival (02, 06) | Rows grow in and the pinned bottom glides; `virtualize` without `growth` (or outside a scroll) panics in layout |
| Hold the last result while a sibling request loads (04) | Clearing to "Loading" on every key change flashes; drop the held result only when the scope (session) changes |
| Run Cargo from `app/`, not `--manifest-path` from the root | rustup only reads `app/rust-toolchain.toml` from the current folder; elsewhere it silently uses the default toolchain |
| App icons come from the bundle and the `.exe` resource | This Rune rev has no public window-icon API; the Dock, Finder, Explorer and taskbar read the packaged icon |
