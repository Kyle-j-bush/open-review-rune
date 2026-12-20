//! DiffView end to end: parse_folded, from_texts, DiffLook overrides, custom file header,
//! split/unified, file navigation, collapse, reload by path, custom highlighter.
//! `cargo run --example 05-rune-kit-and-theming_diff -- --snap out.png --size 900x560`

use rune::{AppSpec, Color, Cx, El, Key, KeyEvent, Tx, col, el, row, text};
use rune_kit::diff::{DiffMode, DiffState, DiffView, FileDiff, FoldRow, parse_folded};
use rune_kit::syntax::Highlighter;
use rune_kit::SegmentedControl;

const PATCH: &str = "diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,9 +1,9 @@
 fn a() {}
 fn b() {}
 fn c() {}
 fn d() {}
-fn e() { 1 }
+fn e() { 2 }
 fn f() {}
 fn g() {}
 fn h() {}
 fn i() {}
";

const CONTEXT_LINES: u32 = 3;

struct State {
    diff: DiffState,
    /// Paths in the same order as `diff.files()`, so a reload can find the file you were on.
    paths: Vec<String>,
}

fn load() -> Vec<FileDiff> {
    // Patch text: parse and fold in one pass (do this on a worker thread for big diffs).
    let mut files = parse_folded(PATCH, CONTEXT_LINES);
    // Two texts: from_texts keeps both, so folded gaps can expand.
    files.push(FileDiff::from_texts("README.md", "# Title\n\nold\n", "# Title\n\nnew\n"));
    files
}

fn init() -> State {
    let files = load();
    let paths = files.iter().map(|f| f.path().to_owned()).collect();
    let mut diff = DiffState::new(files);
    // Optional: colour code your own way. The default is the built-in highlighter.
    diff.set_highlighter(Highlighter::new(|lang, code| {
        Highlighter::builtin().highlight(lang, code).to_vec()
    }));
    State { diff, paths }
}

/// Reload without losing your place: skip identical input, restore by path.
fn reload(s: &mut State, files: Vec<FileDiff>, tx: &mut Tx) {
    let paths: Vec<String> = files.iter().map(|f| f.path().to_owned()).collect();
    if paths == s.paths && files.iter().zip(s.diff.files()).all(|(a, b)| a == b) {
        return; // set_files would reset folds, selection and scroll for nothing
    }
    let current = s.paths.get(s.diff.visible_file()).cloned();
    s.diff.set_files(files);
    s.paths = paths;
    if let Some(i) = current.and_then(|p| s.diff.file_index(&p)) {
        s.diff.scroll_to_file(i, tx);
    }
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match &ev.key {
        Key::Text(t) if t == "r" => {
            reload(s, load(), tx);
            true
        }
        Key::Text(t) if t == "c" => {
            let f = s.diff.visible_file();
            let now = !s.diff.collapsed(f);
            s.diff.set_collapsed(f, now); // one call, not a loop
            true
        }
        _ => s.diff.key(ev, tx), // j/k hunks, ]/[ files, arrows, Cmd+C
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = rune_theme_opencode::kit(cx.system_dark()).clone();
    let c = k.c;

    let modes = SegmentedControl::new(&["Unified", "Split"], Some(usize::from(s.diff.mode() == DiffMode::Split)))
        .width(Some(160.0))
        .on_pick(|s: &mut State, i, _| s.diff.set_mode(if i == 1 { DiffMode::Split } else { DiffMode::Unified }));

    // Start from the kit, override only what the design needs.
    let look = rune_kit::diff::DiffLook::from_kit(&k)
        .bg(c.bg_base)
        .added(Color::srgb(0x16261C), Color::srgb(0x173221), Color::srgb(0x29643C))
        .removed(Color::srgb(0x2F1C1C), Color::srgb(0x402021), Color::srgb(0x6A292C));

    let kh = k.clone();
    let diff = DiffView::new(|s: &State| &s.diff, |s: &mut State| &mut s.diff)
        .key("review-diff")
        .look(look)
        .fold_row(FoldRow::Summary)
        .header_height(28.0) // must match the height your file_header lays out for
        .file_header(move |s: &State, file, collapsed| {
            row()
                .w_full()
                .h_full()
                .px(12.0)
                .gap(8.0)
                .items_center()
                .fill(kh.c.layer_01)
                .child(text(if collapsed { "▸" } else { "▾" }).font(kh.ty.small).color(kh.c.text_muted))
                .child(text(s.paths[file].clone()).font(kh.ty.mono).color(kh.c.text_base))
        })
        .build(s, &k);

    col()
        .w_full()
        .h_full()
        .fill(c.bg_base)
        .child(row().w_full().h(36.0).px(12.0).items_center().child(el().grow(1.0)).child(modes.build(&k)))
        .child(diff)
}

fn main() {
    rune::run(AppSpec {
        on_key: Some(on_key),
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        ..AppSpec::new("Diff", (900.0, 560.0), init, view)
    });
}
