# Open Review: design system

**Dark only.** There is no light mode and there won't be one: the window, title bar, menus and tooltips stay dark whatever the system is set to. Don't add light values or read the system's setting. The app is built on Rune and `rune-kit`, and it reuses OpenCode Desktop's tokens so it feels like the same family.

## 0. Taste rules (read first)

| Rule | In practice |
| --- | --- |
| Minimal, but not bare | Every feature stays in. Each one shows as a glyph, a number or a position, not a sentence. |
| One focus point per pane | Each pane has one strong selected row. Everything else stays quiet. |
| Words only when needed | 1–2 words that say exactly what happens (see §10). No taglines, helper paragraphs or emoji. |
| Motion only as feedback | Only live indicators loop. Nothing blinks. |
| Flair budget: 3 places, max | ① live pulse on running indicators · ② one highlight on a jump to a file or symbol. |

**Banned ("vibe coded" tells):** purple-blue gradients · glassmorphism or blur panels · cards with radius > 8 px · drop shadows on anything that isn't floating · sparkle/AI icons · emoji · centered hero empty states with paragraphs · colored icon tiles · ALL-CAPS labels with wide tracking · more than one accent hue · spinners that last longer than 300 ms (show skeleton rows instead).

## 1. Principles

1. **Track progress, not just content.** Marking files viewed (`v`) dims and folds them, so what's left stands out and a large review is finishable. A viewed file is reset when its content changes ([GitHub: Mark files as viewed](https://github.blog/news-insights/product-news/mark-files-as-viewed/)).
2. **Navigation recedes, content leads.** The sidebar sits a few steps darker than the diff. Use fewer separators, softer borders and fewer icons ([Linear: A calmer interface](https://linear.app/now/behind-the-latest-design-refresh)).
3. **Never rely on color alone.** Every add/delete/status carries a shape too: a `+`/`−` gutter glyph, a 3 pt bar, a status glyph ([WCAG 1.4.1 Use of Color](https://www.w3.org/WAI/WCAG22/Understanding/use-of-color.html)). See §3.3 for the planned blue/orange palette ([GitHub colorblind themes](https://github.blog/changelog/2022-04-19-protanopia-deuteranopia-colorblind-themes-beta/)).
4. **Two tint levels, dark and calm.** Use a faint line wash plus a stronger word-level highlight, so the eye lands on what changed inside the line. delta's dark defaults (`#002800`/`#006000`, `#3f0001`/`#901011`) set the pattern ([delta color.rs](https://github.com/dandavison/delta/blob/main/src/color.rs)). Highlight changed words, not just changed lines ([difftastic](https://difftastic.wilfred.me.uk/introduction.html)).
5. **Keyboard first: file → hunk → viewed.** Next/prev difference, next/prev file, and a unified ↔ split toggle are the core loop ([JetBrains Diff Viewer](https://www.jetbrains.com/help/idea/differences-viewer.html), [Zed Git](https://zed.dev/docs/git)).

## 2. Rune base

| Piece | Use |
| --- | --- |
| Kit | `rune_theme_opencode::kit(true).clone()` (Rune `themes/opencode`). This is OpenCode Desktop's v2 palette, type, radii and motion. |
| Fonts | `rune_theme_opencode::FONTS` + `FAMILIES` = Inter, IBM Plex Mono |
| App-only tokens | `theme::Tokens`, built by `theme::tokens()` and passed alongside the Kit. Holds pane fills, row selection, status and live colors. |
| Diff pane | `rune_kit::DiffView` + `DiffLook::from_kit(&kit)` with the setters in §3.4 |
| Components | `SegmentedControl`, `DiffView`, `Markdown`, `AnsiLog`; app-built panes, rows, badges, key chips and icon buttons. Activity and Changes use `virtual_rows`. |
| Motion | `tok::motion` presets (`SNAP`, `SETTLE`), live opacity cycle and Activity growth stack |

**Kit fields: keep vs override**

| Keep as-is | Override |
| --- | --- |
| `c.bg_base` `#161616`, `layer_01..04`, `text_base` `#FAFAFA`, `text_muted` `#AEAEAE`, `border_*`, `border_focus` `#A2BCFF`, `bg_accent` `#3B5CF6`, `hover` `#FFFFFF0F`, other `ty` styles, `radius` (2/4/6/8/10), `motion`, `glyph` | `c.text_faint` → `text3` · `ty.small` → `ty.text_xsmall` · `ty.small_medium` → `ty.text_xsmall_medium`. `DiffLook` sets its own faint text and count colors (§3.4). |

## 3. Color

### 3.1 Surfaces, text, accent (`Tokens` + Kit)

| Token | Color | Notes |
| --- | --- | --- |
| `pane.nav` (sessions) | `#111111` | darkest = recedes |
| `pane.list` (turns + files) | `#141414` | |
| `pane.diff` = `c.bg_base` | `#161616` | the work area |
| `raised` (toolbar control, popover) = `layer_01` | `#242424` | |
| `hover` = `c.hover` | `#FFFFFF0F` | |
| `row.selected` (current Changes row) | `#1B213D` + 2 px bar `#7698FD` | solid fill; selected controls can use the fill without the bar |
| `row.selected.idle` (quiet selection in menus) | `#FFFFFF0F`, bar `#999999` | `hover` fill, `text3` bar |
| `border` | `#FFFFFF14` | 1 px dividers and outlines |
| `text.primary` / `secondary` / `tertiary` | `#FAFAFA` / `#AEAEAE` / `#999999` | `text` / `text2` / `text3`; Diff has its own faint ink |
| `accent` (glyphs, bars) | `#7698FD` | the only accent hue |
| `accent.fill` (+ white text, 5.2:1) | `#3B5CF6` | primary button |
| Focus ring (symbol rows, separators) | `#7698FD`, 2 px inset | `accent`, offset −2 px, keyboard focus only |
| `live` (running dot) | `#7698FD` | §8 pulse |
| `gap` (folded unchanged lines) | `#181D2A` | gap bars; matches `diff_look`'s gap |
| `added_bg` / `deleted_bg` | `#16261C` / `#2F1C1C` | new and old signatures use the same line tints as the diff |

### 3.2 Status (file rows, counts)

| Status | Glyph (shape carries meaning) | Color |
| --- | --- | --- |
| Added | `+` in 12 px glyph slot | `#6BD586` |
| Modified | `●` 6 px dot | `#F2CF76` |
| Deleted | `−` in 12 px glyph slot | `#F17471` |

Counts are `+12` and `−3`, mono with tabular figures, in add/del colors. A zero count is hidden, not shown as `+0`.

### 3.3 Color-blind palette (planned)

Swaps green for blue and red for orange in §3.2 and §3.4. The glyphs stay. Add line `#1C213A`, gutter `#202850`, word `#3E4E84`, bar `#7698FD` · del line `#34231A`, gutter `#462A1C`, word `#79452A`, bar `#FF8648`.

### 3.4 Diff → `DiffLook` setters

| `DiffLook` field (setter) | Color |
| --- | --- |
| `bg` | `#161616` |
| `text` | `#FAFAFA` |
| `muted` | `#AEAEAE` |
| `faint` (context line numbers, `@@`) | `#8A8A8A` |
| `border` | `#FFFFFF14` |
| `header(bg)` | `#1D1D1D` |
| `hover` | `#FFFFFF0A` |
| `added(line, gutter, word)` | `#16261C`, `#173221`, `#29643C` |
| `added_bar` / `added_number` / `added_count` | `#6BD586` / `#8CCB9C` / `#6BD586` |
| `removed(line, gutter, word)` | `#2F1C1C`, `#402021`, `#6A292C` |
| `removed_bar` / `removed_number` / `removed_count` | `#F17471` / `#E39A98` / `#F17471` |
| `gap(bg)` (hunk header, folded rows) | `#181D2A` |
| `separator(bg)` | `#222222` |
| `empty(bg)` (split placeholder) | `#1C1C1C` |
| `selected(line, gutter)` (selected lines, and the line a symbol jump landed on) | `#1D233E`, `#212B59` |
| `selection` | `#3B5CF659` |
| `accent(bg, icon)` | `#3B5CF6`, `#FFFFFF` |
| `code_font` | inherited from `DiffLook::from_kit` |

**Contrast (WCAG ratios, computed):**
- Primary text: 15.2:1 on add line, 15.4:1 on del line, 6.8:1 on add word, 10.2:1 on del word.
- Line numbers on tinted gutters: 7.4:1 (add) and 6.5:1 (del).
- `faint`: 4.9:1 on the hunk row.
- Some syntax colors drop below 4.5:1 on word fills (for example, OpenCode's `#707070` operator scores 1.4:1). `DiffView` already runs every span through `legible(.., floor = 4.5)`, so keep word fills dark enough that the fix-up stays small.
- Add vs delete differ only slightly in brightness, so color alone fails 1.4.1. The `+`/`−` gutter glyph and the 3 pt bar are what make them distinguishable.

## 4. Typography (Inter via Kit, IBM Plex Mono for code)

| Use | Style | Color |
| --- | --- | --- |
| Pane title ("Activity", "Changes") | `ty.text_xsmall_medium` 12 / 500, sentence case | tertiary |
| Pane total beside the title ("61 steps", "60 files") | `ty.text_xsmall` 12 / 400, tabular figures | tertiary |
| Row text (session, turn, file name) | `ty.ui` 13 / 440, lh 20 | primary. Selected → `ty.ui_medium` 530 |
| Directory part of a path | `ty.text_xsmall` 12 / 400 | tertiary |
| Metadata (time, turn #, project path) | `ty.text_xsmall` 12 / 400 | tertiary |
| Badges ("Binary", "Truncated") | 12 / 500, 1 px border, radius 4 | secondary |
| Counts, line numbers | mono 12 / 400, `.features("'tnum' 1")` | status / faint |
| Code | mono 13 / 440, lh 20 | syntax |
| Hunk header | mono 12 / 400 | `@@ … @@` faint, function name muted |
| Symbol row: line number · kind · name | `ty.mono` 12 / 400, line height 16 | number and kind tertiary (primary on hover; a removal's number `deleted`) · name primary |
| Symbol row: `Body` / `Added` · second line (`Signature changed`, `Removed`, `Old`) · diff header symbol note | `ty.text_xsmall` 12 / 400, line height 16 | `Body` secondary, `Added` `added` · `Signature changed` secondary, `Removed` `deleted`, `Old` tertiary · tertiary |
| Map file name / directory | `ty.ui_medium` 13 / 530 · `ty.text_xsmall` 12 / 400 | primary · tertiary |
| Map symbol name / owner · old and new signatures | `ty.mono` 12 / 400 | name primary (tertiary if removed), owner tertiary · old signature `deleted`, new signature `added` |
| Map folder, file tallies, card summary rows and footer tallies | `ty.text_xsmall` 12 / 400; line counts use mono with tabular figures | tertiary; line counts use status colors |

Use OpenCode's Inter and IBM Plex Mono. Reserve 15 / 600 for the current action or result.

## 5. Spacing and sizing (4 px grid, `tok::space` S1 = 4 … S6 = 24)

| Item | Value |
| --- | --- |
| Activity + Changes sidebar | Open by default, 300 px wide and at least 240 px. Width is remembered between launches. Minimum heights 160 and 120 px. |
| Diff pane | Takes the remaining width, reserving 480 px when setting the Activity + Changes width. Takes the whole width when the sidebar is hidden. |
| Review header | 72 high. Project, session and turn menus above status, time and phase totals. |
| Diff toolbar / hint bar | 36 / 24 |
| Project, session and turn menu rows / file row | 28 / 26 |
| Symbol row (outline) | 24, or 40 with a second line. Line number right-aligned to x = 56 (four digits reserved, 7.2 px each; more digits widen the gutter for the whole file), kind at x = 64, name at x = 108, trailing word ending at x = 284 (48 wide). First line at y = 4, second at y = 21, both 16 high. Guide at x = 16. |
| Files header | 36 px high, 12 px side padding. Symbols 24 × 24 px, radius 6, glyph 14 px. |
| Map beside the diff (Both) | Map at least 320 px, diff at least 480 px, 12 px separator between them. The Map starts with 60% of the room above both minimums (462 px at the default 1360 px window). Below 812 px they stack, Map on top, each at least 160 px high. |
| Map card | 272 px wide, radius 8, 1 px border. Header 34 px, symbol rows 24 px with a 12 px glyph slot, signature lines 18 px each. |
| Map tabs / folder list row / footer | 32 / 28 / 28 px |
| Map overview tile | 136–360 px wide by the square root of its changed lines, then stretched so full rows end flush. 52 px high, 72 from 60 lines, 92 from 300. Radius 6, 6 px gaps. |
| Diff line / hunk header | 20 / 24 |
| Shared list row inset | 8 px right padding, 8 px gaps, 2 px selection bar at x = 0 |
| Gutter | `DiffView` auto (min 3 digits + 2 ch), 3 pt change bar, 1 ch `+`/`−` column |
| Radii | rows 4, segmented 6, popovers 8 (nothing larger) |
| Borders | 1 px. Focus ring 2 px |

## 6. Components

| Component | Spec |
| --- | --- |
| **Project and Session menus** | In the review header. Projects are ordered by their first session in OpenCode's list. The Session menu lists sessions in the selected project in the same order as OpenCode. |
| **Sidebar button** | Left of the Project menu. Shows or hides Activity, Changes and the divider beside the review area (`b` does the same). Switching to Diff shows the sidebar again. |
| **Turn row** | In the Turn menu, newest first: `#3` (mono tertiary) + first line of the prompt + relative time at right. **Range:** every selected row has quiet fill and a full-height 2 px `text3` rail, joining the rows. Shift+click or Shift+↑/↓ extends the range. |
| **Uncommitted changes source** | Above the turns in the Turn menu when available: branch glyph + "Uncommitted". Same row style. |
| **Files header** | Left to right: "Changes" for a snapshot or "Saved edits" for recorded patches · total ("60 files", or just the number after "Saved edits"), help "12 of 60 viewed" · `+N −N` totals · spacer · Symbols toggle at the 12 px inset. No progress fraction or meter: viewed files dim in the list. Selecting an edit highlights it and shows "All changes" to return, with no total (the toolbar counts its patches). |
| **Symbols toggle** | Icon only in the 300 px Files header: 24 × 24 px, radius 6, glyph 14 px. Off: no fill or border, `text2` glyph, `hover` fill on hover. On: `row.selected` fill, 1 px accent border, accent glyph. Set `checked` to match the state; accessible label "Symbols". Help: "Show 84 changed functions and types  ⇧M" / "Hide 84 changed functions and types  ⇧M"; omit the number at zero. Add "N API risks" as a second row when there are any ("1 API risk" for one). |
| **File row** | 26 px. [status glyph centred at x = 16] `name` at x = 32, primary (medium while current) + `dir/` tertiary (the directory truncates first, from the middle) · **API risk** tag when the file removes or re-signs public API (nothing for other public changes) · `+N −M` ending at x = 284. No checkbox: rows stay one tap target. Rest on `list`: hover brightens the directory to primary, no fill. Current file (no symbol selected): `row.selected` + 2×16 accent rail at x = 0. While one of its symbols is selected it has no fill and no rail, only the medium name. Viewed (`v`): name drops to secondary and the file folds in the diff. |
| **Symbol outline** (`⇧ M`, or the Files header's Symbols toggle) | Changes becomes an outline: every file row stays, in the same order with the same counts, and its changed symbols follow it in diff order (top to bottom as the diff shows them, old and new side together). A 1 px `border` guide runs at x = 16 from under the file's status glyph (y = 20) down its symbols and turns right 6 px at y = 12 on the last one; the selection fill hides it. Files with no symbols stay as plain rows, so the review order holds. No group headers, no tallies. Off: just the file rows. Jumping keeps the target in view: the pane scrolls the file row, then the symbol row, into view (`Tx::scroll_into_view_in("files", …)`). |
| **Symbol row** | 24 px, radius 4, one line: `line · kind · name`, all mono 12 (§4). No `New`: new-side lines are implicit. Name middle-elides to x = 284, or x = 236 with a trailing word. Trailing word (12 / 400, baseline-aligned with the name): `Body` (secondary) for a body change; `Added` (`added`) in a mixed file; nothing in an added file, where the file's `+` already says it. **40 px** when the row needs a second line (y = 21, x = 64): `Signature changed` (secondary) or `Removed` (`deleted`). Only removals point at old lines: the number turns `deleted` and a quiet `Old` (12 / 400 tertiary) sits under it, right-aligned to the same edge. Removed or re-signed public API adds the **API risk** tag at the right of the second line. States: rest transparent on `list` · hover (pointer only) brightens number and kind to primary, keeps a removal's red, no fill · selected (the current target: `target` is this file and line and you haven't scrolled away) `row.selected` + 2×16 accent rail at x = 0, centred · keyboard focus 2 px inset accent ring (`focus_ring(2, −2, accent)`, radius 4), no fill. Focusable button: click, Space or Return jumps (`press_on_return`), unfolding a folded file. Hover help: the declaration, or two rows `Before  …` / `After  …` for a new signature (Rune's tooltip, under the row, kept inside the window). Accessible label: `src/net/backoff.rs, new line 17, fn Backoff::next, Signature changed, API risk` (always the side, `Added` and `Body changed` in full). |
| **API risk tag** | No box: ⚠ `WARNING` icon 12 + 4 gap + "API risk" 12 / 500 (line height 16), both `deleted` (`#F17471`). Shape and words carry it, not color alone. Before the counts on a file row; at the right of a symbol's second line. Help: "Callers of this public API may break" on symbols, "N changes may break callers" on files. |
| **Diff toolbar** | "Back to Map" or "Back to API review" after a jump from the Map alone · ‹ File 1 of 5 › (‹ Patch 1 of 5 › for saved edits) · spacer · `SegmentedControl` [Inline \| Side by side] · `SegmentedControl` [Diff \| Map \| Both]. Height 36. One toolbar spans both halves of Both. Hide Inline / Side by side in Map, and when the toolbar is under 480 px wide, 620 with the Back button (`s` still works). "File N" is the current file: where navigation last put you while it's on screen, else the file at the top. No global whole-file switch: context is per file. |
| **Toggle button** | 24 px, radius 6, `small_medium` words. Off: `raised` fill, `border`, primary words. On: `row.selected` fill, 1 px accent border, accent words. Set `checked`. Use for views that stay on (Agent reply); never for one-off actions. |
| **File header** | 28 px `raised`: fold chevron · status glyph · path, then while a symbol jump's line is current in this file `:17 · Backoff::next` (`old :12 · name` for an old-side line; 12 / 400 tertiary, tabular line; the name elides first, the line stays) · counts · "Truncated" tag · "Unclear author" tag (secondary text, `border` outline) when something else may have changed the file · at the right the context button. A file jump frames the header in `accent` (4 px, 8 px at left) and fills the space after the path. Text stays on `raised`. A 5 px accent rail runs down the file beside the 3 px change bars. A repeat click restarts the highlight. Symbol jumps frame the symbol instead (Symbol frame). |
| **Context button** | Ghost button in the file header: 24 px, radius 6, padding 8, expand glyph 14 px + `small_medium` words, both `text2`; `hover` fill. **Show full file** while any unchanged lines are folded (tooltip "Show N unchanged lines  f"); **Changes only** (collapse glyph) once they're all open. Absent when there's nothing to fold (small, new or deleted files), when OpenCode sent only part of the file, and while the file is folded. `f` does the same for the current file. |
| **Gap bar** | A folded range of unchanged lines: 32 px, `gap` fill (`#181D2A`), `hover` on hover, pointer cursor. The whole bar is one button: expand glyph 14 px `text2` · "Show N unchanged lines" `small_medium` `text2` · the next hunk's header `small` `text3`. Opens the whole range in place; the reader's row stays put. Ranges without the file's full text keep Rune's plain "N unchanged lines" count with no button. |
| **Activity details** | A selected step uses the file view. Agent reply in the Activity header opens the latest assistant message as selectable Markdown. Grouped reads and searches use the file toolbar’s arrow positions. Commands show the input above the output and a status badge with the exit code when available. Back to changes restores the diff. In Both they take the diff's half and the Map stays; in Map they cover it. |
| **Time and change bars** | Each stage shows its share of elapsed time. Under each file’s counts, a 32 × 3 px track shows additions followed by deletions, scaled to the most changed file in the list. |
| **Resize separator** | 12 px hit area, centered 1 px `border` rule and a 32 × 3 px `text3` grip (rotated for a vertical separator). `hover` fill and axis-matched resize cursor. Drag between Activity and Changes to resize heights; between Changes and diff, or Map and diff, to resize widths (heights when Map and diff stack). `Esc` restores the size before the drag. "Resize Changes and diff" and "Resize Map and diff" take keyboard focus with a 2 px ring and move 24 px per arrow key. |
| **Hunk header** | `gap` bg, full width, 24 tall: `@@ −12,7 +12,9 @@` faint + function context muted. Clicking expands the hidden lines (`FoldRow::Summary`). |
| **Diff line (unified)** | old # · new # · `+`/`−`/space · code. 3 pt bar at the left edge on changed lines. |
| **Diff line (split)** | old # · code ‖ new # · code. 1 px center `border`. The side with no line shows `empty`. |
| **Symbol frame** (symbol jump, from the Map or the outline) | One `accent` box around the whole symbol in the diff, from its declaration to the end of its body: 3 px, 6 px at left, beside the 3 px change bars, as wide as the pane. The declaration row gets a 35% `accent` wash. Lines removed inside it and folds are in the box; side by side, it spans both sides. When only part of the file is there (saved edits, truncated patches), it frames the declaration line. It fades (§8) and the marked line stays. |
| **Marked line** (symbol jump) | `DiffView::marked_line` on the exact file, side and line a symbol row jumped to: `selected(line, gutter)` fill (`#1D233E` / `#212B59`), and an accent bar on a context line (changed lines keep their `+`/`−` bar and glyph). Only one side is marked in split view. Clears with the selection when you scroll the line away or navigate elsewhere. |
| **Keyboard hint bar** | 24 px, `pane.nav` bg, bottom of window. A key chip + short label: `j k` File · `n p` Hunk · `v` Mark viewed · `s` Side by side (Inline when split) · `m` Map · `⇧ M` Symbols · `f` Full file (Changes only when the current file is open). In Map, show only `m` Diff · `\` Both · `⇧ A` API review · `⇧ M` Symbols, and `Esc` All files while a file is focused. In Both, show the diff's hints with `m` Diff · `\` Map only in place of `m` Map · `⇧ M` Symbols, so the bar still fits at 960 px; in activity details, show `Esc` Back and `j k` Result when there are multiple results. Then `o` Output if there is a command · `t` Turns · `, .` Width, and `?` All keys at the right (Hide keys while open). |

### Map

| Piece | Spec |
| --- | --- |
| **View** | Map shows the same changes as Diff. Three views: **Diff**, **Map**, and **Both**, the Map beside the file view. Diff is what opens first. `m` opens the Map the way you last had it (alone or in Both) and goes back to Diff; `\` switches between Both and Map alone. None of this is remembered between launches. In Map, any jump to a file, hunk or symbol returns to Diff at that exact place; after a file or symbol, "Back to Map" or `Esc` returns to the tab and row you left. In Both, the Map stays. Jumps are Changes rows, `j` / `k`, `n` / `p`, and card headers and symbol rows. |
| **Tabs** | Above the Map: **Links** · **API review**. Above 12 files with changed symbols: **Overview** · **Folders** · **API review**, starting on Overview. Above 12 files of which 12 or fewer have symbols, **Links** · **Overview** · **API review**. "API review" carries its count when there is one. |
| **Both** | Map on the left, file view on the right (Map on top when stacked, §5): find on one side, read on the other. They share one place. Picking a card, symbol or list row scrolls the diff to it. Going somewhere in the diff (Changes, `j` / `k`, `n` / `p`, a symbol) pans the Map just enough to show that card, or draws that file if a focused canvas doesn't have it. Scrolling the diff only moves the highlight; the Map never moves under you. Live refreshes don't move it either. |
| **Current place** | The file you're reading has `row.selected` fill and the 2×16 accent rail on its card header, overview tile or folder list row. After a jump to a symbol, that symbol's row takes them instead. Same rule as Changes, so both panes always point at the same thing. None while activity details are open. |
| **Canvas** | For up to 12 files with changed symbols: pan and zoom the file cards. Put files that use a changed symbol left of the file that defines it where links allow. The same changes give the same layout. Cards with no links wrap below in a 3-column grid. Map alone fits every card, down to 40%. In Both, fitting stops at 70% so names stay readable (two columns at the default size): it shows the current file, or the left edge if that file has no card, and you pan for the rest. Changing the Map's size fits the cards again. |
| **File card** | 272 px wide, radius 8, `pane.list` fill, 1 px `border`, no shadow. The 34 px header has the status glyph, file name + directory, and `+N −N` counts; press it to go to the file in the diff. Under it, a 22 px line says what happened to the file ("1 signature changed, 2 added", "New file, 2 symbols", "File removed"), then 20 px rows for links to other files that are new or gone: `+` "Now uses X" / "Now used by X", `−` "No longer uses X" / "No longer used by X". Up to 3, then "N more links"; a focused card names all. Press one to go to the use, on the old side if it's gone. A removed file has a dashed 1 px `deleted` border, a `deleted_bg` header and its name struck through. |
| **Symbol row** | 24 px, mono 12: 12 px glyph slot, then name with its owner in tertiary. `+` in `added` means added; `−` in `deleted` means removed (name tertiary); a 6 px filled `modified` dot means signature changed; a 6 px hollow `text3` ring means body changed. A breaking change adds the 12 px `WARNING` glyph in `deleted` at the right. A signature change adds two 18 px lines: old on `deleted_bg`, new on `added_bg`. Cut the shared start to `…` so the changed part shows. Press a symbol to show its details; in Both the diff goes to its exact line and side too. In Map alone, press it again (or **Show in diff**) to open the diff there. The picked row has `row.selected` fill and the accent rail, and always shows even if its card would fold it. |
| **Card summary** | Up to 6 symbol rows, in this order: signature, removed, added, body. Fold test functions into one "N tests" row. If symbols are left out, add an "N more" row that focuses the file. |
| **Links** | From the file using a changed symbol to the file defining it. Already there: 1 px `text3` at 45% opacity. New use: 1.5 px solid `added`. Dropped use: 1.5 px dashed `deleted`. Above 24 links, draw one line per pair of cards. Status colors keep their meaning; selection uses the one accent. |
| **Overview** | Every changed file once, saved edits added up, including docs, config and binaries. Folders with the most changed lines first, then their largest files. Tiles: status glyph, name, `+N −N`, what happened (from 72 px high), and a 2 px added/removed share at the bottom. `added_bg` for new, `deleted_bg` with a dashed border and struck name for removed, `raised` otherwise; `WARNING` for API risk; viewed names dim. Rows of tiles, not a packed treemap, so names stay readable and only rows near the view are built. Press a tile to focus the file (in Both the diff goes there too); one with no symbols opens in the diff. Arrow keys move between tiles. |
| **API review** | Every public symbol that was removed or re-signed, grouped by file in diff order. A row has the glyph, name, change in words and line ("old :8" on the old side), then the old signature on `deleted_bg` over the new on `added_bg`, wrapped, with the differing words on `deleted_word` / `added_word`. Header: "2 removed, 1 signature changed", "Callers may break" (callers aren't checked), and "1 file partly read" when a patch was cut short. Press a row to go to its exact line and side. In Both the list stays put while you work down it. |
| **Folder list** | The Folders tab: a list grouped by folder with no canvas or lines. Show the files with Map cards: 28 px row with status glyph, name, API risk tag when needed, changed symbol count, linked file count, and `+N −N` counts. Press a row to focus that file; in Both the diff goes there too. Under 560 px wide, the API risk tag keeps only its icon and the symbol count goes, so names stay whole. |
| **Focused file** | Show its card with all its rows plus the cards it links to, on the canvas. "All files" (`‹`) left of the tabs or `Esc` returns to the tab you left; `Esc` from there returns to Diff. |
| **Symbol details** | Under the canvas, above the footer: 248 px high, at most half the pane, `pane.list` fill, 1 px top `border`; the list scrolls. A 36 px header has the name (mono), the change in words, the API risk tag, "Show in diff" (Map alone) and close. Then the first paragraph of its doc comment, its signature, and three lists with counts: **Used by**, **Uses**, **Tests**. Side by side from 560 px wide, else stacked. Rows are 24 px: `+` new use, `−` dropped use, no glyph for one that was there before; "Not changed" for unchanged code in the patch. An empty list says "None found". Ambiguous matches show "Unclear: name isn't unique", or "3, maybe more". A patch row goes to the line of the use and shows that symbol's details; tests and unchanged functions keep the current details. "Local :line" toggles a selectable preview of the current checkout path and source line in place. Closes with `Esc`, or by going to another file or hunk. |
| **Picked links** | While details are open, the picked symbol's links keep full strength and join its row; the rest drop to 15% opacity. |
| **Footer** | 28 px, 1 px top `border`. Tallies read "3 signatures", "12 added", "2 removed", "9 bodies". At the right, "N other files" counts changed files with no readable symbols; hover help lists them. |

Graph links come from the selected patches. Symbol details also look for callers, callees, and tests in tracked files in the current local Git checkout. Local results can reflect later edits when reviewing an older turn; they never add graph edges or use historical diff coordinates. The scan prioritizes test files and limits time, file size, and total data read. Ambiguous links may be omitted. Without a local Git checkout, only patches are searched. Links stay within one language: Rust, TypeScript/JavaScript, Python or Go. Symbols also read Swift and Kotlin.

## 7. States (copy ≤ 8 words; at most one button)

| State | Where | Shows |
| --- | --- | --- |
| Not connected | whole window when there are no sessions to show | Plug glyph · "Looking for OpenCode", "OpenCode not running" or "Can't reach OpenCode" · "Checking every 2s" · raw detail when available · a toolbar-high strip at the top moves the window |
| Loading sessions | whole window until the first session list arrives | Plug glyph · "Loading sessions" |
| Connection lost | strip above the hint bar, content stays | "OpenCode not running, checking every 2s" (or "Can't reach OpenCode, …", reason in help); `r` tries at once; anything not yet loaded reads "Waiting for OpenCode"; a timeline held from the previous turn stays, under "Earlier timeline, waiting for OpenCode"; a turn that was running reads "Last seen running" and nothing ticks or pulses |
| Refresh failed | header and Activity, timeline stays | "Out of date" · "Refresh failed, may be out of date" · button "Retry" |
| Loading | the affected pane | "Loading turns", "Loading activity" or "Loading changes"; keep the last timeline on screen when loading another for the same session |
| No sessions | review area | "No sessions yet" |
| Empty session | Turn menu and Activity | "No turns yet" |
| No changes | files pane | "No uncommitted changes", "No recorded changes in this turn" or "No recorded changes in these turns" |
| No session selected | files pane | "Select a session" |
| Error | the affected pane | "Couldn't load changes", "Couldn't load activity", "Couldn't load turns" or "Couldn't load sessions" · button "Retry" · up to 2 lines of mono tertiary detail. Turns that never loaded also say so, with Retry, in the header, Activity and Changes |
| Large diff (truncated) | diff file header | "Truncated" badge · help "OpenCode sent part of this file" |
| No symbols (outline on) | top of the Changes list | "No changed functions or types found", 12 / 400 tertiary, 20 px row, text at x = 8. Only when there are changed files but none have symbols; a file with none just has no rows under it, and files in languages it can't read need no note |
| Partial patch (outline on) | first row under a truncated file with symbols, above its symbols | "From the part OpenCode sent", 12 / 400 tertiary, 20 px, at x = 32; the guide runs through it |
| No symbols (Map) | Map pane, below the toolbar | "No changed functions or types found" |
| Partial patch (Map) | Map card or folder list row | Symbols and the links its lines show, with no note |
| No API changes | API review tab | "No public API changes found", and "1 file partly read" under it when a patch was cut short |
| Large Map | Map pane | Overview first; press a file to open its focused canvas |
| Focused Map | Map pane | Focused card with all rows and the cards it links to; `‹` All files left of the tabs |
| Binary | diff pane | `◆ Binary file · 24 KB → 31 KB` |
| Renamed, no content change | diff pane | `old/path → new/path · 100% similar` |

## 8. Motion (Rune `tok::motion`)

| What | Preset | Reduced motion |
| --- | --- | --- |
| Row selection / hover tint | No explicit transition | instant |
| Jump to a file (click, `j`/`k`, toolbar arrows) or a symbol (Map, outline) | Once the header or declaration is visible, hold the band and rail, or the frame, at full strength for 500 ms, then fade out over 650 ms (`EASE_OUT`) | hold still for 1.15 s, then clear instantly |
| Diff layout switch (toolbar) | `SNAP` 0.25 s | instant |
| Diff / Map / Both switch, separators | none | instant |
| Live indicators (flair ①) | opacity 1 → 0.35 → 1, 1.6 s, loops only while running; review status, live stage and Activity glyph | static at full opacity |
| Activity step arrives live | Growth stack: the new row grows in through a feather and the pinned bottom glides with it (`GrowthSpec::default()`, `Tx::grow_visible_tail`). Only for new steps on the timeline already showing; another turn's timeline lands at once | lands at once |

Never animate list reordering, pane resizing, or arriving diff content.

Never flash a loading state over content that is about to be replaced: while the next turn's timeline loads for the same session, keep the last one on screen (its rows take no clicks) and swap when it arrives.

## 9. Keyboard

| Key | Action |
| --- | --- |
| `j` / `k` | next / prev file (Map alone returns to Diff) or result in a grouped activity step |
| `o` | open or close command output in the file view |
| `n` / `p` (also `]` / `[`) | next / prev hunk (moves on to the next file at the end; Map alone returns to Diff) |
| `v` | toggle viewed; when marking viewed, jumps to the next unviewed file. No action in Map alone |
| `s` | toggle Inline / Side by side. No action in Map alone |
| `m` | open the Map as you last had it, or back to Diff (hint bar: `m` Map) |
| `\` | show the Map beside the diff (Both); in Both, Map alone |
| `⇧ A` (`Shift+A`) | open the API review, in Map or Both as you last had it |
| `⇧ M` (`Shift+M`) | show / hide changed symbols under each file in Changes (hint bar: `⇧ M` Symbols) |
| `f` | show the current file in full, or fold it back to Changes only. No action in Map alone |
| `Return` / `Space` on a symbol row | jump to its line in Diff |
| `↑` / `↓` | newer / older turn · `Shift+↑` / `Shift+↓` extends the turn range |
| `Tab` / `Shift+Tab` | move between focusable controls |
| `a` | select all turns |
| `t` | open / close the Turn menu |
| `b` | show / hide the Activity and Changes sidebar |
| `-` / `=` | less / more Activity space |
| `,` / `.` or `←` / `→` on the Changes separator | narrower / wider Changes, in 24 px steps |
| `←` / `→` on the Map separator (`↑` / `↓` when stacked) | smaller / larger Map, in 24 px steps |
| `u` | select "Uncommitted" when available |
| `Esc` | cancel an active resize or close a menu, key list or activity step; in Map or Both, close the symbol details first, then leave a focused file, then return to Diff; in Diff, return from an edit to all changes, then to the Map if a jump from it brought you here |
| `r` | reload sessions, turns, changes and activity |
| `?` | open / close the key list; the hint bar stays |

## 10. Copy rules

- Buttons: verb first, ≤ 4 words, say what happens: "Mark viewed", "Show all", "Retry". Never "OK", "Done" or "Continue".
- States: ≤ 8 words, plain fact, no period: "No file changes in this turn".
- Tooltips: the action + its key, e.g. `Next hunk  n`. No sentences.
- Errors: what failed + one action: "Couldn't load diff" + "Retry". Raw detail goes in one mono line, never a paragraph.
- Prefer numbers over words: `60 files`, `+18 −4`, `4m`, `#3`.
- Never use: emoji, exclamation marks, "Oops", "AI", "magic", or "simply".

## 11. Sources

1. GitHub, Mark files as viewed: https://github.blog/news-insights/product-news/mark-files-as-viewed/
2. GitHub, Protanopia & deuteranopia themes: https://github.blog/changelog/2022-04-19-protanopia-deuteranopia-colorblind-themes-beta/
3. Linear, A calmer interface: https://linear.app/now/behind-the-latest-design-refresh
4. W3C, WCAG 2.2 SC 1.4.1 Use of Color: https://www.w3.org/WAI/WCAG22/Understanding/use-of-color.html
5. delta, default diff colors: https://github.com/dandavison/delta/blob/main/src/color.rs
6. difftastic manual: https://difftastic.wilfred.me.uk/introduction.html
7. JetBrains, Diff Viewer: https://www.jetbrains.com/help/idea/differences-viewer.html
8. Zed, Git: https://zed.dev/docs/git
9. In-repo: Rune `themes/opencode` (theme.json v2 tokens), `rune-kit-core/src/diff/view/look.rs` (`DiffLook`), OpenCode Desktop `opencode-ui/src/palette.rs` (`diff_ink`)
