//! How deep the calling thread is in world calls: the count a counting allocator reads to leave the
//! world's own allocations out of a SUT's. A world call raises it for its length and lowers it on
//! return or unwind; a callback into SUT code made from inside one runs at depth 0, so the SUT's
//! own allocations there count.
//!
//! The allocator reads the depth on every allocation, so it is a `const` thread-local with no
//! destructor: reading it never allocates, registers nothing and cannot fail.
//!
//! The same word says whether the thread keeps to the memory of its own process
//! ([`touch_only`]), so a world call learns both in one look.

use core::{cell::Cell, marker::PhantomData};
use std::thread_local;

use cleantest_process::protect;

/// Set in [`DEPTH`] while the thread's program code touches only the memory in [`OWN`].
const KEPT: u32 = 1 << 31;

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    /// The protection keys open to the thread at depth 0, where it is kept to some.
    static OWN: Cell<u32> = const { Cell::new(0) };
}

/// Returns how many world calls the calling thread is inside: 0 when it is in SUT code.
#[must_use]
pub fn world_depth() -> u32 {
    DEPTH.try_with(Cell::get).unwrap_or(0) & !KEPT
}

/// Makes the depth `to`, and opens every process's memory to the thread, or only its own, when
/// that changes whether it is in a world call.
fn go_to(to: u32) {
    let before = DEPTH.get();
    DEPTH.set(to | (before & KEPT));
    if before & KEPT != 0 && (before == KEPT) != (to == 0) {
        if to == 0 { protect::open(OWN.get()) } else { protect::open_all() }
    }
}

/// From here the calling thread's program code touches only the memory whose protection keys are
/// in `keys`, and memory with none. A world call touches all: it moves bytes for every process.
pub(crate) fn touch_only(keys: u32) {
    OWN.set(keys);
    DEPTH.set(DEPTH.get() | KEPT);
    if world_depth() == 0 {
        protect::open(keys);
    }
}

/// Opens every process's memory to the calling thread while it lives, without being a world call:
/// the scheduler's, which looks at what any thread waits for.
#[derive(Debug)]
pub(crate) struct AllOpen {
    thread: PhantomData<*const ()>,
}

impl AllOpen {
    pub(crate) fn new() -> Self {
        if DEPTH.get() == KEPT {
            protect::open_all();
        }
        Self { thread: PhantomData }
    }
}

impl Drop for AllOpen {
    fn drop(&mut self) {
        if DEPTH.get() == KEPT {
            protect::open(OWN.get());
        }
    }
}

/// A world call on this thread, for as long as the value lives: the depth is one higher, and
/// lowered again when it drops, on return or unwind alike.
///
/// Neither `Send` nor `Sync`: the depth it raised is its own thread's.
#[must_use = "the world call lasts as long as the value"]
#[derive(Debug)]
pub struct WorldCall {
    thread: PhantomData<*const ()>,
}

impl WorldCall {
    /// Returns a world call begun on this thread.
    pub fn enter() -> Self {
        go_to(world_depth().saturating_add(1));
        Self { thread: PhantomData }
    }
}

impl Drop for WorldCall {
    fn drop(&mut self) {
        go_to(world_depth().saturating_sub(1));
    }
}

/// Runs `f`, SUT code called back from inside a world call, at depth 0, then restores the depth
/// (on unwind too): an allocation the callback makes is the SUT's.
pub fn sut_callback<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(u32);
    impl Drop for Restore {
        fn drop(&mut self) {
            go_to(self.0);
        }
    }
    let _restore = Restore(world_depth());
    go_to(0);
    f()
}
