//! A process that writes its send queue itself, killed beside one that does too.

use cleantest_contract::{ChildOutcome, SimWorld, verb};
use worldports::Signal;

use super::{program::Hand, world};
use crate::support::{Words, among_processes, has_ended, live_on};

#[verb]
fn sends(w: SimWorld) {
    let hand = Hand::new(&w);
    assert!((0..4).all(|at| hand.send(at, at.into())));
    Words::open(&w).store(0, 1);
    live_on(&w)
}

/// The test's queue is rung before the other process dies, as it does, and after.
fn one_of_two_dies(w: SimWorld) {
    let words = Words::create(&w);
    let hand = Hand::new(&w);
    let child = w.child("sends").kill_anywhere().spawn(sends);
    assert!((0..4).all(|at| hand.send(at, 4800)));
    words.filled(0, || has_ended(&child));
    child.kill();
    assert_eq!(child.wait(), ChildOutcome::Signalled(Signal::KILL));
    assert!((4..8).all(|at| hand.send(at, 4810)));
    assert_eq!(hand.program.b.word(0), 4810);
}

#[test]
fn a_killed_process_s_own_queues_go_with_it() {
    among_processes(500, || world("mlx5_core", "", "direct-killed"), one_of_two_dies);
}
