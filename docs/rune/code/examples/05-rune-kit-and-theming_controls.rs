//! Common rune-kit controls: Button, IconButton, SegmentedControl, Checkbox, Badge, Divider,
//! Keybind, ListRow, Callout, Skeleton, Spinner, Loader, Progress.
//! `cargo run --example 05-rune-kit-and-theming_controls -- --snap out.png --size 640x620`

use rune::{AppSpec, Cx, El, col, el, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, Checkbox, ControlSize, Divider, IconButton,
    IconButtonVariant, Keybind, ListRow, Loader, Progress, SegmentedControl, Skeleton, Spinner,
};
use rune_theme_opencode::icons as ic;

#[derive(Default)]
struct App {
    tab: usize,
    checked: bool,
    last: String,
}

fn init() -> App {
    App { tab: 0, checked: true, last: String::from("nothing pressed") }
}

fn view(s: &App, cx: &mut Cx<App>) -> El {
    let k = rune_theme_opencode::kit(cx.system_dark());
    let c = &k.c;

    let buttons = row()
        .gap(8.0)
        .items_center()
        .child(Button::new("Save").variant(ButtonVariant::Contrast).on_press(|s: &mut App| s.last = "Save".into()).build(&k))
        .child(Button::new("Delete").variant(ButtonVariant::Danger).build(&k))
        .child(Button::new("Cancel").variant(ButtonVariant::Ghost).build(&k))
        .child(Button::new("More").icon(&ic::PLUS).variant(ButtonVariant::Outline).on_press(|s: &mut App| s.last = "More".into()).build(&k))
        .child(IconButton::new(&ic::CLOSE).label("Close").variant(IconButtonVariant::Ghost).on_press(|s: &mut App| s.last = "Close".into()).build(&k));

    let segmented = SegmentedControl::new(&["Unified", "Split"], Some(s.tab))
        .label("Diff mode")
        .width(Some(180.0))
        .on_pick(|s: &mut App, i, _| s.tab = i);

    let badges = row()
        .gap(8.0)
        .items_center()
        .child(Badge::new("Neutral").build(&k))
        .child(Badge::new("Accent").variant(BadgeVariant::Accent).build(&k))
        .child(Badge::new("Failed").variant(BadgeVariant::Danger).build(&k))
        .child(Keybind::new(&["⌘", "K"]).build(&k));

    let list = col()
        .gap(4.0)
        .child(
            ListRow::new("Auto-save")
                .description("Write changes after a short pause")
                .control_size(ControlSize::Small)
                .trailing_accessory(Badge::new("On").variant(BadgeVariant::Success).build(&k))
                .on_press(|s: &mut App| s.last = "row".into())
                .build(&k),
        )
        .child(
            ListRow::new("Open settings")
                .description("Theme, fonts and keybindings")
                .chevron()
                .on_press(|s: &mut App| s.last = "settings".into())
                .build(&k),
        );

    col()
        .w_full()
        .h_full()
        .fill(c.bg_base)
        .padding(20.0)
        .gap(14.0)
        .child(buttons)
        .child(segmented.build(&k))
        .child(badges)
        .child(Checkbox::new(s.checked).label("Wrap long lines").on_toggle(|s: &mut App| s.checked = !s.checked).build(&k))
        .child(Divider::horizontal().build(&k))
        .child(list)
        .child(
            Callout::warning()
                .title("Unsaved changes")
                .description("Save before closing to keep your edits.")
                .build(&k),
        )
        .child(
            row().gap(10.0).items_center()
                .child(Skeleton::new().width(120.0).height(12.0).build(&k))
                .child(Skeleton::new().circle(20.0).build(&k))
                .child(Spinner::new().build(&k))
                .child(Loader::new().build(&k))
                .child(el().w(120.0).child(Progress::new(Some(0.4)).build(&k))),
        )
        .child(text(format!("last: {}", s.last)).font(k.ty.caption()).color(c.text_muted))
}

fn main() {
    rune::run(AppSpec::new("Controls", (640.0, 620.0), init, view));
}
