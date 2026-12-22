# Open Review: design system

Dark first. Light is a fallback. The app is built on Rune and `rune-kit`, and it reuses OpenCode Desktop's tokens so it feels like the same family.

## 0. Taste rules (read first)

| Rule | In practice |
| --- | --- |
| Minimal, but not bare | Every feature stays in. Each one shows as a glyph, a number or a position, not a sentence. |
| One focus point per pane | Each pane has one strong selected row. Everything else stays quiet. |
| Words only when needed | 1–2 words that say exactly what happens (see §10). No taglines, helper paragraphs or emoji. |
| Motion only as feedback | The running dot is the only thing that loops. Nothing blinks. |
| Flair budget: 3 places, max | ① live pulse on a running session ② a "pop" when a file is marked viewed ③ a 2 px "files viewed" meter. Nothing else gets flair. |

**Banned ("vibe coded" tells):** purple-blue gradients · glassmorphism or blur panels · cards with radius > 8 px · drop shadows on anything that isn't floating · sparkle/AI icons · emoji · centered hero empty states with paragraphs · colored icon tiles · ALL-CAPS labels with wide tracking · more than one accent hue · spinners that last longer than 300 ms (show skeleton rows instead).

## 1. Principles

1. **Track progress, not just content.** Marking files viewed (`v`) and an "N/M viewed" count make a large review finishable. A viewed file is reset when its content changes ([GitHub: Mark files as viewed](https://github.blog/news-insights/product-news/mark-files-as-viewed/)).
2. **Navigation recedes, content leads.** The sidebar sits a few steps darker than the diff. Use fewer separators, softer borders and fewer icons ([Linear: A calmer interface](https://linear.app/now/behind-the-latest-design-refresh)).
3. **Never rely on color alone.** Every add/delete/status carries a shape too: a `+`/`−` gutter glyph, a 3 pt bar, a status glyph ([WCAG 1.4.1 Use of Color](https://www.w3.org/WAI/WCAG22/Understanding/use-of-color.html)). Offer a blue/orange palette as GitHub does ([GitHub colorblind themes](https://github.blog/changelog/2022-04-19-protanopia-deuteranopia-colorblind-themes-beta/)).
4. **Two tint levels, dark and calm.** Use a faint line wash plus a stronger word-level highlight, so the eye lands on what changed inside the line. delta's dark defaults (`#002800`/`#006000`, `#3f0001`/`#901011`) set the pattern ([delta color.rs](https://github.com/dandavison/delta/blob/main/src/color.rs)). Highlight changed words, not just changed lines ([difftastic](https://difftastic.wilfred.me.uk/introduction.html)).
5. **Keyboard first: file → hunk → viewed.** Next/prev difference, next/prev file, and a unified ↔ split toggle are the core loop ([JetBrains Diff Viewer](https://www.jetbrains.com/help/idea/differences-viewer.html), [Zed Git](https://zed.dev/docs/git)).

## 2. Rune base

| Piece | Use |
| --- | --- |
| Kit | `rune_theme_opencode::kit(dark).clone()` (Rune `themes/opencode`). This is OpenCode Desktop's v2 palette, type, radii and motion. |
| Fonts | `rune_theme_opencode::FONTS` + `FAMILIES` = Inter, IBM Plex Mono |
| App-only tokens | `struct ReviewTokens` implementing `KitExt` (`rune-kit-core/src/tokens/ext.rs`), attached with `kit.with_ext(..)`. Holds pane fills, row selection, status and live colors. |
| Diff pane | `rune_kit::DiffView` + `DiffLook::from_kit(&kit)` with the setters in §3.4 |
| Components | `SplitPane` (3 panes), `ListRow`, `SegmentedControl`, `Badge`, `Keybind`, `Skeleton`, `Progress`, `IconButton`, `virtual_rows` for every list |
| Motion | `tok::motion` presets (`INSTANT`, `SNAP`, `SETTLE`, `POP`, `REDUCED_FADE`) |

**Kit fields: keep vs override**

| Keep as-is | Override |
| --- | --- |
| `c.bg_base` `#161616`, `layer_01..04`, `text_base` `#FAFAFA`, `text_muted` `#AEAEAE`, `border_*`, `border_focus` `#A2BCFF`, `bg_accent` `#3B5CF6`, `hover` `#FFFFFF0F`, `ty`, `radius` (2/4/6/8/10), `motion`, `glyph` | `c.text_faint` → dark `#8A8A8A`, light `#6B6B6B` (meets 4.5:1 on hunk rows) · `roles.added` / `roles.removed` → status green/red (§3.2), which feed `DiffLook` counts · `elevation`: only popovers and menus use `floating`; panes and rows get no shadows |

## 3. Color

### 3.1 Surfaces, text, accent (`ReviewTokens` + Kit)

| Token | Dark | Light | Notes |
| --- | --- | --- | --- |
| `pane.nav` (sessions) | `#111111` | `#F7F7F7` | darkest = recedes |
| `pane.list` (turns + files) | `#141414` | `#FAFAFA` | |
| `pane.diff` = `c.bg_base` | `#161616` | `#FFFFFF` | the work area |
| `raised` (toolbar control, popover) = `layer_01` | `#242424` | `#FAFAFA` | |
| `hover` = `c.hover` | `#FFFFFF0F` | `#0000000A` | |
| `row.selected` (pane has focus) | `#1B213D` + 2 px bar `#7698FD` | `#E7EBFE` + bar `#3B5CF6` | `#3B5CF6` at 18% over the pane |
| `row.selected.idle` (pane unfocused) | `#FFFFFF0F`, bar `#5C5C5C` | `#0000000A`, bar `#AEAEAE` | shows which pane has the keys |
| `border` = `border_muted` | `#FFFFFF14` | `#00000014` | 1 px pane dividers only |
| `text.primary` / `secondary` / `tertiary` | `#FAFAFA` / `#AEAEAE` / `#8A8A8A` | `#161616` / `#5C5C5C` / `#6B6B6B` | |
| `accent` (glyphs, bars, meter) | `#7698FD` | `#3B5CF6` | the only accent hue |
| `accent.fill` (+ white text, 5.2:1) | `#3B5CF6` | `#3B5CF6` | primary button |
| `focus.ring` = `border_focus` | `#A2BCFF`, 2 px, offset 1 | `#7698FD` | keyboard focus only |
| `live` (running dot) | `#7698FD` | `#3B5CF6` | §8 pulse |
| `gap` (folded unchanged lines) | `#181D2A` | `#F3F5FA` | gap bars; matches `diff_look`'s gap |

### 3.2 Status (file rows, counts)

| Status | Glyph (shape carries meaning) | Dark | Light |
| --- | --- | --- | --- |
| Added | `+` in 12 px square outline | `#6BD586` | `#167A3A` |
| Modified | `●` 6 px dot | `#F2CF76` | `#8A6508` |
| Deleted | `−` in 12 px square outline | `#F17471` | `#B82D35` |
| Renamed | `→` | `#9E99F7` | `#623BE2` |
| Binary | `◆` + "Binary" badge | `#AEAEAE` | `#5C5C5C` |
| Changed after viewed | 5 px accent dot before the name | accent | accent |

Counts are `+12` and `−3`, mono with tabular figures, in add/del colors. A zero count is hidden, not shown as `+0`.

### 3.3 Color-blind mode (setting: "Blue/orange diff")

Swaps green for blue and red for orange in §3.2 and §3.4. The glyphs stay. Dark: add line `#1C213A`, gutter `#202850`, word `#3E4E84`, bar `#7698FD` · del line `#34231A`, gutter `#462A1C`, word `#79452A`, bar `#FF8648`. Light: add `#EFF2FE` / `#E4E8FE` / `#C8D1FC`, bar `#2C47C8` · del `#FEF4EE` / `#FDEBE2` / `#FAD5C1`, bar `#B35624`.

### 3.4 Diff → `DiffLook` setters

| `DiffLook` field (setter) | Dark | Light |
| --- | --- | --- |
| `bg` | `#161616` | `#FFFFFF` |
| `text` | `#FAFAFA` | `#161616` |
| `muted` | `#AEAEAE` | `#5C5C5C` |
| `faint` (context line numbers, `@@`) | `#8A8A8A` | `#6B6B6B` |
| `border` | `#FFFFFF14` | `#00000014` |
| `header(bg)` | `#1D1D1D` | `#FAFAFA` |
| `hover` | `#FFFFFF0A` | `#00000008` |
| `added(line, gutter, word)` | `#16261C`, `#173221`, `#29643C` | `#EAF7EE`, `#D9F1E1`, `#B5E3C5` |
| `added_bar` / `added_number` / `added_count` | `#6BD586` / `#8CCB9C` / `#6BD586` | `#198B43` / `#167A3A` / `#167A3A` |
| `removed(line, gutter, word)` | `#2F1C1C`, `#402021`, `#6A292C` | `#FEF2F3`, `#FDE5E6`, `#FBCED1` |
| `removed_bar` / `removed_number` / `removed_count` | `#F17471` / `#E39A98` / `#F17471` | `#B82D35` / `#B82D35` / `#B82D35` |
| `gap(bg)` (hunk header, folded rows) | `#181D2A` | `#F3F5FA` |
| `separator(bg)` | `#222222` | `#F5F5F5` |
| `empty(bg)` (split placeholder) | `#1C1C1C` | `#FAFAFA` |
| `selected(line, gutter)` (selected lines, and the line a symbol jump landed on) | `#1D233E`, `#212B59` | `#E7EBFE`, `#D8DEFD` |
| `selection` | `#3B5CF659` | `#3B5CF63D` |
| `accent(bg, icon)` | `#3B5CF6`, `#FFFFFF` | `#3B5CF6`, `#FFFFFF` |
| `code_font` | IBM Plex Mono 13 / 440, lh 20 | same |

**Contrast (WCAG ratios, computed):**
- Primary text: dark 15.2:1 on add line, 15.4:1 on del line, 6.8:1 on add word, 10.2:1 on del word. Light: 12.7:1 or more on all four.
- Line numbers on tinted gutters: dark 7.4:1 (add) and 6.5:1 (del); light 4.5:1 (add) and 5.1:1 (del).
- `faint`: 4.9:1 on the dark hunk row, 4.9:1 on the light one.
- Some syntax colors drop below 4.5:1 on word fills (for example, OpenCode's `#707070` operator scores 1.4:1). `DiffView` already runs every span through `legible(.., floor = 4.5)`, so keep word fills dark enough that the fix-up stays small.
- Add vs delete differ only slightly in brightness, so color alone fails 1.4.1. The `+`/`−` gutter glyph and the 3 pt bar are what make them distinguishable.

## 4. Typography (Inter via Kit, IBM Plex Mono for code)

| Use | Style | Color |
| --- | --- | --- |
| Pane title ("Activity", "Changes") | `ty.text_xsmall_medium` 12 / 500, sentence case | tertiary |
| Row text (session, turn, file name) | `ty.ui` 13 / 440, lh 20 | primary. Selected → `ty.ui_medium` 530 |
| Directory part of a path | `ty.ui` 13 / 440 | tertiary |
| Metadata (time, turn #, project path) | `ty.text_xsmall` 12 / 400 | tertiary |
| Badges ("Binary", "Truncated") | 12 / 500, 1 px border, radius 4 | secondary |
| Counts, line numbers, `N/M` | mono 12 / 400, `.features("'tnum' 1")` | status / faint |
| Code | mono 13 / 440, lh 20 | syntax |
| Hunk header | mono 12 / 400 | `@@ … @@` faint, function name muted |
| Symbol row: line number · kind · name | `ty.mono` 12 / 400, line height 16 | number and kind tertiary (primary on hover; a removal's number `deleted`) · name primary |
| Symbol row: `Body` / `Added` · second line (`Signature changed`, `Removed`, `Old`) · diff header symbol note | `ty.text_xsmall` 12 / 400, line height 16 | `Body` secondary, `Added` `added` · `Signature changed` secondary, `Removed` `deleted`, `Old` tertiary · tertiary |

Use OpenCode's Inter and IBM Plex Mono. Reserve 15 / 600 for the current action or result.

## 5. Spacing and sizing (4 px grid, `tok::space` S1 = 4 … S6 = 24)

| Item | Value |
| --- | --- |
| Sessions pane | 240, or hidden |
| Activity + Changes | 300 px wide by default, at least 240 px. Width is remembered between launches. Minimum heights 160 and 120 px. |
| Diff pane | Takes the remaining width, reserving 480 px when setting the Activity + Changes width. At the 960 px minimum with Sessions visible, Activity + Changes stays at 240 px and the diff gets 467 px. |
| Review header | 72 high. Project, session and turn menus above status, time and phase totals. |
| Titlebar / diff toolbar / hint bar | 28 / 36 / 24 |
| Project header / session row / turn row / file row | 28 / 30 / 28 / 26. Compact: project and session rows 24. |
| Symbol row (outline) | 24, or 40 with a second line. Line number right-aligned to x = 56 (four digits reserved, 7.2 px each; more digits widen the gutter for the whole file), kind at x = 64, name at x = 108, trailing word ending at x = 284 (48 wide). First line at y = 4, second at y = 21, both 16 high. Guide at x = 16. |
| Diff line / hunk header | 20 / 24 |
| Row inset | 8 h-padding, 4 between glyph and text, 2 px selection bar at x = 0 |
| Gutter | `DiffView` auto (min 3 digits + 2 ch), 3 pt change bar, 1 ch `+`/`−` column |
| Radii | rows 4, segmented 6, popovers 8 (nothing larger) |
| Borders | 1 px. Focus ring 2 px |

## 6. Components

| Component | Spec |
| --- | --- |
| **Project group header** | Chevron + folder name + session count. Click to fold. Projects and sessions keep OpenCode's order (no reordering). A folded group retains the live indicator. |
| **Session row** | [live dot 6 px or empty slot] title, 1 line, ellipsis · relative time on the right (tertiary, e.g. `4m`). Running: live dot pulses, title primary. Idle: title secondary. |
| **Turn row** | `#3` (mono tertiary) + first line of the prompt + `+18 −4` at right. **Range:** a 2 px accent rail in the left gutter joins the start and end rows, with 6 px dots at each end. Every row in the range gets `row.selected`. Shift+click or Shift+↑/↓ extends the range. |
| **Uncommitted changes source** | Pinned above the turns: glyph `⎇` + "Uncommitted" + counts. Same row style. |
| **Files header** | "Changes" for a snapshot, "Saved edits" for recorded patches. Selecting an edit highlights it and shows "All changes" to return. Keep the line counts, viewed fraction (mono) and 2 px meter. |
| **File row** | 26 px. [status glyph centred at x = 16] `name` at x = 32, primary (medium while current) + `dir/` tertiary (the directory truncates first, from the middle) · **API risk** tag when the file removes or re-signs public API (nothing for other public changes) · `+N −M` ending at x = 284. No checkbox: rows stay one tap target. Rest on `list`: hover brightens the directory to primary, no fill. Current file (no symbol selected): `row.selected` + 2×16 accent rail at x = 0. While one of its symbols is selected it has no fill and no rail, only the medium name. Viewed (`v`): name drops to secondary and the file folds in the diff. Renamed: `old → new`, old part tertiary. |
| **Symbol outline** (`m`, or the toolbar's Symbols button) | Changes becomes an outline: every file row stays, in the same order with the same counts, and its changed symbols follow it in diff order (top to bottom as the diff shows them, old and new side together). A 1 px `border` guide runs at x = 16 from under the file's status glyph (y = 20) down its symbols and turns right 6 px at y = 12 on the last one; the selection fill hides it. Files with no symbols stay as plain rows, so the review order holds. No group headers, no tallies. Off: Changes looks exactly as without it. The toggle sits in the diff toolbar; the 300 px Changes header has no room for it. Jumping keeps the target in view: the pane scrolls the file row, then the symbol row, into view (`Tx::scroll_into_view_in("files", …)`). |
| **Symbol row** | 24 px, radius 4, one line: `line · kind · name`, all mono 12 (§4). No `New`: new-side lines are implicit. Name middle-elides to x = 284, or x = 236 with a trailing word. Trailing word (12 / 400, baseline-aligned with the name): `Body` (secondary) for a body change; `Added` (`added`) in a mixed file; nothing in an added file, where the file's `+` already says it. **40 px** when the row needs a second line (y = 21, x = 64): `Signature changed` (secondary) or `Removed` (`deleted`). Only removals point at old lines: the number turns `deleted` and a quiet `Old` (12 / 400 tertiary) sits under it, right-aligned to the same edge. Removed or re-signed public API adds the **API risk** tag at the right of the second line. States: rest transparent on `list` · hover (pointer only) brightens number and kind to primary, keeps a removal's red, no fill · selected (the current target: `target` is this file and line and you haven't scrolled away) `row.selected` + 2×16 accent rail at x = 0, centred · keyboard focus 2 px inset accent ring (`focus_ring(2, −2, accent)`, radius 4), no fill. Focusable button: click, Space or Return jumps (`press_on_return`), unfolding a folded file. Hover help: the declaration, or two rows `Before  …` / `After  …` for a new signature (Rune's tooltip, under the row, kept inside the window). Accessible label: `src/net/backoff.rs, new line 17, fn Backoff::next, Signature changed, API risk` (always the side, `Added` and `Body changed` in full). |
| **API risk tag** | No box: ⚠ `WARNING` icon 12 + 4 gap + "API risk" 12 / 500 (line height 16), both `deleted` (`#F17471` / `#B82D35`). Shape and words carry it, not color alone. Before the counts on a file row; at the right of a symbol's second line. Help: "Callers of this public API may break" on symbols, "N changes may break callers" on files. |
| **Diff toolbar** | ‹ File 1 of 5 › · spacer · toggle button [Symbols N] · `SegmentedControl` [Inline \| Side by side]. Height 36. "File N" is the current file: where navigation last put you while it's on screen, else the file at the top. No global whole-file switch: context is per file. `N` is the number of changed symbols (tabular, secondary; accent while on), hidden at 0. Help: "Show changed functions and types in Changes  m" / "Hide changed functions and types  m", plus "N API risks" when there are any. |
| **Toggle button** | 24 px, radius 6, `small_medium` words. Off: `raised` fill, `border`, primary words. On: `row.selected` fill, 1 px accent border, accent words. Set `checked`. Use for views that stay on (Symbols); never for one-off actions. |
| **File header** | 28 px `raised`: fold chevron · status glyph · path, then while a symbol jump's line is current in this file `:17 · Backoff::next` (`old :12 · name` for an old-side line; 12 / 400 tertiary, tabular line; the name elides first, the line stays) · counts · "Truncated" tag · at the right the context button. |
| **Context button** | Ghost button in the file header: 24 px, radius 6, padding 8, expand glyph 14 px + `small_medium` words, both `text2`; `hover` fill. **Show full file** while any unchanged lines are folded (tooltip "Show N unchanged lines  f"); **Changes only** (collapse glyph) once they're all open. Absent when there's nothing to fold (small, new or deleted files), when OpenCode sent only part of the file, and while the file is folded. `f` does the same for the current file. |
| **Gap bar** | A folded range of unchanged lines: 32 px, `gap` fill (`#181D2A` dark, `#F3F5FA` light), `hover` on hover, pointer cursor. The whole bar is one button: expand glyph 14 px `text2` · "Show N unchanged lines" `small_medium` `text2` · the next hunk's header `small` `text3`. Opens the whole range in place; the reader's row stays put. Ranges without the file's full text keep Rune's plain "N unchanged lines" count with no button. |
| **Activity details** | A selected step uses the file view. Agent reply in the Activity header opens the latest assistant message as selectable Markdown. Grouped reads and searches use the file toolbar’s arrow positions. Commands show the input above the output and a status badge with the exit code when available. Back to changes restores the diff. |
| **Time and change bars** | Each stage shows its share of elapsed time. Under each file’s counts, a 32 × 3 px track shows additions followed by deletions, scaled to the most changed file in the list. |
| **Resize separator** | 12 px hit area, centered 1 px `border` rule and a 32 × 3 px `text3` grip (rotated for the vertical separator). `hover` fill and axis-matched resize cursor. Drag between Activity and Changes to resize heights; drag between Changes and diff to resize widths. `Esc` restores the size before the drag. The width separator has the label "Resize Changes and diff" and a 2 px keyboard focus ring. |
| **Hunk header** | `gap` bg, full width, 24 tall: `@@ −12,7 +12,9 @@` faint + function context muted. Clicking expands the hidden lines (`FoldRow::Summary`). |
| **Diff line (unified)** | old # · new # · `+`/`−`/space · code. 3 pt bar at the left edge on changed lines. |
| **Diff line (split)** | old # · code ‖ new # · code. 1 px center `border`. The side with no line shows `empty`. |
| **Marked line** (symbol jump) | `DiffView::marked_line` on the exact file, side and line a symbol row jumped to: `selected(line, gutter)` fill (dark `#1D233E` / `#212B59`, light `#E7EBFE` / `#D8DEFD`), and an accent bar on a context line (changed lines keep their `+`/`−` bar and glyph). Only one side is marked in split view. Clears with the selection when you scroll the line away or navigate elsewhere. |
| **Keyboard hint bar** | 24 px, `pane.nav` bg, bottom of window. One `Keybind` chip + 1 word per key: `j k` File · `n p` Hunk · `v` Mark viewed · `s` Side by side · `m` Symbols · `f` Full file (Changes only when the current file is open) · `t` Turns · `o` Output · `, .` Width, and `?` All keys at the right. Hide with `?` → "Hide hints". |

## 7. States (copy ≤ 8 words; glyph 20 px tertiary, at 1/3 of the pane height, one line, at most one button)

| State | Where | Shows |
| --- | --- | --- |
| Not connected | whole window | plug glyph · "OpenCode not running" · button "Retry" · tertiary countdown `Retrying in 5s` |
| Loading | the affected pane | `Skeleton` rows at real row heights after 300 ms. Nothing before that |
| No sessions | sessions pane | "No sessions yet" |
| Empty session | turns pane | "No turns yet" |
| No changes in turn | files pane | "No file changes in this turn" |
| Nothing selected | diff pane | "Select a file" + `j` keybind chip |
| Error | the affected pane | "Couldn't load diff" · button "Retry" · error text 1 line, mono tertiary, selectable |
| Large diff (truncated) | inside the diff | "Truncated" badge in the toolbar. Row at the cut: `Showing 2,000 of 18,450 lines` + button "Show all" |
| No symbols (outline on) | top of the Changes list | "No changed functions or types found", 12 / 400 tertiary, 20 px row, text at x = 8. Only when no file has any; a file with none just has no rows under it, and files in languages it can't read need no note |
| Partial patch (outline on) | first row under a truncated file, above its symbols | "From the part OpenCode sent", 12 / 400 tertiary, 20 px, at x = 32; the guide runs through it |
| Binary | diff pane | `◆ Binary file · 24 KB → 31 KB` |
| Renamed, no content change | diff pane | `old/path → new/path · 100% similar` |

## 8. Motion (Rune `tok::motion`)

| What | Preset | Reduced motion |
| --- | --- | --- |
| Row selection / hover tint | `INSTANT` 0.1 s | instant |
| Pane focus change (bar color) | `SNAP` 0.25 s | instant |
| Viewed meter width (flair ③) | `SETTLE` 0.3 s | instant |
| Jump to hunk / file scroll | `SNAP` 0.25 s | instant jump |
| Live dot (flair ①) | opacity 1 → 0.35 → 1, 1.6 s ease-in-out, loops only while running | static dot with a 1 px ring |
| Skeleton → content | `CSS_ENTER` 150 ms fade | instant |
| Activity step arrives live | Growth stack: the new row grows in through a feather and the pinned bottom glides with it (`GrowthSpec::default()`, `Tx::grow_visible_tail`). Only for new steps on the timeline already showing; another turn's timeline lands at once | lands at once |

Never animate list reordering, pane resizing, or arriving diff content.

Never flash a loading state over content that is about to be replaced: while the next turn's timeline loads for the same session, keep the last one on screen (its rows take no clicks) and swap when it arrives.

## 9. Keyboard

| Key | Action |
| --- | --- |
| `j` / `k` | next / prev file or result in a grouped activity step |
| `o` | open or close command output in the file view |
| `n` / `p` (also `]` / `[`) | next / prev hunk (moves on to the next file at the end) |
| `v` | toggle viewed; jumps to the next unviewed file |
| `s` | toggle unified / split |
| `m` | show / hide changed symbols under each file in Changes (key list: "Changed symbols under each file"; hint bar: `m` Symbols) |
| `Return` / `Space` on a symbol row | jump to its line |
| `↑` `↓` | move in the focused pane · `Shift+↑↓` extends the turn range |
| `Tab` / `Shift+Tab`, `1` `2` `3` | cycle / jump pane focus |
| `-` / `=` | less / more Activity space |
| `,` / `.` or `←` / `→` on the width separator | narrower / wider Changes, in 24 px steps |
| `u` | select "Uncommitted" |
| `/` | filter files by path |
| `Esc` | cancel an active resize, close a menu, key list or activity step, or return from an edit to all changes |
| `r` | retry (when not connected or on error) |
| `?` | show / hide the key hints |

## 10. Copy rules

- Buttons: verb first, ≤ 4 words, say what happens: "Mark viewed", "Show all", "Retry". Never "OK", "Done" or "Continue".
- States: ≤ 8 words, plain fact, no period: "No file changes in this turn".
- Tooltips: the action + its key, e.g. `Next hunk  n`. No sentences.
- Errors: what failed + one action: "Couldn't load diff" + "Retry". Raw detail goes in one mono line, never a paragraph.
- Prefer numbers over words: `3/12`, `+18 −4`, `4m`, `#3`.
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
