//! Two processes that both ask NVML.

use cleantest_contract::{ChildOutcome, SimWorld, verb};
use worldports::Signal;

use super::{asked, world};
use crate::support::{Words, among_processes, has_ended, live_on};

const FREE: u64 = 255 << 20;

/// Asks once, tells what is free, and stays.
#[verb]
fn asks(w: SimWorld) {
    let free = asked(&w, 1)[0].expect("an answer").free;
    Words::open(&w).store(0, free);
    live_on(&w)
}

/// What others mapped of the GPU is gone once, whoever asks and whoever dies.
fn one_of_two_dies(w: SimWorld) {
    let words = Words::create(&w);
    let child = w.child("asks").kill_anywhere().spawn(asks);
    let told = words.filled(0, || has_ended(&child));
    assert!(told.is_none_or(|free| free == FREE), "{told:?}");
    assert_eq!(asked(&w, 1)[0].expect("an answer").free, FREE);
    child.kill();
    assert_eq!(child.wait(), ChildOutcome::Signalled(Signal::KILL));
    assert_eq!(asked(&w, 1)[0].expect("an answer").free, FREE);
}

#[test]
fn a_killed_process_leaves_the_others_nvml_as_it_was() {
    among_processes(500, || world("bar1: 256MiB, others_bar1: 1048576", "", "nvml-killed"), one_of_two_dies);
}
