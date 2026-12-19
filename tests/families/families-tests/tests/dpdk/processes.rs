//! Two processes, each with a port of its own on one cable.

use cleantest_contract::{ChildOutcome, SimWorld, verb};
use worldports::Signal;

use super::{cards, program::Alone};
use crate::support::{Words, among_processes, has_ended, live_on};

const NEAR: &str = "0000:01:00.0";
const FAR: &str = "0000:01:00.1";

/// Starts the far port and stays.
#[verb]
fn holds(w: SimWorld) {
    let _far = Alone::new(&w, FAR);
    Words::open(&w).store(0, 1);
    live_on(&w)
}

/// Starts the far port, where four frames come.
#[verb]
fn counts(w: SimWorld) {
    let far = Alone::new(&w, FAR);
    Words::open(&w).store(1, 1);
    assert_eq!(far.end.numbers(), [9, 10, 11, 12]);
}

/// Frames for a dead process go nowhere, and the next one starts the port afresh.
fn the_far_one_is_killed(w: SimWorld) {
    let words = Words::create(&w);
    let near = Alone::new(&w, NEAR);
    let first = w.child("first").kill_anywhere().spawn(holds);
    words.filled(0, || has_ended(&first));
    near.end.sends(1..=4, 100);
    first.kill();
    assert_eq!(first.wait(), ChildOutcome::Signalled(Signal::KILL));
    near.end.sends(5..=8, 100);
    assert_eq!(near.end.numbers(), [0; 0]);
    let next = w.child("next").spawn(counts);
    words.filled(1, || has_ended(&next)).expect("the port starts again");
    near.end.sends(9..=12, 100);
    assert!(matches!(next.wait(), ChildOutcome::Exited(_)));
    assert_eq!(near.end.stats().opackets, 12);
}

#[test]
fn a_killed_process_s_port_is_the_next_one_s() {
    among_processes(200, || cards("mlx5_pci", "", "dpdk-killed"), the_far_one_is_killed);
}
