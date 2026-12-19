//! Sizes, sight, closing, and a window that is dragged.

use core::time::Duration;

use cleantest_sim_wayland::{Act, Button, Point};
use devlib_wayland::{Edge, Event, PollError, Press, Size, States};

use worldports::prelude::*;

use super::{Program, lived, soon, with, with_seen};

fn sizes(came: &[Event]) -> Vec<(Size, Size, States)> {
    let sizes = came.iter().filter_map(|e| match e {
        Event::Resized { size, pixels, states, .. } => Some((*size, *pixels, *states)),
        _ => None,
    });
    sizes.collect()
}

#[test]
fn a_script_resizes_hides_and_closes() {
    const SCRIPT: &str = "
script:
  - { at: 500ms, resize: { to: [300, 200] } }
  - { at: 1s, rescale: 1.5 }
  - { at: 1500ms, hide: options }
  - { at: 2s, show: options }
  - { at: 2500ms, close_asked: options }
";
    with_seen("wayland-sizes", SCRIPT, |w, desktop| {
        let (came, seen) = lived(w, desktop);
        seen.assert_clean();
        let sizes = sizes(&came);
        let large = Size::new(300, 200);
        assert!(sizes.iter().any(|(size, pixels, _)| *size == large && *pixels == large), "{sizes:?}");
        assert!(sizes.iter().any(|(size, pixels, _)| *size == large && *pixels == Size::new(450, 300)), "{sizes:?}");
        let hidden: Vec<_> = sizes.iter().map(|(.., s)| s.suspended).collect();
        let (gone, back) = (hidden.iter().position(|h| *h), hidden.iter().rposition(|h| *h));
        assert!(gone.is_some() && back < Some(hidden.len() - 1), "{hidden:?}");
        assert_eq!(came.iter().filter(|e| matches!(e, Event::CloseAsked { .. })).count(), 1);
    });
}

#[test]
fn a_ping_ends_who_does_not_look() {
    with("wayland-ping", "script: [ { at: 1s, ping: 500ms } ]", |w, _| {
        let mut program = Program::open(w);
        program.live(Duration::from_secs(3)).expect("a program that looks");
    });
    with_seen("wayland-no-pong", "script: [ { at: 1s, ping: 500ms } ]", |w, desktop| {
        let mut program = Program::open(w);
        w.clock().sleep_by(w.clock().now() + Duration::from_secs(3));
        let why = program.die();
        // `unresponsive`, by the protocol.
        assert!(
            matches!(
                why,
                PollError::Protocol {
                    interface: "xdg_wm_base",
                    code: 6,
                    ..
                }
            ),
            "{why:?}"
        );
        assert_eq!(desktop.stop().refused.len(), 1);
    });
}

#[test]
fn a_global_is_taken_back() {
    with("wayland-withdraw", "script: [ { at: 1s, withdraw: wp_viewporter } ]", |w, _| {
        let why = Program::open(w).die();
        assert!(matches!(why, PollError::Withdrawn { what: "wp_viewporter" }), "{why:?}");
    });
}

const PRESSED: &str = "script: [ { at: 500ms, press: { at: [50, 50] } } ]";

/// The press that came, for a drag.
fn pressed(program: &mut Program) -> Press {
    let came = program.live(Duration::from_secs(1)).expect("a connection");
    let mut presses = came.iter().filter_map(|e| if let Event::Pointer(p) = e { p.buttons().find_map(|b| b.press) } else { None });
    presses.next_back().expect("a press")
}

/// As `cosmic-comp` does: nothing is said of a frame's light while its window is moved, and the
/// turns to draw go on.
#[test]
fn a_moved_window_draws_and_is_told_nothing() {
    with("wayland-move", PRESSED, |w, desktop| {
        let mut program = Program::open(w);
        let press = pressed(&mut program);
        program.window.start_move(press).expect("a move");
        program.live(Duration::from_millis(200)).expect("a connection");
        let moved = program.live(Duration::from_secs(1)).expect("a connection");
        let count = |came: &[Event], what: fn(&Event) -> bool| came.iter().filter(|e| what(e)).count();
        assert_eq!(count(&moved, |e| matches!(e, Event::Presented { .. })), 0);
        assert!(count(&moved, |e| matches!(e, Event::DrawNow { .. })) > 40);
        desktop.act(Act::Lift(Button::Left));
        let after = program.live(Duration::from_secs(1)).expect("a connection");
        assert!(count(&after, |e| matches!(e, Event::Presented { .. })) > 40);
    });
}

#[test]
fn an_edge_is_dragged() {
    with("wayland-edge", PRESSED, |w, desktop| {
        let mut program = Program::open(w);
        let before = program.window.size();
        let press = pressed(&mut program);
        program.window.start_resize(press, Edge::BottomRight).expect("a drag");
        program.live(Duration::from_millis(100)).expect("a connection");
        desktop.act(Act::Point(Point { to: [80.0, 60.0], on: None }));
        program.live(Duration::from_millis(100)).expect("a connection");
        assert!(program.window.states().resizing);
        let wanted = Size::new(before.width + 30, before.height + 10);
        assert_eq!(program.window.size(), wanted);
        desktop.act(Act::Lift(Button::Left));
        program.live(Duration::from_millis(100)).expect("a connection");
        assert!(!program.window.states().resizing);
        assert_eq!(program.window.size(), wanted);
        assert!(program.comp.poll_by(soon(w)).is_ok());
    });
}
