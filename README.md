# <img src="app/assets/icon.png" width="40" align="top" alt=""> Open Review Rune

See what OpenCode's agents changed, turn by turn. Open Review is a standalone native app (Rust and [Rune](https://github.com/anomalyco/rune)) that sits next to OpenCode. It's read-only and never calls a model.

![Open Review following a running session](docs/open-review.png)

## Get it

Download the build for your system from [Releases](../../releases) (macOS Apple Silicon, Linux x86_64, Windows x86_64), or run from source:

```sh
sh review.sh
```

Start OpenCode first. Open Review finds it on its own.

Open Review checks GitHub at launch and links to the latest stable release when an update is available. **Skip this version** hides that release on future launches.

The builds are unsigned. On macOS, right-click → **Open** the first time. On Windows, SmartScreen asks once. Linux needs Wayland.

## What you see

- **Projects and sessions** are picked from the top bar, in OpenCode's order. The newest session opens on its own. Chats in a project's worktrees are listed with the project, with the worktree's folder beside the title.
- **Activity**: what the agent read, edited and ran, live.
- **Changes**: the bar under each file’s `+`/`−` counts shows how many lines changed relative to the largest edit. Press `v` to mark the file you're reading viewed; it dims and folds away. The total beside the title says how many files changed; hover it to see how many you've viewed.
- **Diff**: inline or side by side, with word-level highlights. Each change shows 3 lines around it; click a **Show N unchanged lines** bar to open that range, or **Show full file** in a file's header (`f` for the file you're on) to open them all. **Changes only** folds them again.
- **Map** (`m`, or **Diff | Map | Both** above the diff): shows which changed functions and types use each other, across files. Green lines are new uses, dashed red ones were dropped, grey ones were there before. Each card says what happened to its file and names the links it gained or lost. When more than 12 files have changed symbols, Map starts with an **Overview** of every changed file, docs and lockfiles too: larger tiles have more changed lines. Pick one to see its links, or its diff if it has no symbols. **Folders** lists the files with changed symbols instead. Press `\` (**Both**) to keep the diff open beside it: pick a function on the Map and the diff goes there, or move through the diff and the Map shows where you are. Drag the line between them to resize. Pick a symbol to see its doc comment, what uses it, what it uses and its tests. Click a patch reference to jump to the diff. **Local** rows preview the path and line from the current checkout, even when reviewing an older turn. Map checks tracked Rust, JavaScript, TypeScript, Python and Go files when Git is available locally. The search is bounded and matches names and imports, so large projects and ambiguous calls can have missing links. No model is involved.
- **API review** (`⇧ A`, or the tab above the Map): every public function or type that was removed or got a new signature, old above new with the changed words marked. Click one to go to that line in the diff; **Back to API review** or `Esc` returns to the list. It reads declarations only and doesn't check callers, so treat it as a list of places to look.

![The Map beside the diff: a function picked on the Map, with what uses it and what it uses underneath, and its call marked in the diff](docs/open-review-both.png)

- **Symbols** (`⇧ M`, or `</>` in the Changes header): Changes becomes an outline. Under each file are the functions and types it changed, in diff order, one line each: line number, kind and name (`17 fn Backoff::next`). A body change says **Body** at the right; a new signature or a removal gets a second line (**Signature changed**, or **Removed** with its old line number in red). In a new file every symbol is new, so it just lists them. A public symbol that was removed or re-signed gets an **API risk** tag; hover a changed signature to see before and after. Click a symbol (or Tab to it and press Return) to jump there: a blue frame shows the whole function for a moment, its line stays marked in the diff and the file header says `:17 · Backoff::next`. It reads Rust, TypeScript/JavaScript, Python, Go, Swift and Kotlin straight from the patch, in microseconds per file, with no model.

![Changes as a symbol outline, with the jumped-to line marked in the diff](docs/open-review-symbols.png)

Pick a turn, Shift-click for a range, or choose **All turns** or **Uncommitted** (Git changes).

**Pin turn** keeps the newest turn in view as it updates and stays there when another turn starts. **Follow latest** jumps back to the newest turn. Choosing another turn or session clears the pin.

Click an **Activity** step to inspect it in the file view. **Agent reply** opens the latest message with Markdown formatting. **Back to changes** or `Esc` returns to your place in the diff.

Use the arrows or `j` and `k` to move through grouped reads and searches. A read shows what the agent saw at the time. **Show diff** jumps to that file’s changes.

Click a command to see its full, selectable shell input and recent output. Press `o` to toggle command output. The viewer renders terminal colors and highlights plain Git patches.

Use the sidebar button or `b` to hide or show **Activity and Changes**. Switching to **Diff** shows them again. Drag the divider between Activity and Changes to resize them vertically, or the divider beside the diff to resize the whole sidebar. Open Review remembers the sidebar width between launches.

| Click an edit to see just its files | A range of turns |
| --- | --- |
| [![One edit selected](docs/open-review-edit.png)](docs/open-review-edit.png) | [![Two turns selected](docs/open-review-range.png)](docs/open-review-range.png) |

**All changes** or `Esc` goes back to the full turn. OpenCode's snapshot of a turn covers the session's own folder and stops when the agent first goes idle. Open Review adds the recorded edits it leaves out, such as a subagent's in a worktree or after you've moved on (**3 files + 5 saved**), under the turn that started them. If the snapshot is empty, it shows just those **Saved edits**. A file OpenCode overwrote whole shows only its new text, marked **Truncated**.

OpenCode doesn't record which files a shell command changed. In worktrees and other repositories, Open Review works it out by matching when each command ran with its own record of the files, Git's commit times and when files were last written. In the session's own folder it reads OpenCode's snapshots of each step. Several changes to one file show as one diff.

- **Keep it open** while agents work in worktrees. It looks at the project's worktrees around each command, and every couple of seconds at those a running command names, so versions that are later overwritten or deleted aren't lost. Changes made while it was closed show only if they were committed or are still there.
- **Unclear author** on a file means something else could have changed it too, such as another agent working in that worktree at the same moment.
- A file has two rows if something Open Review couldn't see changed it between two edits.

Those versions are kept on your machine in `worktrees` in the app's data folder (on macOS, `~/Library/Application Support/Open Review`), for 30 days after the last change. Files Git ignores and files over 2 MB are left out. Nothing is written to your repositories.

## Keys

| Key | Does |
| --- | --- |
| `j` `k` · `n` `p` | Next / previous file · hunk |
| `v` | Mark viewed, jump to the next unviewed file |
| `s` | Inline ↔ side by side |
| `f` | Current file: full ↔ changes only |
| `m` | Diff or Map |
| `\` | Map beside the diff, or on its own |
| `⇧ A` | API review: public signatures changed or removed |
| `⇧ M` | Changed functions and types under each file in Changes |
| `↑` `↓` | Newer / older turn (`⇧` extends the range) |
| `t` · `o` | Turn picker · command output |
| `u` · `a` · `r` | Uncommitted · all turns · reload |
| `b` · `-` `=` | Show/hide Activity and Changes · Activity size |
| `,` `.` · `←` `→` on the divider | Narrower / wider Changes |
| `Esc` while dragging a divider | Cancel resize |
| `?` | Show or hide keys |

## Development

| Task | Command |
| --- | --- |
| Run with made-up data | `sh review.sh --scene demo` (also `symbols`, `new-file`, `linked`, `linked-large`, `mixed-large`, `range`, `failed`, `done`, `offline`) |
| Test | `cd app && cargo test` |
| Test against your running OpenCode | `cd app && cargo test -- --ignored live` |
| Package for this OS | `sh package.sh` → `dist/` |
| Rebuild the app icon | edit `app/assets/icon.svg`, then `sh app/assets/make-icons.sh` (macOS) |
| Check before pushing | `sh check-public.sh` |
| Release a version | `sh release.sh 0.2.0` (opens the bump PR, then tags once it's merged) |

CI lints and tests every pull request on Linux, and lints on macOS and Windows too once it's merged. Full macOS, Linux and Windows builds run only for a version tag (`sh release.sh`), which publishes a versioned release, or by hand under **Actions → Release → Run workflow**. Repo rules: [AGENTS.md](AGENTS.md). Design rules: [docs/design-system.md](docs/design-system.md). Rune guides: [docs/rune/](docs/rune/README.md).

Apache-2.0. Rune keeps its own license.
