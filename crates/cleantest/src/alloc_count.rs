//! Allocation counts: [`CountingAlloc`], the allocator a test binary that counts declares, and
//! `w.allocs().during(f)`, the allocations the calling thread made while `f` ran, outside the
//! world's own calls.
//!
//! ```text
//!  #[global_allocator] static A: CountingAlloc            every allocation of the binary
//!        │  alloc(layout)                                   passes through it
//!        ├─► the inner allocator (System, or the one it wraps)
//!        └─► counted when this thread's window is open and its world depth is 0
//!  w.allocs().during(f): open ─► f() ─► close ─► Allocs { count, bytes }
//! ```

use core::{
    alloc::{GlobalAlloc, Layout},
    cell::Cell,
    hint::black_box,
    marker::PhantomData,
    sync::atomic::{AtomicBool, Ordering},
};
use std::{alloc::System, boxed::Box, thread_local};

use cleantest_contract::{__private::world_depth, SimWorld};

use crate::Report;

/// The line a test binary adds to count, as a refusal names it.
const DECLARE: &str = "#[global_allocator] static A: cleantest::CountingAlloc = cleantest::CountingAlloc::system();";

/// Set by the first allocation through a [`CountingAlloc`]: the binary declares one.
static INSTALLED: AtomicBool = AtomicBool::new(false);

/// One thread's window: whether it is open, and what it has counted.
#[derive(Clone, Copy, Default)]
struct Window {
    open: bool,
    count: u64,
    bytes: u64,
}

thread_local! {
    // `const`, with no destructor: the allocator reads it, and reading it never allocates.
    static WINDOW: Cell<Window> = const { Cell::new(Window { open: false, count: 0, bytes: 0 }) };
}

/// Counts one allocation of `size` bytes on this thread, if its window is open and it is in SUT
/// code. Never allocates and never panics: the allocator calls it.
fn note(size: usize) {
    if !INSTALLED.load(Ordering::Relaxed) {
        INSTALLED.store(true, Ordering::Relaxed);
    }
    let _ = WINDOW.try_with(|w| {
        let c = w.get();
        if c.open && world_depth() == 0 {
            w.set(Window {
                open: true,
                count: c.count.saturating_add(1),
                bytes: c.bytes.saturating_add(size as u64),
            });
        }
    });
}

/// An allocator that counts the allocations of a thread while a window is open
/// (`w.allocs().during(f)`), passing every call to the allocator it wraps.
///
/// cleantest never installs it: a binary has one global allocator, so a test binary that counts
/// declares it, once:
///
/// ```
/// #[global_allocator]
/// static A: cleantest::CountingAlloc = cleantest::CountingAlloc::system();
/// # fn main() {}
/// ```
///
/// A binary with an allocator of its own wraps it: `CountingAlloc::wrapping(Jemalloc)`.
#[derive(Debug, Default)]
pub struct CountingAlloc<A: GlobalAlloc = System> {
    inner: A,
}

impl CountingAlloc {
    /// Returns the counting allocator over the standard library's system allocator.
    #[must_use]
    pub const fn system() -> Self {
        Self { inner: System }
    }
}

impl<A: GlobalAlloc> CountingAlloc<A> {
    /// Returns the counting allocator over `inner`.
    #[must_use]
    pub const fn wrapping(inner: A) -> Self {
        Self { inner }
    }
}

// SAFETY: every call is passed to `inner`, a `GlobalAlloc`, with the caller's arguments unchanged,
// so `inner`'s guarantees are this allocator's; the count beside it neither allocates nor panics.
unsafe impl<A: GlobalAlloc> GlobalAlloc for CountingAlloc<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract for `alloc` (a non-zero-size `layout`) is `inner.alloc`'s.
        let p = unsafe { self.inner.alloc(layout) };
        if !p.is_null() {
            note(layout.size());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as `alloc`: the caller's contract is `inner.alloc_zeroed`'s.
        let p = unsafe { self.inner.alloc_zeroed(layout) };
        if !p.is_null() {
            note(layout.size());
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from this allocator, so from `inner`, with `layout`: the caller's
        // contract for `dealloc` is `inner.dealloc`'s.
        unsafe { self.inner.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: `ptr` came from `inner` with `layout`, and the caller's contract for `realloc`
        // (`new_size` non-zero and in range for `layout`'s alignment) is `inner.realloc`'s.
        let p = unsafe { self.inner.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            note(new_size);
        }
        p
    }
}

/// What the calling thread allocated in a window: `expect(&allocs).is("{ count: 0, bytes: 0 }")`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Report)]
#[non_exhaustive]
pub struct Allocs {
    /// The allocations and reallocations made.
    pub count: u64,
    /// The bytes they asked for (a reallocation's new size).
    pub bytes: u64,
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for cleantest_contract::SimWorld {}
}

/// The test world's allocation count, a method of [`SimWorld`] that lives here because the
/// counting allocator does: `w.allocs().during(|| desk.on_tick(5012.25))`.
pub trait SimWorldExt: sealed::Sealed {
    /// Returns the world's allocation counter, whose [`AllocCounter::during`] counts.
    fn allocs(&self) -> AllocCounter<'_>;
}

impl SimWorldExt for SimWorld {
    fn allocs(&self) -> AllocCounter<'_> {
        AllocCounter { world: PhantomData }
    }
}

/// A world's allocation counter: [`SimWorldExt::allocs`] returns it.
#[derive(Debug)]
pub struct AllocCounter<'w> {
    world: PhantomData<&'w SimWorld>,
}

impl AllocCounter<'_> {
    /// Returns what the calling thread allocated while `f` ran, outside the world's own calls; an
    /// allocation on another thread is not counted. A window inside another counts in both.
    ///
    /// # Panics
    ///
    /// When the test binary declares no [`CountingAlloc`], naming the line to add; and as `f`
    /// panics, with the window closed.
    #[track_caller]
    pub fn during<R>(&self, f: impl FnOnce() -> R) -> Allocs {
        if !INSTALLED.load(Ordering::Relaxed) {
            // Any allocation sets it when the binary's allocator is a `CountingAlloc`.
            drop(black_box(Box::new(0_u8)));
        }
        assert!(
            INSTALLED.load(Ordering::Relaxed),
            "w.allocs(): this test binary declares no counting allocator, so nothing would be counted; add, once per test binary: {DECLARE}"
        );
        let outer = WINDOW.with(|w| w.replace(Window { open: true, count: 0, bytes: 0 }));
        let window = OpenWindow(outer);
        let r = f();
        let got = window.close();
        drop(r);
        Allocs { count: got.count, bytes: got.bytes }
    }
}

/// Closes a window on drop, on return or unwind, restoring the window around it with this one's
/// counts added.
struct OpenWindow(Window);

impl OpenWindow {
    /// Closes the window and returns what it counted.
    fn close(self) -> Window {
        let got = WINDOW.with(Cell::get);
        drop(self);
        got
    }
}

impl Drop for OpenWindow {
    fn drop(&mut self) {
        let outer = self.0;
        WINDOW.with(|w| {
            let got = w.get();
            w.set(if outer.open {
                Window {
                    open: true,
                    count: outer.count.saturating_add(got.count),
                    bytes: outer.bytes.saturating_add(got.bytes),
                }
            } else {
                outer
            });
        });
    }
}
