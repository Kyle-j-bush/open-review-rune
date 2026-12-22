//! Colors and sizes from `docs/design-system.md`. Dark only: nothing here or in the
//! views may follow the system's light setting (`clippy.toml` rejects `Cx::system_dark`).

use rune::Color;
use rune_kit::Kit;
use rune_kit::diff::DiffLook;

fn rgb(hex: u32) -> Color {
    Color::srgb(hex)
}

fn rgba(hex: u32) -> Color {
    Color::srgba(hex)
}

/// App-only colors on top of OpenCode's kit.
#[derive(Clone, Copy)]
pub struct Tokens {
    pub nav: Color,
    pub list: Color,
    pub diff: Color,
    pub raised: Color,
    pub hover: Color,
    pub selected: Color,
    pub border: Color,
    pub text: Color,
    pub text2: Color,
    pub text3: Color,
    pub accent: Color,
    pub track: Color,
    /// Folded unchanged lines in the diff (matches `diff_look`'s gap).
    pub gap: Color,
    pub added: Color,
    pub modified: Color,
    pub deleted: Color,
    pub danger: Color,
    /// Row tints for a passing and a failing check in the timeline.
    pub added_bg: Color,
    pub deleted_bg: Color,
    /// The words that changed, on top of those (matches `diff_look`'s words).
    pub added_word: Color,
    pub deleted_word: Color,
}

pub fn tokens() -> Tokens {
    Tokens {
        nav: rgb(0x111111),
        list: rgb(0x141414),
        diff: rgb(0x161616),
        raised: rgb(0x242424),
        hover: rgba(0xFFFFFF0F),
        selected: rgb(0x1B213D),
        border: rgba(0xFFFFFF14),
        text: rgb(0xFAFAFA),
        text2: rgb(0xAEAEAE),
        text3: rgb(0x999999),
        accent: rgb(0x7698FD),
        track: rgba(0xFFFFFF14),
        gap: rgb(0x181D2A),
        added: rgb(0x6BD586),
        modified: rgb(0xF2CF76),
        deleted: rgb(0xF17471),
        danger: rgb(0xF17471),
        added_bg: rgb(0x16261C),
        deleted_bg: rgb(0x2F1C1C),
        added_word: rgb(0x29643C),
        deleted_word: rgb(0x6A292C),
    }
}

/// Keep OpenCode's typefaces, with a 12 pt minimum for metadata.
pub fn kit() -> Kit {
    let mut k = rune_theme_opencode::kit(true).clone();
    k.c.text_faint = tokens().text3;
    k.ty.small = k.ty.text_xsmall;
    k.ty.small_medium = k.ty.text_xsmall_medium;
    k
}

/// Diff colors (design-system §3.4).
pub fn diff_look(k: &Kit) -> DiffLook {
    DiffLook::from_kit(k)
        .bg(rgb(0x161616))
        .text(rgb(0xFAFAFA))
        .muted(rgb(0xAEAEAE))
        .faint(rgb(0x8A8A8A))
        .border(rgba(0xFFFFFF14))
        .header(rgb(0x1D1D1D))
        .hover(rgba(0xFFFFFF0A))
        .added(rgb(0x16261C), rgb(0x173221), rgb(0x29643C))
        .added_bar(rgb(0x6BD586))
        .added_number(rgb(0x8CCB9C))
        .added_count(rgb(0x6BD586))
        .removed(rgb(0x2F1C1C), rgb(0x402021), rgb(0x6A292C))
        .removed_bar(rgb(0xF17471))
        .removed_number(rgb(0xE39A98))
        .removed_count(rgb(0xF17471))
        .gap(rgb(0x181D2A))
        .separator(rgb(0x222222))
        .empty(rgb(0x1C1C1C))
        .selected(rgb(0x1D233E), rgb(0x212B59))
        .selection(rgba(0x3B5CF659))
        .accent(rgb(0x3B5CF6), rgb(0xFFFFFF))
}

/// Sizes (design-system §5).
pub mod size {
    pub const LIST_W: f32 = 300.0;
    pub const LIST_MIN_W: f32 = 240.0;
    pub const DIFF_MIN_W: f32 = 480.0;
    pub const MAP_MIN_W: f32 = 320.0;
    /// Room for every column of the Map's file list.
    pub const LIST_WIDE_W: f32 = 560.0;
    /// Each of the Map and the diff, when they stack.
    pub const STACK_MIN_H: f32 = 160.0;
    /// The symbol details under the Map's cards, when there's room.
    pub const DETAILS_H: f32 = 248.0;
    pub const HEADER_H: f32 = 72.0;
    pub const HANDLE: f32 = 12.0;
    pub const TOOLBAR_H: f32 = 36.0;
    pub const HINTS_H: f32 = 24.0;
    pub const ROW_H: f32 = 28.0;
    pub const FILE_ROW_H: f32 = 26.0;
}
