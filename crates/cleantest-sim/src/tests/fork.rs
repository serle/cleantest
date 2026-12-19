//! `fork_with` and a child's handle, inside the crate: a dead child's slot stays its handle's
//! until the handle drops, and the fork holds the process-global locks a child's world reaches.

use core::{cell::Cell, panic::AssertUnwindSafe, ptr};
use std::{
    format, fs, io,
    panic::catch_unwind,
    process,
    sync::{Arc, Barrier},
    thread,
    time::{Duration, Instant},
};

#[cfg(feature = "sites")]
use cleantest_macros::isolated_test;
use worldports::{World as _, WorldCell};

use crate::{ANY_THREADS, ChildState, FAIL_GO, LAST_PID, SimWorld, dirs::process_root_now};
use cleantest_process::clock_block::SlotState;

#[cfg_attr(feature = "sites", isolated_test)]
#[cfg_attr(not(feature = "sites"), test)]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_dead_childs_slot_is_gone_until_its_handle_drops_and_only_then_free() {
    let w = SimWorld::new();
    let dead = w.fork_with(|_w| 0);
    let _ = dead.wait();
    let (slot, state) = dead.slot_now();
    assert_eq!(state, SlotState::Gone, "a dead child's slot stays its handle's while the handle lives");
    let next = w.fork_with(|_w| 0);
    assert_ne!(next.slot_now().0, slot, "a live handle's slot is never handed to a next child");
    drop(dead);
    let freed = w.process().machine.blocks.get().and_then(|b| b.clock.slot(slot)).map(|s| s.word().state());
    assert_eq!(freed, Some(SlotState::Free), "the handle's drop frees its slot");
    let _ = next.wait();
}

/// A sibling thread is making a cell's value while the test thread forks. The child has no such
/// thread, so the mark it left reads as empty there: the child's world makes the value itself,
/// and neither waits for the sibling nor answers "another thread is making it" for ever.
#[cfg_attr(feature = "sites", isolated_test)]
#[cfg_attr(not(feature = "sites"), test)]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_fork_while_a_sibling_makes_a_cached_value_leaves_the_child_to_make_its_own() {
    static VALUE: WorldCell<i32> = WorldCell::new();
    // The sibling is the point: a fork beside it is refused outside this crate's own tests.
    ANY_THREADS.with(|a| a.set(true));
    let w = SimWorld::new();
    let making = Arc::new(Barrier::new(2));
    let sibling = {
        let (w, making) = (w.clone(), Arc::clone(&making));
        thread::spawn(move || {
            w.cached(&VALUE, || {
                making.wait();
                thread::sleep(Duration::from_millis(300));
                1
            })
            .copied()
        })
    };
    making.wait();
    assert_eq!(w.cached(&VALUE, || 2), None, "a look while the sibling makes the value answers nothing yet");
    let child = w.fork_with(|cw| {
        let made = *cw.cached(&VALUE, || 7).expect("the child has no thread making it");
        assert_eq!(made, 7, "the child makes its own value");
        made
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.state() == ChildState::Running && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    let state = child.state();
    assert_eq!(sibling.join().expect("invariant: the sibling does not panic"), Some(1));
    assert_eq!(state, ChildState::Exited, "the child's `cached` hung on a value its parent's thread was making");
    drop(child);
}

/// A forked child's worlds live in a process directory of its own: its copy of the cache names
/// the parent's, where the parent's worlds take the same ordinals and remove the directory with
/// their last world.
#[cfg_attr(feature = "sites", isolated_test)]
#[cfg_attr(not(feature = "sites"), test)]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_forked_childs_worlds_have_a_process_directory_of_their_own() {
    let w = SimWorld::new();
    let parent = process_root_now().expect("the test process's directory");
    let child = w.fork_with(|_cw| {
        let own = process_root_now().expect("the child's directory");
        let named = own.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&format!("{}-", process::id())));
        i32::from(own == parent) * 2 + i32::from(!named)
    });
    assert_eq!(format!("{:?}", child.wait()), "Exited(0)", "1: not named by the child's pid; 2: the parent's directory");
}

/// A fork whose child cannot be given its go (the write fails, as to a child that died before
/// reading it) kills and reaps the child, gives back its slot, ring and PID, and fails the fork;
/// a fork that returned at the failed write would leave its child unreaped and its slot taken.
#[cfg_attr(feature = "sites", isolated_test)]
#[cfg_attr(not(feature = "sites"), test)]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_fork_whose_go_fails_reaps_its_child_and_gives_back_its_slot() {
    let w = SimWorld::new();
    let first = w.fork_with(|_w| 0);
    let _ = first.wait();
    drop(first);
    let blocks = w.process().machine.blocks.get().expect("the blocks");
    let taken = || (0..64).filter(|&i| blocks.clock.slot(i).is_some_and(|s| s.word().state() != SlotState::Free)).count();
    let before = taken();
    FAIL_GO.with(|f| f.set(true));
    let refused = catch_unwind(AssertUnwindSafe(|| drop(w.fork_with(|_w| 0))));
    FAIL_GO.with(|f| f.set(false));
    assert!(refused.is_err(), "the fork fails");
    let pid = LAST_PID.with(Cell::get);
    // SAFETY: `waitpid` on the failed fork's own child, with no status pointer, not blocking.
    let left = unsafe { libc::waitpid(pid, ptr::null_mut(), libc::WNOHANG) };
    assert_eq!((left, io::Error::last_os_error().raw_os_error()), (-1, Some(libc::ECHILD)), "the failed fork reaped its own child");
    assert_eq!(taken(), before, "the slot is given back");
    let live = w.process().machine.host.lock().machine.pids().lives().filter(|&(_, _, live)| live).count();
    assert_eq!(live, 1, "only the test process's life is live: the failed fork ended its child's PID");
    let rings = fs::read_dir(blocks.dir.join("rings")).expect("the rings").count();
    assert_eq!(rings, 1, "only the first fork's ring is left");
}
