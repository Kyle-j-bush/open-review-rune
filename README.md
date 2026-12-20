# Open Review Rune

See what OpenCode's agents changed, turn by turn. Native Rust/[Rune](https://github.com/anomalyco/rune), read-only, no model calls.

- **Open Review** (`app/`): a standalone app that sits next to OpenCode.
- **Review panel** (`native/`): a patch that adds a review surface inside OpenCode Desktop.

## Open Review

![Open Review following a running session](docs/open-review.png)

### Get it

Download the build for your system from [Releases](../../releases) (macOS Apple Silicon, Linux x86_64, Windows x86_64), or run from source:

```sh
sh review.sh
```

Start OpenCode first. Open Review finds it on its own.

The builds are unsigned. On macOS, right-click → **Open** the first time. On Windows, SmartScreen asks once. Linux needs Wayland.

### What you see

- **Sessions** grouped by project. Drag to reorder, click a project to fold it.
- **Activity**: what the agent read, edited and ran, live.
- **Changes**: every file with `+`/`−` counts. Tick **Viewed** to fold a file away.
- **Diff**: inline or side by side, with word-level highlights.

Pick a turn, Shift-click for a range, or choose **All turns** or **Uncommitted** (Git changes).

| Click an edit to see just its files | Ranges and light theme |
| --- | --- |
| [![One edit selected](docs/open-review-edit.png)](docs/open-review-edit.png) | [![Two turns, light theme](docs/open-review-range.png)](docs/open-review-range.png) |

**All changes** or `Esc` goes back to the full turn. If a turn's snapshot is empty (for example, the session edited files outside its folder), Open Review shows **Saved edits**: the patches recorded for each edit, including subagents'. Edits made by shell commands can be missing there.

### Keys

| Key | Does |
| --- | --- |
| `j` `k` · `n` `p` | Next / previous file · hunk |
| `v` | Mark viewed, jump to the next unviewed file |
| `s` | Inline ↔ side by side |
| `↑` `↓` | Newer / older turn (`⇧` extends the range) |
| `t` · `o` | Turn picker · command output |
| `u` · `a` · `r` | Uncommitted · all turns · reload |
| `b` · `d` · `-` `=` | Sidebar · compact rows · Activity size |
| `?` | Show or hide keys |

## Review panel inside OpenCode Desktop

| Before: stock review | After: one model turn |
| --- | --- |
| [![Stock OpenCode review](docs/before.png)](docs/before.png) | [![Rune review panel](docs/after.png)](docs/after.png) |

```sh
sh run.sh            # build a pinned OpenCode Desktop with the panel and open it
sh run.sh --watch    # rebuild and reopen on every save
```

Open a session, then **Review** (`⌃⌘R` on macOS, `Ctrl+Alt+R` elsewhere). The first build takes several minutes. You need [Rust](https://rustup.rs/), your platform's build tools and OpenCode.

## Development

| Task | Command |
| --- | --- |
| Run with made-up data | `sh review.sh --scene demo` (also `range`, `failed`, `done`, `offline`) |
| Test | `cd app && cargo test` |
| Test against your running OpenCode | `cd app && cargo test -- --ignored live` |
| Package for this OS | `sh package.sh` → `dist/` |
| Check before pushing | `sh check-public.sh` |

CI builds, tests and packages macOS, Linux and Windows on every push and pull request. A `v*` tag publishes a release. Repo rules: [AGENTS.md](AGENTS.md). Design rules: [docs/design-system.md](docs/design-system.md). Rune guides: [docs/rune/](docs/rune/README.md).

Apache-2.0. Upstream OpenCode and Rune keep their own licenses.
