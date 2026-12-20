//! Testing without a window: pure state methods, a headless Runtime, and an #[ignore]d live test.
use rune::tok;
use rune::{AppSpec, Cx, El, col, el, text};

#[derive(Default)]
struct State {
    items: Vec<String>,
    selected: usize,
    /// Made-up data: scenes never touch the network.
    loaded: bool,
}

#[cfg(test)]
impl State {
    /// Logic lives here, not in closures, so tests need no Runtime.
    fn next(&mut self) {
        if self.selected + 1 < self.items.len() {
            self.selected += 1;
        }
    }
}

fn demo(s: &mut State) {
    s.items = vec!["alpha.rs".into(), "beta.rs".into(), "gamma.rs".into()];
    s.loaded = true;
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let t = tok::theme(true);
    let mut list = col().key("list").gap(4.0);
    for (i, name) in s.items.iter().enumerate() {
        // Key by identity, never by index into a list that reorders.
        list = list.child(
            el().key(format!("row-{name}")).role("button").label(name.clone()).focusable(true)
                .size(160.0, 24.0)
                .fill(if i == s.selected { t.control_off } else { t.bg })
                .on_press(move |s: &mut State| s.selected = i)
                .child(text(name.clone()).color(t.text)),
        );
    }
    col().w_full().h_full().fill(t.bg).child(list)
}

fn main() {
    rune::run(AppSpec::<State> {
        scenes: &[("demo", demo)],
        ..AppSpec::new("Tests", (320.0, 240.0), State::default, view)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    fn runtime() -> Runtime<State> {
        let mut s = State::default();
        demo(&mut s);
        let mut rt = Runtime::new(s, view, (320.0, 240.0), Env { system_dark: true, scale: 2.0 });
        rt.frame(0.0);
        rt
    }

    #[test]
    fn pure_state_needs_no_runtime() {
        let mut s = State::default();
        demo(&mut s);
        s.next();
        s.next();
        s.next();
        assert_eq!(s.selected, 2, "clamped at the last row");
    }

    #[test]
    fn tapping_a_row_selects_it() {
        let mut rt = runtime();
        let (x, y) = rt.find("row-gamma.rs").expect("row is laid out");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.selected, 2);
    }

    #[test]
    fn layout_is_assertable() {
        let rt = runtime();
        let ([_, y0, w, h], _) = rt.presented("row-alpha.rs").expect("presented");
        let ([_, y1, ..], opacity) = rt.presented("row-beta.rs").expect("presented");
        assert_eq!((w, h), (160.0, 24.0));
        assert!(y1 > y0 && opacity > 0.99);
    }

    #[test]
    fn key_events_reach_the_runtime() {
        let mut rt = runtime();
        rt.key(KeyEvent { key: Key::Text("j".into()), mods: Mods::default() });
        rt.frame(1.0 / 60.0);
        // No on_key handler in this view, so nothing moved: the call is the point.
        assert_eq!(rt.state.selected, 0);
    }

    /// Placeholder for a live test: `cargo test --examples -- --ignored live`.
    #[test]
    #[ignore]
    fn live_talks_to_the_real_service() {}
}
