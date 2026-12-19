//! A compositor that goes wrong: the faults by count, and those by time.

use core::time::Duration;

use cleantest_contract::SimWorld;
use cleantest_sim_wayland::{
    SimCompositor,
    conformance::{Picture as _, Pictures as _, SimPictures},
};
use devlib_wayland::{Event, FrameId, PollError, Size};

use worldports::prelude::*;

use super::{Program, connect, lived, soon, with, with_seen};

/// The frames given back, in their order.
fn released(came: &[Event]) -> Vec<FrameId> {
    came.iter().filter_map(|e| if let Event::Released { frame, .. } = e { Some(*frame) } else { None }).collect()
}

/// Whether some frame came back after a later one.
fn overtaken(came: &[Event]) -> bool {
    released(came).windows(2).any(|two| two[0] > two[1])
}

/// The refreshes the compositor held each frame after it first showed it.
fn held(seen: &cleantest_sim_wayland::Seen) -> Vec<Option<u128>> {
    let held = seen.frames.iter().map(|f| Some((f.released?.saturating_since(f.shown?).as_micros() + 8_000) / 16_667));
    held.collect()
}

#[test]
fn a_picture_comes_back_never_early_late_or_out_of_turn() {
    with_seen("wayland-never", "faults: { release: [ { frame: 2, is: never } ] }", |w, desktop| {
        let (_, seen) = lived(w, desktop);
        assert!(seen.frames.len() > 60);
        assert_eq!(seen.frames.iter().position(|f| f.released.is_none()), Some(1));
    });
    with_seen("wayland-early", "faults: { release: [ { frame: 2, is: early } ] }", |w, desktop| {
        let (_, seen) = lived(w, desktop);
        let frame = &seen.frames[1];
        assert!(frame.released.expect("back") <= frame.shown.expect("shown"), "{frame:?}");
    });
    with_seen("wayland-reversed", "faults: { release: [ { frame: 2, is: reversed } ] }", |w, desktop| {
        let (came, seen) = lived(w, desktop);
        assert!(overtaken(&came));
        assert!(seen.frames[1].released >= seen.frames[2].released);
    });
    with_seen("wayland-late", "faults: { release: [ { frame: 2, is: { late: 5 } } ] }", |w, desktop| {
        let (_, seen) = lived(w, desktop);
        let held = held(&seen);
        assert_eq!(held[1].map(|n| n - held[10].expect("back")), Some(5), "{held:?}");
    });
}

/// With `order: seeded` some picture overtakes another; the compositor's own seed decides which.
#[test]
fn the_seed_orders_the_releases() {
    let order = |w: &SimWorld, seed: u64| {
        let yaml = format!("compositor: {{ seed: {seed}, release: {{ order: seeded, hold: 0..2 }} }}");
        lived(w, SimCompositor::start(w, super::scene(&yaml))).1.frames.iter().map(|f| f.released).collect::<Vec<_>>()
    };
    super::runs("wayland-seeded", move |w, _| {
        let late = |yaml: Vec<_>| -> Vec<bool> { yaml.windows(2).map(|two: &[Option<worldports::Timestamp>]| two[0] > two[1]).collect() };
        let (one, again, other) = (late(order(&w, 1)), late(order(&w, 1)), late(order(&w, 2)));
        assert!(one.contains(&true));
        let many = one.len().min(again.len()).min(other.len()) - 5;
        assert_eq!(one[..many], again[..many]);
        assert_ne!(one[..many], other[..many]);
    });
}

#[test]
fn an_image_is_refused() {
    with("wayland-import", "faults: { import_failed: [1] }", |w, _| {
        let (comp, pictures) = (connect(w), SimPictures::new(w, Duration::ZERO));
        let picture = pictures.make(&comp, Size::new(32, 32)).expect("a picture");
        // SAFETY: nobody draws into the picture.
        let refused = unsafe { comp.import_by(&picture.dma_buf(), picture.spec(), soon(w)) };
        assert!(refused.is_err());
        // SAFETY: as above.
        let taken = unsafe { comp.import_by(&picture.dma_buf(), picture.spec(), soon(w)) };
        assert!(taken.expect("taken").is_some());
    });
}

#[test]
fn a_compositor_dies_and_another_comes() {
    for yaml in [
        "faults: { die_at: { commit: 5, how: { back_after: 300ms } } }",
        "faults: { die_at: { commit: 5, how: { back_after: 300ms, releases: true } } }",
        "script: [ { at: 1s, die: { back_after: 300ms } } ]",
    ] {
        with_seen("wayland-dies", yaml, |w, desktop| {
            let mut program = Program::open(w);
            let why = program.die();
            assert!(matches!(why, PollError::Closed), "{why:?}");
            drop(program);
            w.clock().sleep_by(w.clock().now() + Duration::from_millis(500));
            let mut program = Program::open(w);
            program.live(Duration::from_millis(50)).expect("the new one");
            drop(program);
            let seen = desktop.stop();
            seen.assert_clean();
            assert_eq!(seen.connections, 2);
        });
    }
}

/// Messages in pieces, and events of objects that are gone, are nothing to a program.
#[test]
fn pieces_and_late_events_are_borne() {
    for yaml in ["faults: { split: 1..3 }", "faults: { split: 1..40, late_event_after_destroy: true }"] {
        with_seen("wayland-pieces", yaml, |w, desktop| {
            let (came, seen) = lived(w, desktop);
            seen.assert_clean();
            assert!(came.iter().filter(|e| matches!(e, Event::Presented { .. })).count() > 20);
        });
    }
}

#[test]
fn what_is_no_message_ends_the_connection() {
    for yaml in [
        "script: [ { at: 1s, malformed: short_length } ]",
        "script: [ { at: 1s, malformed: unknown_opcode } ]",
        "script: [ { at: 1s, malformed: unknown_object } ]",
        "script: [ { at: 1s, malformed: no_descriptor } ]",
        "script: [ { at: 1s, malformed: extra_descriptors } ]",
        "script: [ { at: 1s, malformed: table_index } ]",
    ] {
        with("wayland-malformed", yaml, move |w, _| {
            let why = Program::open(w).die();
            assert!(matches!(why, PollError::Malformed(_)), "{yaml}: {why:?}");
        });
    }
}

#[test]
fn an_error_out_of_nowhere_is_passed_on() {
    with("wayland-error", "script: [ { at: 1s, error: { interface: wl_surface, code: 2 } } ]", |w, _| {
        let why = Program::open(w).die();
        assert!(matches!(why, PollError::Protocol { interface: "wl_surface", code: 2, .. }), "{why:?}");
    });
}

/// A compositor that reads nothing for two seconds is answered by a program that still looks.
#[test]
fn a_compositor_that_stops_reading() {
    with("wayland-deaf", "script: [ { at: 1s, stop_reading: 2s } ]", |w, desktop| {
        let mut program = Program::open(w);
        program.live(Duration::from_millis(1500)).expect("a connection");
        let before = desktop.seen().frames.len();
        program.live(Duration::from_secs(1)).expect("a connection");
        assert_eq!(desktop.seen().frames.len(), before);
        program.live(Duration::from_secs(2)).expect("a connection");
        assert!(desktop.seen().frames.len() > before + 20);
    });
}

/// A write into a picture that is on loan is found.
#[test]
fn a_write_into_a_held_picture_is_found() {
    with_seen("wayland-scribble", "{}", |w, desktop| {
        let mut program = Program::open(w);
        program.live(Duration::from_millis(500)).expect("a connection");
        let (picture, _) = program.shown.iter().find(|(_, image)| !image.is_free()).expect("one on the screen");
        picture.scribble(100, 0xdead_beef);
        program.live(Duration::from_millis(500)).expect("a connection");
        drop(program);
        let seen = desktop.stop();
        assert_eq!(seen.findings.len(), 1, "{seen}");
    });
}

/// A script that names a window that is not there says so.
#[test]
fn a_step_without_its_window_is_found() {
    with_seen("wayland-no-window", "script: [ { at: 500ms, focus: hedges } ]", |w, desktop| {
        let (_, seen) = lived(w, desktop);
        assert_eq!(seen.findings.len(), 1, "{seen}");
    });
}
