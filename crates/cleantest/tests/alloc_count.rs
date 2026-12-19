//! `CountingAlloc` in a test binary that declares it: what a window counts, and what it leaves out
//! (another window's outside, another thread, the world's own calls).

use std::{
    hint::black_box,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    thread,
};

use cleantest::{
    __traits::__private::{WorldCall, sut_callback},
    Allocs,
    prelude::*,
};
use worldports::{Fs, MapFlags, Os, Prot, World};

#[global_allocator]
static A: cleantest::CountingAlloc = cleantest::CountingAlloc::system();

/// One allocation of `n` bytes, kept from the optimiser.
fn allocate(n: usize) {
    drop(black_box(Vec::<u8>::with_capacity(n)));
}

#[test]
fn an_allocation_inside_the_window_is_counted() {
    let w = SimWorld::new();
    let a = w.allocs().during(|| allocate(100));
    expect(&a).is("{ count: 1, bytes: 100 }");
    let grown = w.allocs().during(|| {
        let mut v = black_box(Vec::<u8>::with_capacity(8));
        v.reserve_exact(64);
        drop(black_box(v));
    });
    expect(&grown).is("{ count: 2, bytes: 72 }");
}

#[test]
fn nothing_is_counted_outside_the_window() {
    let w = SimWorld::new();
    allocate(10);
    let a = w.allocs().during(|| ());
    allocate(10);
    expect(&a).is("{ count: 0, bytes: 0 }");
}

#[test]
fn another_threads_allocations_are_not_counted() {
    let w = SimWorld::new();
    // 0: wait; 1: allocate now; 2: done.
    let step = Arc::new(AtomicU8::new(0));
    let other = Arc::clone(&step);
    let t = thread::spawn(move || {
        while other.load(Ordering::Acquire) != 1 {
            std::hint::spin_loop();
        }
        allocate(1000);
        other.store(2, Ordering::Release);
    });
    let a = w.allocs().during(|| {
        step.store(1, Ordering::Release);
        while step.load(Ordering::Acquire) != 2 {
            std::hint::spin_loop();
        }
    });
    t.join().expect("the other thread");
    expect(&a).is("{ count: 0, bytes: 0 }");
}

#[test]
fn a_world_call_is_not_counted_and_a_callback_from_it_is() {
    let w = SimWorld::new();
    let a = w.allocs().during(|| {
        let outer = WorldCall::enter();
        allocate(10);
        {
            let _inner = WorldCall::enter();
            allocate(20);
        }
        // Still inside the outer call: a depth, not a flag.
        allocate(30);
        sut_callback(|| allocate(40));
        allocate(50);
        drop(outer);
        allocate(60);
    });
    expect(&a).is("{ count: 2, bytes: 100 }");
}

#[test]
fn a_window_inside_another_counts_in_both() {
    let w = SimWorld::new();
    let mut inner = Allocs::default();
    let outer = w.allocs().during(|| {
        allocate(1);
        inner = w.allocs().during(|| allocate(2));
    });
    expect(&inner).is("{ count: 1, bytes: 2 }");
    expect(&outer).is("{ count: 2, bytes: 3 }");
}

#[test]
fn a_window_that_panics_is_closed() {
    let w = SimWorld::new();
    let r = catch_unwind(AssertUnwindSafe(|| w.allocs().during(|| panic!("the tick failed"))));
    assert!(r.is_err());
    let after_call = WorldCall::enter();
    drop(after_call);
    let a = w.allocs().during(|| ());
    expect(&a).is("{ count: 0, bytes: 0 }");
}

/// Neither a pass-through call (`Host`'s own, over the world's kernel) nor a modelled one (the
/// world's files) counts: each is one world call, its journal line and record included, and so
/// is a mapping's release.
#[test]
#[cfg_attr(miri, ignore = "maps memory")]
fn the_worlds_own_calls_are_not_counted_a_pass_through_one_or_a_modelled_one() {
    let w = SimWorld::new();
    let a = w.allocs().during(|| {
        let map = w.os().mmap_anon(4096, Prot::READ_WRITE, MapFlags::PRIVATE).expect("a mapping");
        drop(map);
        w.fs().write("/book", b"4800").expect("a write");
    });
    expect(&a).is("{ count: 0, bytes: 0 }");
    expect(&w.journal().lines().len()).eq(3);
}
