# 02 - Layout and styling

Build and style the `El` tree: flex layout, sizing, paint, text, scrolling, keys, tokens, overlays.

Sources: `crates/rune-el/src/el.rs`, `el/layout.rs`, `el/layout/{spacing,place}.rs`, `el/visuals/{paint,interaction}.rs`, `el/text/wrap.rs`, `el/scroll.rs`, `el/virtual_rows/builders.rs`, `el/help.rs`, `crates/rune-core/src/tok.rs`, `docs/api-index.md`.

Every snippet below is a trimmed piece of a program that passes `cargo check`: `code/examples/02-layout-and-styling_{basics,text,lists,app,pitfalls}.rs`.

## 1. Builders

Rule: everything is an `El`; configure it by chaining, nest it with `.child` / `.children`.

| Constructor | What it is | Source |
|---|---|---|
| `row()` | flex row | `crates/rune-el/src/el.rs:447` |
| `col()` | flex column | `crates/rune-el/src/el.rs:452` |
| `el()` | plain box (row direction) | `crates/rune-el/src/el.rs:458` |
| `text(s)` | text leaf | `crates/rune-el/src/el.rs:60` |
| `hairline(color)` | 1 pt divider, half-scaled at paint time | `crates/rune-el/src/el.rs:471` |
| `spacer()` | `grow(1.0)` box | `crates/rune-el/src/el.rs:464` |

```rust
col()
    .padding(space::S3)
    .gap(space::S1)
    .child(text("Preview").font(type_::SECTION).color(t.text_secondary))
```

Pitfalls
- Builders take `self` and return `Self`; rebind or chain, never call and discard.
- `hairline(c)` is a free function with a color. `El::hairline()` (`crates/rune-el/src/el/pixel_snap.rs:76`) is the method that does the half-scaling. Use the free function for dividers; give it `.w_full()` in a column.

## 2. Sizing

Rule: the flex model is CSS's. `w`/`h` fix a size, `grow` takes free space, `shrink` gives it back, `min_*` sets a floor.

| Call | Meaning | Source |
|---|---|---|
| `.w(f32)` `.h(f32)` `.size(w, h)` | fixed points | `el/layout.rs:270` |
| `.w_full()` `.h_full()` | 100% of parent | `el/layout.rs:277,301` |
| `.w_frac(f)` `.h_frac(f)` | fraction of parent | `el/layout.rs:279,310` |
| `.grow(g)` | share of free main-axis space (`flex: g 1 0`) | `el/layout/spacing.rs:21` |
| `.shrink()` | `flex-shrink: 1`; lowers automatic min-width to 0, preserves explicit minima | `el/layout/place.rs:156` |
| `.flex_basis(pts)` | starting main-axis size | `el/layout/spacing.rs:91` |
| `.min_w` `.min_h` `.max_w` `.max_h` | clamps | `el/layout/spacing.rs:102,140,117,108` |
| `.max_h_frac(f)` | max height as fraction of parent | `el/layout/spacing.rs:114` |

```rust
let list = col()
    .key("list")
    .grow(1.0)
    .min_w(0.0)
    .flex_basis(120.0)
    .max_w(360.0)
    .gap(space::S1)
    .children([item(0, "Overview"), item(1, "Layout"), item(2, "Styling")]);
```

Pitfalls
- If content forces a growing child past its viewport, try `.min_h(0.0)` or `.min_w(0.0)`. `.shrink()` leaves min-height alone.

## 3. Alignment and spacing

Rule: `justify_*` is the main axis, `items_*` the cross axis, `gap` goes between children, `padding` inside.

| Call | Source |
|---|---|
| `.items_start/center/end/stretch/baseline()` | `el/layout/spacing.rs:42-55` |
| `.justify_start/center/end/between/around/evenly()` | `el/layout/spacing.rs:83-157` |
| `.center()` | `el/layout/spacing.rs:33` |
| `.gap(f)` | `el/layout/spacing.rs:30` |
| `.padding(f)` `.px` `.py` `.pt` `.pb` `.pl` `.pr` | `el/layout/spacing.rs:22-27,150` |
| `.flex_wrap()` | `el/layout/spacing.rs:40` |

```rust
row()
    .key("toolbar")
    .w_full()
    .h(44.0)
    .items_center()
    .justify_between()
    .child(text("Layout basics").font(type_::TITLE).color(t.text))
    .child(text("⌘K").font(type_::LABEL).color(t.text_secondary)),
```

## 4. Paint: fill, border, radius

Rule: paint is per element; `border` draws inside the box and does not take layout room unless you ask.

| Call | Source |
|---|---|
| `.fill(Color)` `.radius(f32)` | `el/visuals/paint.rs:8,9` |
| `.border(width, color)` | `el/visuals/paint.rs:18` |
| `.border_sides([top, right, bottom, left], color)` | `el/visuals/paint.rs:349` |
| `.border_layout()` | `el/visuals/paint.rs:63` |
| `.hover_fill(Color)` | `el/visuals/interaction.rs:41` |

```rust
let sidebar = col()
    .key("sidebar")
    .w(200.0)
    .h_full()
    .px(space::S3)
    .py(space::S3)
    .gap(space::S2)
    .fill(t.card)
    .border_sides([0.0, 1.0, 0.0, 0.0], t.separator)
    .border_layout()
```

Pitfalls
- `border_sides` takes one `[f32; 4]` array in CSS order (top, right, bottom, left), not four arguments.
- Without `.border_layout()` the border overpaints content; with it, padding and children sit inside the border.
- `hover_fill` is the replacement fill while hovered (CSS `:hover` background).

## 5. Text

Rule: `text(s)` breaks only at explicit newlines by default (`el/text_spec.rs:119`). Use `.wrap()` for soft wrapping and `.font(TextStyle)` for size.

| Call | Effect | Source |
|---|---|---|
| `.font(TextStyle)` `.color(Color)` | style | `el/text.rs:125,133` |
| `.wrap()` | wrap at element width | `el/text/wrap.rs:32` |
| `.nowrap()` | break only at `\n` | `el/text/wrap.rs:78` |
| `.truncate()` | one line, end ellipsis, implies shrink | `el/text/wrap.rs:88` |
| `.max_lines(n)` | wrapped, clamped with ellipsis | `el/text/wrap.rs:359` |
| `.elide_middle()` | ellipsis in the middle (paths) | `el/text/wrap.rs:397` |
| `.font_features([(tag, v)])` | OpenType features | `el/text/spans.rs:649` |
| `.help_when_truncated(s)` | tooltip only when cut | `el/help.rs:310` |

```rust
text("1250.00")
    .font(TextStyle::new(13.0, 500.0))
    .color(t.text)
    .font_features([(*b"tnum", 1)]),
```

Style presets in `crates/rune-core/src/tok.rs:194`: `type_::BODY` (13/400), `LABEL` (12/500), `SECTION` (11.5/600), `TITLE` (13/600), `MONO_CAPTION`. `TextStyle::new(size, weight)`, then `.mono()` / `.lh(px)`.

Pitfalls
- `.wrap()` on a non-text element only logs a debug warning. Use `.flex_wrap()` for containers.
- `.max_lines(1)` enables wrapping and clamps to one line. `.truncate()` also sets shrink rules (`wrap.rs:85-92,359-370`).

## 6. Scroll and long lists

Rule: a viewport is `col().scroll(ScrollSpec::default())` with a bounded height. For many rows, put `virtual_rows` inside it.

```rust
let rows = col()
    .key("rows")
    .w_full()
    .growth(GrowthSpec::default())
    .virtual_rows(
        s.items.len(),
        36.0,
        |s: &State, i| Cow::Borrowed(s.keys[i].as_str()),
        |s: &State, i| row_view(s, i),
    );
```

| Call | Use | Source |
|---|---|---|
| `.scroll(ScrollSpec)` | vertical viewport | `el/scroll.rs:35` |
| `.virtual_rows(count, est_h, key, build)` | index-built windowed rows | `el/virtual_rows/builders.rs:102` |
| `.virtualize(est_h)` | window prebuilt keyed rows | `el/virtual_rows/builders.rs:37` |
| `ScrollSpec { stick_bottom: true }` | follow the end (logs, chat) | `el/scroll.rs:485` |

Choose: `virtual_rows` when rows are built from indices (thousands, cheap to key). `virtualize` when you already hold a `Vec<El>` of keyed rows (dozens to a few hundred).

Pitfalls
- `.grow(1.0)` starts at zero basis (`rune-layout/src/style/setters.rs:254`). Under `.max_h_frac(..)` alone, prefer `.shrink()` to start at content height.

```rust
let fixed = col()
    .key("fixed")
    .max_h_frac(0.4)
    .child(
        col()
            .key("list-b")
            .shrink()
            .scroll(ScrollSpec::default())
            .children(lines(30, t.text)),
    );
```

- A key closure that allocates per call is slow at scale: precompute `Vec<String>` keys and return `Cow::Borrowed`.
- Derive the closure key from a stable id, never the index, when rows can be reordered or filtered.

## 7. Keys

Rule: siblings that can appear, disappear or reorder need `.key(..)`. Keys carry identity (state, hover, focus, animations) between frames.

```rust
text(item.title.clone())
    .key(format!("item-{}", item.id))
    .font(type_::BODY)
    .color(t.text)
```

- Duplicate sibling keys: the later ones are renamed `key#dup1`, `key#dup2` and a warning names both call sites once (`crates/rune-el/src/el.rs:685`).
- Inserting or removing ahead of unkeyed siblings in debug builds warns `unkeyed sibling shift under ... give dynamic siblings .key(...)` (`crates/rune-runtime/src/runtime/commit/apply/unkeyed.rs:113`).
- Key landmarks (`"sidebar"`, `"list"`, `"detail"`) for readable devtools output.
- Use ids, not indices, as key source whenever the list can change.

## 8. Tokens

Rule: pull colors, spacing, radii and text styles from `rune::tok` so the UI follows light and dark.

```rust
let dark = cx.system_dark();
let t = tok::theme(dark);
let accent = tok::accent(0, dark);
```

| Token | Values | Source |
|---|---|---|
| `tok::theme(dark)` | `Theme` struct of colors | `crates/rune-core/src/tok.rs:229` |
| `tok::accent(i, dark)` | indexed accent color | `crates/rune-core/src/tok.rs:273` |
| `space::S1 S2 S3 S6` | 4, 8, 12, 24 | `tok.rs:17` |
| `radius::SM MD LG` | 6, 8, 12 | `tok.rs:24` |
| `type_::*` | text presets, see section 5 | `tok.rs:194` |

`Color` has `.alpha(f)` and `.brightness(f)`: `accent.alpha(0.18)` is a good selected-row tint. Themed apps (rune-kit, opencode theme) replace these with their own palette; see topic 05.

## 9. Overlays and tooltips

Rule: out-of-flow elements are positioned against the parent's padding box and take no layout room.

| Call | Use | Source |
|---|---|---|
| `.absolute(left, top)` | fixed offset | `el/layout/place.rs:388` |
| `.pin(l, t, r, b)` (`Option<f32>`) | pinned edges; both opposite edges stretch | `el/layout/place.rs:409` |
| `.paint_order(i16)` | z-order among siblings | `api-index.md:779` |
| `.raise()` | paint and hit-test above everything | `el/motion.rs:362` |
| `.anchored(key, side, align, gap)` | float next to a keyed element | `el/anchor.rs:107` (not compile-checked here) |
| `.help(text)` | hover tooltip after the system delay | `el/help.rs:289` |
| `.help_above()` `.help_keys(["Ctrl", "K"])` | tooltip placement and keycaps | `el/help.rs:420,384` |

```rust
let avatar = el()
    .key("avatar")
    .size(40.0, 40.0)
    .radius(20.0)
    .fill(accent)
    .child(
        el()
            .key("online-dot")
            .absolute(28.0, 28.0)
            .size(10.0, 10.0)
            .radius(5.0)
            .fill(t.knob)
            .border(2.0, t.card)
            .paint_order(1),
    );
```

## 10. Three-pane app layout

Rule: root column = (row of panes, `grow` + `min_h(0)`) + bottom bar. Fixed panes get `.w(..)`, the middle pane `.grow(1.0).min_w(0.0)`.

Full program: `code/examples/02-layout-and-styling_app.rs`. Skeleton:

```rust
let panes = row()
    .key("panes")
    .w_full()
    .grow(1.0)
    .min_h(0.0)
    .child(sidebar)
    .child(list_pane)
    .child(detail);
```

Why it works
- Side panes have a fixed `w`, so only the middle pane absorbs window resizing.
- `min_w(0.0)` on the middle pane lets truncating text shrink instead of pushing the detail pane off-screen.
- `grow(1.0).min_h(0.0)` on the panes row reserves exactly 24 pt for the bar; the scroll viewport inside gets a bounded height.
- Panes use `h_full()` so backgrounds and borders stretch the full row height.

## Common mistakes

| Mistake | Symptom | Fix |
|---|---|---|
| `border_sides(0.0, 1.0, 0.0, 0.0, c)` | compile error | pass `[0.0, 1.0, 0.0, 0.0]` (top, right, bottom, left) |
| `.font_size(14.0)` | no such method | `.font(TextStyle::new(14.0, 400.0))` or a `type_::` preset |
| Scroll list `.grow(1.0)` in a column with only `max_h_frac` | list can collapse | `.shrink()` on the list |
| Scroll viewport without `.min_h(0.0)` in a growing column | content overflows, no scrolling | add `.grow(1.0).min_h(0.0)` |
| Middle pane without `.min_w(0.0)` | long text pushes the right pane out | `.grow(1.0).min_w(0.0)` |
| Border without `.border_layout()` | border covers padding or content | add `.border_layout()` |
| Unkeyed dynamic siblings | "unkeyed sibling shift" warning, hover/focus jumps | `.key(format!("item-{id}"))` |
| Index as key in a filterable list | state sticks to wrong row | key by stable id |
| `.wrap()` on a container | debug warning, no effect | `.flex_wrap()` |
| Numbers jitter as they change | columns misalign | `.font_features([(*b"tnum", 1)])` |
| Calling a builder and dropping the result | style ignored | chain or rebind |
| `virtual_rows` build closure borrows locals | `E0373` closure may outlive | `move` closure; `Theme` and `Color` are `Copy` |

## Checklist

- Root is `w_full().h_full()` with a background fill from `tok::theme`.
- Fixed panes have `.w(..)`; the flexible pane has `.grow(1.0).min_w(0.0)`.
- Every scroll viewport has a bounded height (`grow` + `min_h(0.0)`, or `shrink` under a `max_h*`).
- Long lists use `virtual_rows` with precomputed stable keys.
- Dynamic siblings are keyed by id; landmark containers keyed by name.
- Text uses `TextStyle` presets; numbers use `tnum`; paths use `elide_middle`; one-liners use `truncate`.
- Spacing and radii come from `tok::space` / `tok::radius`.
- Borders on one side use `border_sides([t, r, b, l], c)` plus `border_layout()`.
- Overlays are `absolute` / `pin` / `anchored` with `paint_order` or `raise`.
- Run in debug once and read stderr for key and wrap warnings.
