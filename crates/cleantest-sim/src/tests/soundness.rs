//! The bounded accesses the shared-memory inspector's unsafe code relies on, over heap memory so
//! Miri runs them.

use core::{cell::UnsafeCell, ptr::NonNull};
use std::{boxed::Box, vec};

use crate::Window;

/// The run's length in bytes.
const LEN: usize = 64;

/// A run of eight words on the heap, standing in for a region's pages.
struct HeapRun(Box<UnsafeCell<[u64; 8]>>);
impl HeapRun {
    fn new(fill: u64) -> Self {
        Self(Box::new(UnsafeCell::new([fill; 8])))
    }
    fn as_ptr(&self) -> *mut u8 {
        self.0.get().cast()
    }
}

fn window(run: &HeapRun) -> Window {
    // SAFETY: the run is live for the test, 8-aligned (`[u64; 8]`), and only this thread
    // touches it.
    unsafe { Window::new(NonNull::new(run.as_ptr()).expect("invariant: a Box is never null"), LEN) }
}

#[test]
fn atomic_store_and_load_round_trip_at_each_size() {
    let run = HeapRun::new(0);
    let w = window(&run);
    for (offset, bytes) in [(0, vec![0xab]), (2, vec![1, 2]), (4, vec![1, 2, 3, 4]), (8, vec![9; 8])] {
        w.store(offset, &bytes);
        let mut out = vec![0; bytes.len()];
        w.load(offset, &mut out);
        assert_eq!(out, bytes);
    }
}

#[test]
#[should_panic(expected = "outside the run")]
fn an_atomic_store_past_the_run_is_refused() {
    let run = HeapRun::new(0);
    window(&run).store(64, &[1; 8]);
}

#[test]
#[should_panic(expected = "outside the run")]
fn an_offset_that_overflows_is_refused() {
    let run = HeapRun::new(0);
    window(&run).load(usize::MAX - 3, &mut [0; 8]);
}

#[test]
#[should_panic(expected = "not aligned")]
fn an_unaligned_atomic_load_is_refused() {
    let run = HeapRun::new(0);
    window(&run).load(4, &mut [0; 8]);
}

#[test]
#[should_panic(expected = "1, 2, 4 or 8 bytes")]
fn an_atomic_of_another_size_is_refused() {
    let run = HeapRun::new(0);
    window(&run).store(0, &[1; 3]);
}

#[test]
fn plain_copies_stay_inside_the_run() {
    let run = HeapRun::new(0);
    let w = window(&run);
    // SAFETY: only this thread touches the run.
    unsafe { w.copy_in(61, &[7, 7, 7]) };
    let mut out = [0; 3];
    // SAFETY: as above.
    unsafe { w.copy_out(61, &mut out) };
    assert_eq!(out, [7, 7, 7]);
}

#[test]
#[should_panic(expected = "outside the run")]
fn a_plain_copy_past_the_run_is_refused() {
    let run = HeapRun::new(0);
    // SAFETY: as above; the call panics before any store.
    unsafe { window(&run).copy_in(62, &[7, 7, 7]) };
}
