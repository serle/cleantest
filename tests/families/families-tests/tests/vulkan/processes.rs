//! Two processes on one GPU: each has a device of its own, and they share the card's memory.

use core::{mem::ManuallyDrop, ptr::null_mut};

use cleantest_contract::{ChildOutcome, SimWorld, verb};
use devlib_vulkan::abi::VkResult;
use worldports::Signal;

use super::{
    program::{OK, Program},
    world,
};
use crate::support::{Words, among_processes, live_on};

/// The most the driver gives at once: two of them are all the card has.
const HALF: u64 = 0xffe0_0000;
/// A type of memory on the card.
const LOCAL: u32 = 1;
const FULL: VkResult = VkResult::ERROR_OUT_OF_DEVICE_MEMORY;

/// Takes all the card's memory, gives its queue work and stays.
#[verb]
fn takes_all(w: SimWorld) {
    let p = Program::new(&w);
    let (buffer, _) = p.buffer();
    assert_eq!([p.memory(HALF, LOCAL).0, p.memory(HALF, LOCAL).0], [OK; 2]);
    assert_eq!(p.submit(p.filling(buffer), None, None, null_mut()), OK);
    Words::open(&w).store(0, 1);
    live_on(&w)
}

/// The card is full while the other process lives, and the test's own device works on after it.
fn the_other_is_killed(w: SimWorld) {
    let words = Words::create(&w);
    // A device that is let go with all it has: the process's end takes it back.
    let p = ManuallyDrop::new(Program::new(&w));
    let (buffer, _) = p.buffer();
    let child = w.child("takes all").spawn(takes_all);
    words.filled(0, || false).expect("the other has it all");
    assert_eq!(p.memory(1 << 16, LOCAL).0, FULL);
    child.kill();
    assert_eq!(child.wait(), ChildOutcome::Signalled(Signal::KILL));
    assert_eq!(p.memory(HALF, LOCAL).0, OK);
    assert_eq!(p.submit(p.filling(buffer), None, None, null_mut()), OK);
    assert_eq!(p.idle(), OK);
}

#[test]
fn a_killed_process_gives_the_card_its_memory_back() {
    among_processes(500, || world("", "vulkan-killed"), the_other_is_killed);
}
