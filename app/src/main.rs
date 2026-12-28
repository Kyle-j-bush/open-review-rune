//! Open Review: a standalone app for reviewing what OpenCode's agents changed.
//!
//! It finds the local OpenCode server on its own, follows sessions live, and shows each turn's
//! diff. Read-only: it never edits files and never calls a model.

// Release builds on Windows open without a console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod activity;
mod client;
mod fixture;
mod map;
mod model;
mod place;
mod recorder;
mod shell_edits;
mod symbols;
mod state;
mod theme;
mod ui;
mod update;
mod viewed;
mod work;

use std::sync::OnceLock;

use rune::{App, AppSpec, ColorScheme, KeyEvent, Tx, Waker, tooling::Args};

use crate::state::State;
use crate::viewed::Viewed;

fn launch_args() -> &'static Args {
    static ARGS: OnceLock<Args> = OnceLock::new();
    ARGS.get_or_init(Args::parse)
}

/// Captures never read or save local preferences or viewed marks.
fn is_capture(args: &Args) -> bool {
    args.headless() || args.scene.is_some() || args.script.is_some() || args.trace.is_some()
}

fn setup(s: &mut State, waker: Waker) {
    let args = launch_args();
    let capture = is_capture(args);
    if !capture {
        s.check_for_update(waker.clone());
    }
    // Scenes are made-up data; everything else (including a live --snap) connects.
    if args.scene.is_none() {
        // A capture leaves nothing behind.
        s.connect(waker, if capture { None } else { recorder::store() });
    }
}

fn poll(s: &mut State, _: f64, tx: &mut Tx) -> bool {
    s.poll(tx)
}

/// Writes pending local data before the process exits.
fn on_quit(s: &mut State, _: &mut Tx) {
    s.finish_saving();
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
            ("git", fixture::git),
            ("linked", fixture::linked),
            ("linked-large", fixture::linked_large),
            ("mixed-large", fixture::mixed_large),
            ("read", |s| {
                fixture::demo(s);
                s.inspect(1);
            }),
            ("offline", fixture::offline),
            ("update", |s| {
                fixture::offline(s);
                s.update = Some(update::Update { version: semver::Version::new(1, 0, 0), skip_file: None });
            }),
        ],
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        min_size: Some((960.0, 560.0)),
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        ..AppSpec::without_init("Open Review", (1360.0, 860.0), ui::view)
    };
    let capture = is_capture(launch_args());
    let viewed = if capture { Viewed::in_memory() } else { Viewed::load() };
    App::new(spec)
        // The title bar, menus and tooltips too, whatever the system is set to.
        .color_scheme(ColorScheme::Dark)
        .chrome(rune::Chrome { drag_regions: true, ..rune::Chrome::DEFAULT })
        .modifier_keys()
        .on_quit(on_quit)
        .init(move || {
            let mut state = State::new(viewed);
            if !capture && let Some(dir) = viewed::data_dir() {
                state.load_list_width(dir.join("changes-width.txt"));
            }
            state
        })
        .run();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_args_disable_local_state() -> Result<(), rune::tooling::StartError> {
        let capture = |args: &[&str]| {
            Args::try_parse_from(args.iter().map(|a| (*a).to_owned()).collect())
                .map(|(args, _)| is_capture(&args))
        };
        for (flag, value) in [
            ("--scene", "demo"), ("--snap", "out.png"), ("--tree", "out.json"),
            ("--video", "out.mp4"), ("--frames", "2"), ("--strip", "out.png"),
            ("--html", "out.html"), ("--trace", "out.jsonl"), ("--script", "steps.json"),
        ] {
            assert!(capture(&[flag, value])?, "{flag}");
        }
        assert!(capture(&["--native", "--script", "steps.json"])?);
        assert!(capture(&["--native", "--trace", "out.jsonl"])?);
        assert!(!capture(&["--theme", "dark"])?);
        Ok(())
    }
}
