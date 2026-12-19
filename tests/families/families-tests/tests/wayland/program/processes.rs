//! Two programs on one desktop, one of them killed.

use cleantest_contract::{ChildOutcome, verb};
use worldports::Signal;

use super::{
    super::{SMALL, world},
    *,
};
use crate::support::{Words, among_processes, has_ended, live_on};

/// Opens a window, shows pictures for a while, and stays.
#[verb]
fn shows(w: SimWorld) {
    let mut program = Program::open(&w);
    Words::open(&w).store(0, 1);
    program.live(Duration::from_millis(50)).expect("a connection");
    live_on(&w)
}

fn one_of_two_dies(w: SimWorld) {
    let words = Words::create(&w);
    let desktop = SimCompositor::start(&w, scene(SMALL));
    let mut ours = Program::open(&w);
    let child = w.child("shows").kill_anywhere().spawn(shows);
    words.filled(0, || has_ended(&child));
    ours.live(Duration::from_millis(50)).expect("a connection");
    child.kill();
    assert_eq!(child.wait(), ChildOutcome::Signalled(Signal::KILL));
    let before = desktop.seen().frames.len();
    ours.live(Duration::from_millis(100)).expect("the connection goes on");
    drop(ours);
    let seen = desktop.stop();
    seen.assert_clean();
    assert!(seen.frames.len() > before, "no picture was shown after the death");
}

#[test]
fn a_killed_program_s_windows_close_and_the_other_s_stay() {
    among_processes(50, || world("wayland-killed"), one_of_two_dies);
}
