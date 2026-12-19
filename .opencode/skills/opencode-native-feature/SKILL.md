---
name: OpenCode Native Feature
description: Add a native Rust/Rune feature inside OpenCode Desktop and verify it in a custom app build.
---

# OpenCode Native Feature

1. OpenCode Desktop is the app; Rune is its Rust UI framework. Rust features are compiled into the app. A stock desktop GUI plugin is a separate JavaScript/TypeScript contract.
2. Read `packages/desktop/AGENTS.md` and `ARCHITECTURE.md` at the target OpenCode revision. Start with the owning Rust feature in `features/` and the corresponding host adapter in `apps/desktop/`. Mount a Rune `El` through that feature's normal entry point; reuse native shell controls and rendering.
3. Keep feature state out of the root `App` struct. Use a registered `Slot`. Scope session state and asynchronous reads to the server, session, and workspace; keep data available from that server distinct from desktop-local Git access.
4. Run Cargo in `packages/desktop`. Verify via a live or fixture build, and capture the existing UI and the change with Rune tooling. Use an isolated profile when recording so screenshots contain no private sessions or plugin settings. For this project, `sh run.sh` selects the pinned app and `sh run.sh --build-only` builds it.
