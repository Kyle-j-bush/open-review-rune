//! Building a `Kit`: OpenCode theme, neutral kit, palette overrides, and colour constructors.
//! `cargo run --example 05-rune-kit-and-theming_kit_theme -- --snap out.png --theme dark --size 520x320`

use rune::{Anim, AppSpec, Color, Curve, Cx, Easing, El, col, el, oklch, row, text};
use rune_kit::{Button, ButtonVariant, Glyphs, Kit, Palette, PaletteSeed, Radius, StateColors, TextRole, glyphs};
use rune_theme_opencode::{FAMILIES, FONTS};

#[derive(Clone, Copy)]
struct App {
    custom: bool,
}

fn init() -> App {
    App { custom: false }
}

/// OpenCode's kit untouched, or the same kit with a few fields swapped.
fn kit(dark: bool, custom: bool) -> Kit {
    if !custom {
        return rune_theme_opencode::kit(dark).clone();
    }
    let base = rune_theme_opencode::kit(dark).clone();
    Kit {
        // Palette is Copy: copy the inherited palette, then replace named fields.
        c: Palette {
            bg_accent: Color::srgb(0xE5484D),
            text_accent: Color::srgb(0xE5484D),
            success: StateColors { icon: oklch(0.72, 0.17, 150.0), ..base.c.success },
            ..base.c
        },
        radius: Radius { md: 10.0, ..base.radius },
        glyph: Glyphs { copy: &rune_theme_opencode::icons::COPY, ..glyphs::DEFAULT },
        motion: base
            .motion
            .hover_motion(Anim::INSTANT, Curve::tween(0.12, Easing::EASE_OUT))
            .press_motion(Curve::tween(0.08, Easing::EASE_OUT), Curve::tween(0.16, Easing::EASE_OUT)),
        ..base
    }
}

fn view(s: &App, cx: &mut Cx<App>) -> El {
    let k = kit(cx.system_dark(), s.custom);
    let c = &k.c;
    col()
        .w_full()
        .h_full()
        .fill(c.bg_base)
        .padding(20.0)
        .gap(12.0)
        .child(text("rune-kit theming").font(k.ty.ui_medium).color(c.text_base))
        .child(text("Secondary line").font(k.ty.caption()).color(c.text_muted))
        .child(text("mono 0xE5484D").font(k.ty.mono).color(k.role_color(TextRole::Code)))
        .child(
            row().gap(8.0).items_center()
                .child(el().size(24.0, 24.0).radius(k.radius.md).fill(c.layer_02).border(1.0, c.border_base))
                .child(el().size(24.0, 24.0).radius(k.radius.md).fill(c.bg_accent))
                .child(Button::new("Toggle palette").variant(ButtonVariant::Ghost).on_press(|s: &mut App| s.custom = !s.custom).build(&k)),
        )
}

fn main() {
    // Derive a whole kit from three seed colours.
    let seeded = Kit::from_palette(PaletteSeed {
        bg: Color::BLACK,
        fg: Color::WHITE,
        accent: Color::srgba(0xE5484DFF),
    });
    assert!(seeded.dark);

    // Override one semantic text role on an existing kit.
    let mut k = Kit::neutral(true);
    k.roles.link = Some(oklch(0.70, 0.15, 220.0));
    assert_eq!(k.role_color(TextRole::Link), oklch(0.70, 0.15, 220.0));
    assert_eq!(k.role_color(TextRole::Meta), k.c.text_muted);
    assert_eq!((k.ty.ui.size, k.ty.ui.line_height), (13.0, 20.0));
    assert_eq!(k.radius.sm, 4.0);

    rune::run(AppSpec {
        fonts: FONTS,
        families: FAMILIES,
        ..AppSpec::new("Kit theming", (520.0, 320.0), init, view)
    });
}
