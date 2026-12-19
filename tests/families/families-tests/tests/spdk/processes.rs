//! Two processes that read one drive, each over a connection of its own.

use cleantest_contract::{ChildOutcome, SimWorld, verb};
use cleantest_sim_spdk::NvmeDrive;
use worldports::Signal;

use super::{
    drive::{DONE, FAR, READS, eight_reads},
    library,
};
use crate::support::{Words, among_processes, has_ended, live_on};

/// Reads, and stays.
#[verb]
fn reads(w: SimWorld) {
    Words::open(&w).store(0, 1);
    assert_eq!(eight_reads(&w, FAR).ends.len(), READS);
    live_on(&w)
}

/// One process dies among its reads; the other's all end well, and the drive has no queue left.
fn one_of_two_readers_dies(w: SimWorld) {
    let words = Words::create(&w);
    let child = w.child("reads").kill_anywhere().spawn(reads);
    words.filled(0, || has_ended(&child));
    let seen = eight_reads(&w, FAR);
    assert_eq!((seen.ends.len(), seen.drained.leaked, seen.detached), (READS, 0, true));
    assert!(seen.ends.values().all(|end| *end == DONE), "{:?}", seen.ends);
    child.kill();
    assert_eq!(child.wait(), ChildOutcome::Signalled(Signal::KILL));
    let queues: Vec<_> = w.cards::<NvmeDrive>().into_iter().map(|(_, card)| w.on_card(card, |drive, _| drive.queues())).collect();
    assert_eq!(queues, [0, 0]);
}

#[test]
fn a_killed_reader_takes_its_queues_and_no_other_s() {
    among_processes(200, || library("spdk-killed"), one_of_two_readers_dies);
}
