---
name: Rune Native UI
description: Build or verify a native Rust UI with Anomaly's Rune framework, including layout, focus, and headless previews.
---

# Rune Native UI

For a standalone Rune app, use `@rune-app` and the guides in `docs/rune/`.

1. Identify the app's exact Rune revision. Use the [hello example](https://github.com/anomalyco/rune/tree/dev/examples/hello), [public API index](https://github.com/anomalyco/rune/blob/dev/docs/api-index.md), and framework README at that revision. Keep all Rune crates on the app's pin.
2. Use Rune elements and the host's existing `rune-kit` components before inventing controls. Give interactive elements stable keys, meaningful accessibility labels, and keyboard focus. Use semantic theme colors.
3. Keep file/network work off the UI thread. Keep async results scoped to the input that requested them. Read just the state a view needs, and do not keep redrawing while nothing changes.
4. Capture the actual shipped view with the app's `--snap` and `--tree` flags. Replay `--script` for clicks or keyboard navigation. Check one narrow width, keyboard focus, an empty state, and a populated state. Use the same fixture, viewport, theme, and capture time for before/after images.
