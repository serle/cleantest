//! The keyboard and the pointer.

use core::time::Duration;

use devlib_wayland::{Button, Cursor, Event, Key, KeyCode, Pointer};

use worldports::prelude::*;

use super::{Program, lived, with, with_seen};

fn keys(came: &[Event]) -> Vec<Key> {
    came.iter().filter_map(|e| if let Event::Key(key) = e { Some(*key) } else { None }).collect()
}

fn pointers(came: &[Event]) -> Vec<Pointer> {
    came.iter().filter_map(|e| if let Event::Pointer(p) = e { Some(*p) } else { None }).collect()
}

const A: KeyCode = KeyCode(30);

#[test]
fn a_held_key_repeats_with_its_modifiers() {
    const SCRIPT: &str = "
script:
  - { at: 500ms, focus: options }
  - { at: 600ms, key: { press: KEY_A, for: 1s } }
  - { at: 2s, key: { press: KEY_LEFTSHIFT, for: 200ms } }
  - { at: 2050ms, key: { press: KEY_A } }
  - { at: 2500ms, unfocus: options }
";
    with_seen("wayland-keys", SCRIPT, |w, desktop| {
        let (came, seen) = lived(w, desktop);
        seen.assert_clean();
        let focus = came.iter().position(|e| matches!(e, Event::Focus { .. })).expect("focus");
        let unfocus = came.iter().position(|e| matches!(e, Event::Unfocus { .. })).expect("no focus");
        assert!(focus < unfocus);
        let keys = keys(&came);
        let repeats = keys.iter().filter(|k| k.repeat).count();
        // 400 ms of repeating, 25 times a second.
        assert!((10..=11).contains(&repeats), "{repeats} repeats");
        let pressed: Vec<_> = keys.iter().filter(|k| !k.repeat && k.code == A).map(|k| (k.down, k.modifiers.shift())).collect();
        assert_eq!(pressed, [(true, false), (false, false), (true, true), (false, true)]);
    });
}

#[test]
fn the_pointer_comes_clicks_scrolls_and_goes() {
    const SCRIPT: &str = "
script:
  - { at: 500ms, point: { to: [10, 20] } }
  - { at: 600ms, click: { at: [30, 40], button: right } }
  - { at: 700ms, scroll: { wheel: [0, -2] } }
  - { at: 800ms, scroll: { wheel: [1, 0] } }
  - { at: 900ms, scroll: { fingers: [3, 4.5] } }
  - { at: 1s, point_away }
";
    with_seen("wayland-pointer", SCRIPT, |w, desktop| {
        let (came, seen) = lived(w, desktop);
        seen.assert_clean();
        let came = pointers(&came);
        assert!(came[0].entered && (came[0].at.x, came[0].at.y) == (10.0, 20.0), "{:?}", came[0]);
        let buttons: Vec<_> = came.iter().flat_map(Pointer::buttons).map(|b| (b.button, b.is_down())).collect();
        assert_eq!(buttons, [(Button::RIGHT, true), (Button::RIGHT, false)]);
        let scrolls = came.iter().map(|p| p.scroll).filter(|s| *s != devlib_wayland::Scroll::default());
        let scrolls: Vec<_> = scrolls.map(|s| (s.distance, s.steps120, s.ended, s.finger)).collect();
        let expected = [
            ([0.0, -30.0], [0, -240], [false; 2], false),
            ([15.0, 0.0], [120, 0], [false; 2], false),
            ([3.0, 4.5], [0, 0], [false; 2], true),
            ([0.0, 0.0], [0, 0], [true; 2], true),
        ];
        assert_eq!(scrolls, expected);
        assert!(came.last().expect("events").exited);
    });
}

#[test]
fn a_cursor_is_chosen() {
    with_seen("wayland-cursor", "script: [ { at: 500ms, point: { to: [5, 5] } } ]", |w, desktop| {
        let mut program = Program::open(w);
        program.comp.set_cursor(Cursor::Text).expect("a cursor");
        program.live(Duration::from_secs(1)).expect("a connection");
        drop(program);
        let seen = desktop.stop();
        seen.assert_clean();
        assert_eq!(seen.cursors.last(), Some(&(Cursor::Text as u32)), "{:?}", seen.cursors);
    });
}

/// More input than a program is kept is said to be lost, once; what comes after it arrives.
#[test]
fn a_flood_is_lost_and_said() {
    const SCRIPT: &str = "
script:
  - { at: 500ms, focus: options }
  - { at: 600ms, point: { to: [5, 5] } }
  - { at: 1s, input_flood: 4000 }
  - { at: 4s, key: { press: KEY_A } }
";
    with("wayland-flood", SCRIPT, |w, _| {
        let mut program = Program::open(w);
        program.live(Duration::from_millis(700)).expect("a connection");
        w.clock().sleep_by(w.clock().now() + Duration::from_secs(2));
        let came = program.live(Duration::from_secs(3)).expect("a connection");
        assert_eq!(came.iter().filter(|e| matches!(e, Event::InputLost { .. })).count(), 1);
        let keys: Vec<_> = keys(&came).iter().map(|k| (k.code, k.down)).collect();
        assert_eq!(keys[keys.len() - 2..], [(A, true), (A, false)]);
    });
}

/// A seat that loses its keyboard takes the focus with it, and gives both back.
#[test]
fn a_seat_loses_its_keyboard() {
    const SCRIPT: &str = "
script:
  - { at: 500ms, focus: options }
  - { at: 1s, seat_has: { keyboard: false, pointer: true } }
  - { at: 1200ms, key: { press: KEY_A } }
  - { at: 2s, seat_has: { keyboard: true, pointer: true } }
";
    with_seen("wayland-seat", SCRIPT, |w, desktop| {
        let (came, seen) = lived(w, desktop);
        seen.assert_clean();
        assert_eq!(keys(&came), []);
        assert_eq!(seen.count("wl_seat.get_keyboard"), 2);
        assert!(came.iter().any(|e| matches!(e, Event::Unfocus { .. })), "{came:?}");
    });
}
