# Open Review Rune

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
