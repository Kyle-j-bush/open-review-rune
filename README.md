# Open Review Rune

Two ways to review what OpenCode's agents changed, both native Rust/Rune and read-only (no model calls):

1. **Open Review** (`app/`): a standalone app. Start it next to OpenCode; it connects on its own.
2. **Review panel** (`native/`): a patch that puts a review surface inside OpenCode Desktop.

## Open Review (standalone)

![Open Review](docs/open-review.png)

```sh
sh review.sh
```

It reads OpenCode's local service file (`~/.local/state/opencode/service.json`), follows sessions live, and shows:

- **Sessions** grouped by folder. A pulsing dot means an agent is working.
- **Turns**: click one, Shift-click for a range, **All turns** for everything, or **Uncommitted** for the folder's Git changes.
- **Changes**: every file with `+`/`−` counts and a **Viewed** box. Viewed files fold away. A changed patch clears its mark.
- **Diff**: unified or split, word-level highlights, folded unchanged lines.

| Key | Does |
| --- | --- |
| `j` `k` | Next / previous file |
| `n` `p` | Next / previous hunk |
| `v` | Toggle viewed, jump to next unviewed |
| `s` | Unified ↔ split |
| `↑` `↓` | Newer / older turn (`⇧` extends the range) |
| `u` · `a` · `r` · `?` | Uncommitted · all turns · reload · hide keys |

**Packages:** `sh package.sh` builds an optimized app into `dist/` (`Open Review.app` on macOS, `.tar.gz` on Linux, `.zip` on Windows via Git Bash). CI (`.github/workflows/build.yml`) lints, tests and packages all three on every push and pull request. Pushing a `v*` tag publishes a GitHub release. Builds are unsigned: on macOS, right-click → **Open** the first time; on Windows, SmartScreen asks once. Linux needs Wayland.

Made-up data for screenshots: `sh review.sh --scene demo` (also `range`, `offline`). Live check against your running OpenCode: `cd app && cargo test -- --ignored live`. Design rules: [docs/design-system.md](docs/design-system.md).

## Review panel inside OpenCode Desktop

A Rust/Rune review surface inside OpenCode Desktop. Open a session, then open **Review** (`⌃⌘R` on macOS, `Ctrl+Alt+R` elsewhere).

- **Model turns** shows the workspace branch, the agent's latest tool activity, and the file diff for one model turn. Use **Older** and **Newer** to move through recent turns.
- **Git commits** reviews one commit at a time, against its first parent. It reads up to 12 recent first-parent commits from the session's local Git worktree. It never checks out a revision.
- **Changes** opens OpenCode's original review. No part of the panel calls a model.

## Before and after

The same bundled sample session, rendered in stock OpenCode and the Rust MVP.

| Before: workspace changes | After: selected model turn |
| --- | --- |
| [![Stock OpenCode Review](docs/before.png)](docs/before.png) | [![Open Review Rune](docs/after.png)](docs/after.png) |

## Try it

Install [Rust via rustup](https://rustup.rs/) and the platform's native build tools (Xcode Command Line Tools on macOS). With OpenCode installed, run:

```sh
sh run.sh
```

The script builds a pinned copy of OpenCode Desktop v2.6.4 in `.build/`. The first compile takes several minutes. It runs a development build alongside the installed app. For a fixture run without a model or live session, use `sh run.sh --scene review-collapsed`.

While working on the panel, run `sh run.sh --watch` (or `sh run.sh --watch --scene review-collapsed`). Each time you save `native/review_rune.rs`, it rebuilds and reopens the app, in about 10–25 seconds. If the build fails, the last working window stays open. Press Ctrl-C to stop.

The workspace branch is the branch checked out now; older model turns are OpenCode snapshots. Turn browsing covers up to 12 runs in the loaded transcript. The live diff refreshes at assistant-step boundaries or with **Refresh**, and can include other edits made in the same worktree during the turn.

## Skills

This project includes `@rune-native-ui` for Rust/Rune UI work and `@opencode-native-feature` for integrating native features into OpenCode Desktop.

Open Review Rune's additions are Apache-2.0. The build uses upstream OpenCode and Rune under their original licenses; their notices stay in the upstream checkout.
