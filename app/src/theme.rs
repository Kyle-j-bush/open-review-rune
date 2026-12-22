//! Colors and sizes from `docs/design-system.md`. Dark first; light is the fallback.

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
}

pub fn tokens(dark: bool) -> Tokens {
    if dark {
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
        }
    } else {
        Tokens {
            nav: rgb(0xF7F7F7),
            list: rgb(0xFAFAFA),
            diff: rgb(0xFFFFFF),
            raised: rgb(0xFAFAFA),
            hover: rgba(0x0000000A),
            selected: rgb(0xE7EBFE),
            border: rgba(0x00000014),
            text: rgb(0x161616),
            text2: rgb(0x5C5C5C),
            text3: rgb(0x5C5C5C),
            accent: rgb(0x3B5CF6),
            track: rgba(0x00000014),
            gap: rgb(0xF3F5FA),
            added: rgb(0x167A3A),
            modified: rgb(0x8A6508),
            deleted: rgb(0xB82D35),
            danger: rgb(0xB82D35),
            added_bg: rgb(0xEAF7EE),
            deleted_bg: rgb(0xFEF2F3),
        }
    }
}

/// Keep OpenCode's typefaces, with a 12 pt minimum for metadata.
pub fn kit(dark: bool) -> Kit {
    let mut k = rune_theme_opencode::kit(dark).clone();
    k.c.text_faint = tokens(dark).text3;
    k.ty.small = k.ty.text_xsmall;
    k.ty.small_medium = k.ty.text_xsmall_medium;
    k
}

/// Diff colors (design-system §3.4).
pub fn diff_look(k: &Kit) -> DiffLook {
    let look = DiffLook::from_kit(k);
    if k.dark {
        look.bg(rgb(0x161616))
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
    } else {
        look.bg(rgb(0xFFFFFF))
            .text(rgb(0x161616))
            .muted(rgb(0x5C5C5C))
            .faint(rgb(0x6B6B6B))
            .border(rgba(0x00000014))
            .header(rgb(0xFAFAFA))
            .hover(rgba(0x00000008))
            .added(rgb(0xEAF7EE), rgb(0xD9F1E1), rgb(0xB5E3C5))
            .added_bar(rgb(0x198B43))
            .added_number(rgb(0x167A3A))
            .added_count(rgb(0x167A3A))
            .removed(rgb(0xFEF2F3), rgb(0xFDE5E6), rgb(0xFBCED1))
            .removed_bar(rgb(0xB82D35))
            .removed_number(rgb(0xB82D35))
            .removed_count(rgb(0xB82D35))
            .gap(rgb(0xF3F5FA))
            .separator(rgb(0xF5F5F5))
            .empty(rgb(0xFAFAFA))
            .selected(rgb(0xE7EBFE), rgb(0xD8DEFD))
            .selection(rgba(0x3B5CF63D))
            .accent(rgb(0x3B5CF6), rgb(0xFFFFFF))
    }
}

/// Sizes (design-system §5).
pub mod size {
    pub const NAV_W: f32 = 240.0;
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
    pub const TITLEBAR_H: f32 = 28.0;
    pub const HEADER_H: f32 = 72.0;
    pub const HANDLE: f32 = 12.0;
    pub const TOOLBAR_H: f32 = 36.0;
    pub const HINTS_H: f32 = 24.0;
    pub const ROW_H: f32 = 28.0;
    pub const FILE_ROW_H: f32 = 26.0;
    pub const GROUP_H: f32 = 24.0;
}
