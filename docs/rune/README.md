# Writing Rune apps

Native Rust apps on [Rune](https://github.com/anomalyco/rune), pinned at `0762f0724dee1661040455f44d7d7178e71410d8`. Rust blocks are excerpts from [checked examples](code/examples/).

| Page | Read it when you need to |
| --- | --- |
| [01 App structure](01-app-structure.md) | Start an app: `AppSpec`, state, `view`, lifecycle hooks, scenes, CLI flags, `Cargo.toml` setup |
| [02 Layout and styling](02-layout-and-styling.md) | Place and paint things: rows/columns, sizing, text, scroll, virtual lists, keys, tokens |
| [03 Input and focus](03-input-and-focus.md) | Handle presses, keys, shortcuts, focus, text fields, accessibility |
| [04 Background work](04-background-work.md) | Load data without freezing: `Latest`, threads, `rune-http`, `rune-json`, saving state |
| [05 rune-kit and theming](05-rune-kit-and-theming.md) | Use ready-made components, the OpenCode theme, and `DiffView` |
| [06 Motion, testing, tooling](06-motion-testing-tooling.md) | Animate sparingly, test without a window, take snapshots, read debug warnings |

A full app built this way: [`app/`](../../app) (Open Review).

## Check the examples

```sh
cd docs/rune/code
cargo check --examples && cargo test --examples
cargo run --example 02-layout-and-styling_app   # open one (macOS)
```

With this repo's bundled toolchain, set `RUSTUP_HOME`, `CARGO_HOME` and `PATH` as `review.sh` does.
