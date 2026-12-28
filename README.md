# <img src="app/assets/icon.png" width="40" align="top" alt=""> Open Review Rune

See what OpenCode’s agents read, edited, and ran, turn by turn. Open Review is a read-only native app built with [Rune](https://github.com/anomalyco/rune). It never calls a model.

Open Review is an independent project and is not affiliated with Anomaly.

![Open Review following a running OpenCode session](docs/open-review.png)

## Get started

Start OpenCode, then open Open Review. It finds your running session automatically. [Download a release](../../releases) for macOS (Apple Silicon), Linux (x86_64, Wayland), or Windows (x86_64). Current Linux builds require glibc 2.39 or later (Ubuntu 24.04 or newer). New macOS releases are signed and notarized; older macOS downloads and Windows builds may still show an OS warning.

To run from source with Rust installed, run `sh review.sh` from the repository root. To try it with sample data, run `sh review.sh --scene demo`.

## Review changes

Pick a turn or Shift-click to select a range. Click an activity to inspect a read, edit, or command. Review diffs inline or side by side, open **Map** to explore connections between changed symbols, or open **API review** to inspect changed or removed public signatures. Press `?` for keyboard shortcuts.

Open Review uses the [Apache-2.0 license](LICENSE). See [third-party notices](THIRD_PARTY_NOTICES.txt) for Rune and other dependencies.
