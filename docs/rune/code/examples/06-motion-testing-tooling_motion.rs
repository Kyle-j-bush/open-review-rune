//! Springs, per-change motion, a looping Cycle and hover motion.
use rune::tok::{self, motion};
use rune::{AppSpec, Cx, Cycle, El, Tx, col, el, row, text};

/// Loops opacity 1.0 -> 0.35 -> 1.0. Reduced motion holds `still`.
const PULSE: Cycle = Cycle {
    period: 1.6,
    phase: 0.0,
    stops: &[(0.0, 1.0), (0.5, 0.35), (1.0, 1.0)],
    still: 1.0,
    fps: Cycle::DISPLAY_RATE,
};

#[derive(Default)]
struct State {
    on: bool,
    busy: bool,
    drag_x: f32,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let t = tok::theme(true);
    let knob = el().key("knob").size(18.0, 18.0).radius(9.0).fill(t.knob)
        .absolute(if s.on { 18.0 } else { 2.0 }, 2.0);
    // Springs are inherited by the subtree: put one on the control that owns the change.
    let switch = el().key("switch").role("switch").label("Lights").checked(s.on).focusable(true)
        .size(38.0, 22.0).radius(11.0)
        .fill(if s.on { tok::accent(0, true) } else { t.control_off })
        .motion(motion::SNAP)
        .on_press(|s: &mut State| s.on = !s.on)
        .child(knob);
    // Looping state: one tiny dot, not the whole row.
    let dot = el().key("busy").size(6.0, 6.0).radius(3.0).fill(t.text).cycle(PULSE);
    // Hover gets its own curves: quick in, a bit slower out.
    let hoverable = el().key("hover").size(80.0, 28.0).radius(6.0).fill(t.control_off)
        .hover_motion(motion::INSTANT, motion::SNAP_EXIT);
    // A drag follows the hand exactly: instant, not a spring.
    let handle = el().key("handle").size(16.0, 16.0).fill(t.text).absolute(s.drag_x, 0.0)
        .on_press(|s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.drag_x += 8.0;
        });
    col().w_full().h_full().center().gap(12.0).fill(t.bg)
        .child(text(if s.busy { "Working" } else { "Idle" }).color(t.text))
        .child(row().gap(8.0).child(switch).child(dot))
        .child(hoverable)
        .child(handle)
}

fn main() {
    rune::run(AppSpec::<State> {
        scenes: &[("on", |s| s.on = true)],
        ..AppSpec::new("Motion", (320.0, 240.0), State::default, view)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn cycle_samples_are_pure() {
        assert_eq!(PULSE.sample(0.0), 1.0);
        assert!((PULSE.sample(0.8) - 0.35).abs() < 1e-4, "halfway through the period");
        assert!((PULSE.sample(1.6) - 1.0).abs() < 1e-4, "wraps");
    }

    #[test]
    fn switch_springs_to_the_new_place() {
        let mut rt = Runtime::new(State::default(), view, (320.0, 240.0), Env { system_dark: true, scale: 2.0 });
        rt.frame(0.0);
        let (x, y) = rt.find("switch").expect("switch is laid out");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        let early = rt.presented("knob").map(|p| p.0[0]).unwrap_or_default();
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        let end = rt.presented("knob").map(|p| p.0[0]).unwrap_or_default();
        assert!(rt.state.on);
        assert!(early < end, "still travelling after one frame: {early} < {end}");
    }
}
