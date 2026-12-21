//! Open Review: a standalone app for reviewing what OpenCode's agents changed.
//!
//! It finds the local OpenCode server on its own, follows sessions live, and shows each turn's
//! diff. Read-only: it never edits files and never calls a model.

// Release builds on Windows open without a console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod activity;
mod client;
mod fixture;
mod model;
mod symbols;
mod state;
mod theme;
mod ui;
mod viewed;

use rune::{App, AppSpec, KeyEvent, Tx, Waker};

use crate::state::State;
use crate::viewed::Viewed;

fn has_arg(names: &[&str]) -> bool {
    std::env::args().any(|a| names.contains(&a.as_str()))
}

/// Captures never save viewed marks.
fn is_capture() -> bool {
    has_arg(&["--scene", "--snap", "--tree", "--script"])
}

fn setup(s: &mut State, waker: Waker) {
    // Scenes are made-up data; everything else (including a live --snap) connects.
    if !has_arg(&["--scene"]) {
        s.connect(waker);
    }
}

fn poll(s: &mut State, _: f64, tx: &mut Tx) -> bool {
    s.poll(tx)
}

/// Writes pending viewed marks before the process exits.
fn on_quit(s: &mut State, _: &mut Tx) {
    s.viewed.finish();
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    s.on_key(ev, tx)
}

fn main() {
    let spec = AppSpec {
        scenes: &[
            ("demo", fixture::demo),
            ("symbols", fixture::demo_symbols),
            ("new-file", fixture::new_file),
            ("range", fixture::demo_range),
            ("failed", fixture::failed),
            ("done", fixture::done),
            ("offline", fixture::offline),
        ],
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        min_size: Some((960.0, 560.0)),
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        ..AppSpec::without_init("Open Review", (1360.0, 860.0), ui::view)
    };
    let viewed = if is_capture() { Viewed::in_memory() } else { Viewed::load() };
    App::new(spec)
        .chrome(rune::Chrome { drag_regions: true, ..rune::Chrome::DEFAULT })
        .modifier_keys()
        .on_quit(on_quit)
        .init(move || State::new(viewed))
        .run();
}
