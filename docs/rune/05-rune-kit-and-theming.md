# rune-kit components and theming

Purpose: build a themed UI from `rune-kit` (the `rune-kit-core` crate, imported as `rune_kit`) and draw diffs with `DiffView`.

Sources (rev `0762f07`, all paths under the Rune checkout):
`crates/rune-kit-core/src/{lib.rs,tokens/kit.rs,tokens/neutral.rs,tokens/palette.rs,diff/**}`, `crates/rune-headless/src/diff/{model,parse,compute}.rs`, `crates/rune-kit/examples/{diff,table}.rs`, `examples/kit-gallery/src/stories/overlays.rs`, `themes/opencode/src/lib.rs`.
Compile-checked examples: `code/examples/05-rune-kit-and-theming_{kit_theme,controls,diff,panes}.rs`.

## 1. The Kit

Pass `&Kit` to component builders for colors, type, radius, motion and glyphs.

| Field | What | Examples |
|---|---|---|
| `k.c` (`Palette`, `Copy`) | colors | `bg_base`, `layer_01..04`, `text_base/muted/faint`, `border_base/weak`, `bg_accent`, `text_accent`, `success/warning/danger/info` (`StateColors { bg, fg, border, icon }`) |
| `k.ty` (`Type`) | text styles | `ui`, `ui_medium`, `small`, `small_medium`, `body`, `mono`, `caption()` |
| `k.radius` | `xs sm md lg xl` (f32) | `k.radius.md` |
| `k.motion` | hover/press/overlay animation | `hover_motion(enter, exit)`, `press_motion(down, up)` |
| `k.glyph` | icon slots | `Glyphs { copy: &ICON, ..glyphs::DEFAULT }` |
| `k.dark` | bool | |

Defined at `crates/rune-kit-core/src/tokens/kit.rs:516` (`Kit`), `:175` (`Type`), `:319` (`Motion`).

Choose `Kit::neutral(dark)`, `Kit::from_palette(seed)` or `rune_theme_opencode::kit(dark)`. The latter returns `&'static Kit`; clone to customize.

### Look like OpenCode

```rust
rune::run(AppSpec {
    fonts: FONTS,
    families: FAMILIES,
    ..AppSpec::new("Kit theming", (520.0, 320.0), init, view)
});
```

Import `FONTS` and `FAMILIES` from `rune_theme_opencode` for Inter and IBM Plex Mono (`themes/opencode/src/lib.rs:56-63`).

### Override tokens

Rule: copy the base, replace named fields. `Palette`, `Radius` and `Glyphs` are plain structs, so use struct update.

```rust
let base = rune_theme_opencode::kit(dark).clone();
Kit {
    // Palette is Copy: copy the inherited palette, then replace named fields.
    c: Palette {
        bg_accent: Color::srgb(0xE5484D),
        text_accent: Color::srgb(0xE5484D),
        success: StateColors { icon: oklch(0.72, 0.17, 150.0), ..base.c.success },
        ..base.c
    },
    radius: Radius { md: 10.0, ..base.radius },
    glyph: Glyphs { copy: &rune_theme_opencode::icons::COPY, ..glyphs::DEFAULT },
    motion: base
        .motion
        .hover_motion(Anim::INSTANT, Curve::tween(0.12, Easing::EASE_OUT))
        .press_motion(Curve::tween(0.08, Easing::EASE_OUT), Curve::tween(0.16, Easing::EASE_OUT)),
    ..base
}
```

Open Review is dark only: it builds `kit(true)` once per view, adjusts `k.c.text_faint` (`app/src/theme.rs`) and holds the window to `ColorScheme::Dark`. The light-mode advice below is for other apps.

Semantic text roles: `k.role_color(TextRole::Link)`; override with `k.roles.link = Some(color)` (`tokens/kit/helpers.rs:82`).

### Colors

| Constructor | Input | Note |
|---|---|---|
| `Color::srgb(0xRRGGBB)` | opaque hex | |
| `Color::srgba(0xRRGGBBAA)` | hex with alpha | alpha is the last byte: `0xFFFFFF14` is white at 8% |
| `rune::oklch(l, c, h_deg)` | perceptual | good for deriving status hues |
| `Color::TRANSPARENT`, `Color::BLACK`, `Color::WHITE` | constants | |

Full program: `05-rune-kit-and-theming_kit_theme.rs`.

Pitfalls:
- `Color::srgb(0xE5484DFF)` (8 digits) is not the alpha form. Use `srgba`.
- Do not hard-code a second accent. One accent (`bg_accent` / `text_accent`); status uses `success`/`warning`/`danger`/`info`.
- Do not reach for raw `Color::srgb` in a component when a `k.c.*` slot exists; light mode will break.

## 2. Component tour

| Component | Builder options |
|---|---|
| `Button`, `IconButton` | `variant`, `on_press`; give icon buttons a `label` |
| `SegmentedControl` | `label`, `width`, `on_pick` (state, index, transaction) |
| `Checkbox` | `label`, `on_toggle` |
| `Badge` | `variant` (e.g. `BadgeVariant::Danger`) |
| `Divider` | `Divider::horizontal().build(&k)` |
| `Keybind` | `Keybind::new(&["⌘","K"]).build(&k)` |
| `ListRow` | `description`, `chevron`, `trailing_accessory`, `control_size`, `on_press` |
| `Callout` | `warning`, `title`, `description` |
| `Skeleton` | `Skeleton::new().width(120.0).height(12.0).build(&k)`, `.circle(20.0)` |
| `Spinner`, `Loader`, `Progress` | `Spinner::new().build(&k)`, `Progress::new(Some(0.4)).build(&k)` (`None` = indeterminate) |
| `Table` | `column`, `cell`, `build(s, &k)` |
| `Popover` | `trigger`, `open`, `on_close`, `build(&k, &mut layer)` |
| `SplitPane` | `horizontal`, `key`, `min_sizes`, `on_change` |

Sources: `controls/actions.rs:248`, `controls/actions/icon_button.rs:55`, `controls/segmented.rs:100`, `containers/{badge.rs:45,list_row.rs:130,callout.rs:59,keybind.rs:20}`, `feedback.rs:530`, `containers/table/view.rs:714`, `overlays/popover_widget.rs:88`, `shell/split_pane.rs:211`.

Programs: `..._controls.rs` (buttons through feedback) and `..._panes.rs` (SplitPane + Popover + Table).

`Popover::build` adds its surface to `layer`. Mount it with `rune_kit::root` (`rune-kit-core/src/lib.rs:342`, `rune-headless/src/lib.rs:681`):

```rust
root(row().w_full().h_full().child(split), layer)
```

Pitfalls:
- `rune::root` does not exist; it is `rune_kit::root(base, overlays)`.
- A popover trigger needs its own toggle handler (`on_press` on the trigger); `on_close` only handles dismissal.
- `SplitPane` needs a unique `.key()` per split; the app owns `ratio`.
- Table rows are virtualized; `row_key` must return a stable id (not the index) or selection jumps after sorting.
- Set `.grow(1.0).min_h(0.0)` on a table inside a column or it will not scroll.

## 3. DiffView, DiffState, DiffLook

Rule: the app owns a `DiffState` in its state; `DiffView::new(get, get_mut)` draws it on a virtual list.

```rust
fn load() -> Vec<FileDiff> {
    // Patch text: parse and fold in one pass (do this on a worker thread for big diffs).
    let mut files = parse_folded(PATCH, CONTEXT_LINES);
    // Two texts: from_texts keeps both, so folded gaps can expand.
    files.push(FileDiff::from_texts("README.md", "# Title\n\nold\n", "# Title\n\nnew\n"));
    files
}
```

### Getting FileDiffs

| Source | Call | Backing |
|---|---|---|
| Patch text (`git diff`) | `parse(patch)` | patch only; folded gaps cannot expand |
| Patch text, folded | `parse_folded(patch, ctx)` (`rune-headless/src/diff/parse.rs:115`) | full-context single-hunk patches become source-backed and expandable |
| Two texts | `FileDiff::from_texts(path, old, new)` (`model.rs:416`) | source-backed, 3 lines context |
| Rename / add / delete | `FileDiff::between(old_path: Option<String>, new_path: Option<String>, old, new)` (`model.rs:456`) | |
| Fold existing | `file.fold(ctx: u32)` (`compute.rs:23`) | only single-hunk whole-file diffs |

`from_texts_with_context` and `between_with_context` set the context; `FileDiff::path()` gives the display path (`model.rs:518`).

### Modes, navigation, folds

| Need | Call |
|---|---|
| Unified / split | `diff.set_mode(DiffMode::Split)`; read with `diff.mode()` |
| Wrap lines | `diff.set_wrap(bool)` |
| File on screen | `diff.visible_file()` |
| Jump to file | `diff.scroll_to_file(i, tx)` (needs `tx: &mut Tx`, so call it from a handler) |
| Prev/next file, hunk | `diff.next_file(forward, tx)`, `diff.next_hunk(forward, tx)` return `bool` |
| Jump to line | `diff.scroll_to_line(file, LineRef::new(Side::New, n), tx)` |
| Collapse a file | `diff.set_collapsed(i, bool)`, `diff.collapsed(i)` |
| Path to index | `diff.file_index(path)` |
| Selection | `diff.selection()`, `diff.selected_text()` |
| Key routing | `diff.key(&ev, tx) -> bool`: arrows, `j/k` hunks, `]`/`[` files, Space, Escape, Cmd+C |

Handle app shortcuts first, then call `s.diff.key(ev, tx)` (see `State::on_key` in [`app/src/state.rs`](../../app/src/state.rs)). Navigation respects editor, annotation and unrelated control focus (`diff/state/nav.rs:106-119`).

### DiffLook

Rule: start from `DiffLook::from_kit(&k)` (equals the default), override slots, pass to `.look(..)`. `DiffLook` is `Copy + Hash`, so changes invalidate cached rows.

| Setter | Args |
|---|---|
| `bg`, `text`, `muted`, `faint`, `border` | `Color` |
| `header`, `hover`, `gap`, `separator`, `empty`, `selection` | `Color` |
| `added`, `removed` | `(line, gutter, word)` |
| `added_bar`, `added_number`, `added_count`, `removed_bar`, `removed_number`, `removed_count` | `Color` |
| `selected` | `(line, gutter)` |
| `accent` | `(bg, icon)` |
| `code_font` | `TextStyle` |

Source: `diff/view/look.rs:93` (`from_kit`), setters `:145-198`. `DiffLook::neutral(dark)` exists for apps with no kit.

```rust
let look = rune_kit::diff::DiffLook::from_kit(&k)
    .bg(c.bg_base)
    .added(Color::srgb(0x16261C), Color::srgb(0x173221), Color::srgb(0x29643C))
    .removed(Color::srgb(0x2F1C1C), Color::srgb(0x402021), Color::srgb(0x6A292C));
```

`DiffView` options: `header_actions`, `on_file_toggle`, `sticky_headers`, `file_note`, `decorate_row` (`view/chrome.rs:66-96`); `focusable`, `on_comment`, `on_visible_file` (`view/actions.rs:49-105`); `annotation` (`view.rs:370`); `syntax_theme`, `code_font` (`view/look.rs:302,320`).

### Custom file header

Rule: `file_header(|s, file, collapsed| El)` replaces the built-in header, and the element must fill `h_full()` of `header_height(..)`. If the two disagree, rows below overlap or leave a gap.

```rust
.header_height(28.0) // must match the height your file_header lays out for
.file_header(move |s: &State, file, collapsed| {
    row()
        .w_full()
        .h_full()
        .px(12.0)
        .gap(8.0)
        .items_center()
        .fill(kh.c.layer_01)
        .child(text(if collapsed { "▸" } else { "▾" }).font(kh.ty.small).color(kh.c.text_muted))
        .child(text(s.paths[file].clone()).font(kh.ty.mono).color(kh.c.text_base))
})
.build(s, &k);
```

The closure is `'static`: clone the `Kit` into it (`let kh = k.clone();`). `on_file_toggle` reports the collapse toggle; `header_actions` adds controls to the built-in header.

### Highlighter

```rust
diff.set_highlighter(Highlighter::new(|lang, code| {
    Highlighter::builtin().highlight(lang, code).to_vec()
}));
```

`Highlighter::new` takes `Fn(Option<&str>, &str) -> Vec<Highlight>` (`syntax/highlighter.rs:25`). Closures that depend on external state need `.key(..)` so caches stay apart. For non-blocking highlighting use `set_highlight_provider` (`state/display.rs:128`) and `invalidate_highlights()` when results land.

Full program: `05-rune-kit-and-theming_diff.rs`.

## 4. Diff pitfalls (from building Open Review)

### Reloading

`DiffState::set_files` rebuilds per-file state, clears selection and resets the visible index and navigation (`diff/state.rs:310-349`). It preserves display mode; a new `DiffState` needs the mode restored.

Fix: skip identical input, restore position by path, and remember the mode.

```rust
fn reload(s: &mut State, files: Vec<FileDiff>, tx: &mut Tx) {
    let paths: Vec<String> = files.iter().map(|f| f.path().to_owned()).collect();
    if paths == s.paths && files.iter().zip(s.diff.files()).all(|(a, b)| a == b) {
        return; // set_files would reset folds, selection and scroll for nothing
    }
    let current = s.paths.get(s.diff.visible_file()).cloned();
    s.diff.set_files(files);
    s.paths = paths;
    if let Some(i) = current.and_then(|p| s.diff.file_index(&p)) {
        s.diff.scroll_to_file(i, tx);
    }
}
```

(`State::display_changes` in [`app/src/state.rs`](../../app/src/state.rs) compares its `Change` list and viewed marks before updating files on the existing `DiffState`.) Re-apply collapses (viewed files) after `set_files`; they were reset.

### Folding

- `fold` takes `u32` context lines. `parse(p).into_iter().map(|f| f.fold(n))` pairs lines twice; use `parse_folded(patch, n)`, which pairs once (`parse.rs:115`).
- Only single-hunk, whole-file (full-context) patches fold and become expandable; others come back unchanged. For a normal `git diff` with 3 lines of context, expect the "folded" look only if you asked git for full context (`-U999999`).
- Parse large diffs on a worker (see `prepare` in [`app/src/state.rs`](../../app/src/state.rs)). Send `Vec<FileDiff>` back and update `DiffState` on the UI thread.

### Collapsing

`set_collapsed` rebuilds the row layout on every call that changes anything (`state/display.rs:149`). It is a no-op when the value is unchanged, but still avoid calling it in a loop over all files each frame. Apply it once after load, only for files that need it, and never from `view`.

### Style

- Look comes from the Kit. Override a `DiffLook` slot only for a documented design token; leave the rest at `from_kit`.
- One accent color. Added/removed/modified use semantic colors, not extra brand hues.
- Ensure light mode: build `DiffLook` from the same `Kit` as the rest of the UI so `k.dark` switches both.

## 5. Common mistakes

| Mistake | Symptom | Fix |
|---|---|---|
| Missing `fonts`/`families` in `AppSpec` | different mono metrics | `FONTS`/`FAMILIES` from `rune_theme_opencode` |
| `Color::srgb(0xRRGGBBAA)` | wrong color, no transparency | `Color::srgba` for alpha |
| Building the kit once for dark only | light mode keeps dark colors | build from `cx.system_dark()` in `view` |
| Hard-coded colors in components | theme change misses them | read `k.c.*` |
| `set_files`/`DiffState::new` on every refresh | scroll, folds and selection reset | skip identical, restore by path |
| `parse(..).map(fold)` | double pairing cost on big diffs | `parse_folded(patch, n)` |
| Parsing a big patch in `view`/handler | UI freezes | worker thread, deliver on wake |
| `set_collapsed` in a per-frame loop | row layout rebuilt, jank | call once after load |
| `file_header` height != `header_height` | overlapping or gapped rows | set both to the same number |
| Same `DiffView` key for two diffs | shared scroll/focus state | `.key("unique")` |
| Popover without `root(base, layer)` | trigger shows, popup never appears | return `rune_kit::root(base, layer)` |
| Table row key = index | selection jumps after sort | stable id in `row_key` |
| `j`/`k` expected as file nav | they jump hunks | intercept before `diff.key` |
| Second accent hue | UI looks noisy | one accent, semantic status colors |

## 6. Checklist

- [ ] `AppSpec` sets `fonts` and `families` for the OpenCode look.
- [ ] Kit built from `cx.system_dark()`; overrides use struct update on a cloned base.
- [ ] No raw colors in components unless they are documented design tokens.
- [ ] Overlays (popover, menu, select) go through `root(base, layer)`.
- [ ] `DiffView` has a unique `.key()`; `file_header` matches `header_height`.
- [ ] `DiffLook::from_kit(&k)` as base; overrides listed in one function.
- [ ] Diff loading: `parse_folded`, off the UI thread, errors surfaced.
- [ ] Reload skips identical input and restores the file by path; mode and collapses re-applied.
- [ ] Keys go to your handler first, then `diff.key`.
- [ ] Every snippet checked with `cargo check --example 05-rune-kit-and-theming_*`.
