//! A test world's atomics: std's, in place, with a scheduling point before every access on a
//! thread of a scheduled run, and a store that changed the value told to the scheduler.
//!
//! ```text
//!   a.store(v)  on a run's thread:  point ─► std's store ─► "the value changed" if it did
//!   a.store(v)  on any other thread: std's store
//! ```
//!
//! Each is `#[repr(transparent)]` over std's atomic, so a word another party laid out is viewed
//! in place.

use core::{
    fmt, ptr,
    sync::atomic::{self, Ordering},
};

use worldports::{AtomicFlag, AtomicPointer, AtomicWord, Word};

use crate::sched::{core::Point, run};

/// The call a stopped thread is shown in while it reads or writes an atomic.
const CALL: &str = "threads.atomic";

/// A read: a scheduling point, then `f`.
fn read<A, R>(a: &A, f: impl FnOnce(&A) -> R) -> R {
    run::point(Point::Plain, CALL);
    f(a)
}

/// A write: a scheduling point, then `f`, and the scheduler is told if the value `get` reads
/// is another after it.
fn write<A, V: PartialEq, R>(a: &A, get: impl Fn(&A) -> V, f: impl FnOnce(&A) -> R) -> R {
    if !run::scheduled() {
        if !run::going_real() {
            return f(a);
        }
        // It may be a library's own thread, which the store alone does not say.
        let before = get(a);
        let answer = f(a);
        if get(a) != before {
            run::stranger_changed();
        }
        return answer;
    }
    run::point(Point::Plain, CALL);
    let before = get(a);
    let answer = f(a);
    if get(a) != before {
        run::with_core(|core, me| core.changed(Some(me), false));
    }
    answer
}

/// An atomic integer of a test world.
#[repr(transparent)]
pub struct SimAtomic<V: Word>(V::Std);

impl<V: Word> Default for SimAtomic<V> {
    fn default() -> Self {
        Self(V::Std::default())
    }
}

impl<V: Word> fmt::Debug for SimAtomic<V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl<V: Word> SimAtomic<V> {
    fn get(std: &V::Std) -> V {
        std.load(Ordering::SeqCst)
    }
}

/// Forwards each operation that stores to std's, as a write.
macro_rules! writes {
    ($v:ty, $get:expr; $($op:ident),*) => {$(
        fn $op(&self, v: $v, order: Ordering) -> $v {
            write(&self.0, $get, |a| a.$op(v, order))
        }
    )*};
}

/// The operations the three kinds share, each forwarded to std's as a read or a write.
macro_rules! shared {
    ($v:ty, $std:ty, $get:expr) => {
        fn get_mut(&mut self) -> &mut $v {
            self.0.get_mut()
        }
        fn into_inner(self) -> $v {
            self.0.into_inner()
        }
        fn as_std(&self) -> &$std {
            &self.0
        }
        fn load(&self, order: Ordering) -> $v {
            read(&self.0, |a| a.load(order))
        }
        fn store(&self, v: $v, order: Ordering) {
            write(&self.0, $get, |a| a.store(v, order));
        }
        fn compare_exchange(&self, current: $v, new: $v, success: Ordering, failure: Ordering) -> Result<$v, $v> {
            write(&self.0, $get, |a| a.compare_exchange(current, new, success, failure))
        }
        fn compare_exchange_weak(&self, current: $v, new: $v, success: Ordering, failure: Ordering) -> Result<$v, $v> {
            // One thread runs at a time, so the strong form is the weak one that never fails
            // by chance: a run is its seed's alone.
            write(&self.0, $get, |a| a.compare_exchange(current, new, success, failure))
        }
        fn try_update(&self, set: Ordering, fetch: Ordering, f: impl FnMut($v) -> Option<$v>) -> Result<$v, $v> {
            write(&self.0, $get, |a| a.try_update(set, fetch, f))
        }
        fn update(&self, set: Ordering, fetch: Ordering, f: impl FnMut($v) -> $v) -> $v {
            write(&self.0, $get, |a| a.update(set, fetch, f))
        }
    };
}

impl<V: Word> AtomicWord<V> for SimAtomic<V> {
    fn new(v: V) -> Self {
        Self(V::Std::new(v))
    }
    #[expect(unsafe_code, reason = "std's own view, with the same `# Safety`")]
    unsafe fn from_ptr<'a>(p: *mut V) -> &'a Self {
        // SAFETY: this fn's `# Safety` is std's `from_ptr`'s, which the caller upholds.
        let std: &'a V::Std = unsafe { V::Std::from_ptr(p) };
        // SAFETY: `Self` is `repr(transparent)` over `V::Std`, so the reference is one to
        // `Self` too, for the same lifetime.
        unsafe { &*ptr::from_ref(std).cast::<Self>() }
    }
    shared!(V, V::Std, Self::get);
    writes!(V, Self::get; swap, fetch_add, fetch_sub, fetch_and, fetch_nand, fetch_or, fetch_xor, fetch_max, fetch_min);
}

/// An atomic `bool` of a test world.
#[repr(transparent)]
#[derive(Debug, Default)]
pub struct SimAtomicBool(atomic::AtomicBool);

fn flag(std: &atomic::AtomicBool) -> bool {
    std.load(Ordering::SeqCst)
}

impl AtomicFlag for SimAtomicBool {
    fn new(v: bool) -> Self {
        Self(atomic::AtomicBool::new(v))
    }
    #[expect(unsafe_code, reason = "std's own view, with the same `# Safety`")]
    unsafe fn from_ptr<'a>(p: *mut bool) -> &'a Self {
        // SAFETY: this fn's `# Safety` is std's `from_ptr`'s, which the caller upholds.
        let std: &'a atomic::AtomicBool = unsafe { atomic::AtomicBool::from_ptr(p) };
        // SAFETY: `Self` is `repr(transparent)` over std's atomic, so the reference is one to
        // `Self` too, for the same lifetime.
        unsafe { &*ptr::from_ref(std).cast::<Self>() }
    }
    fn fetch_not(&self, order: Ordering) -> bool {
        write(&self.0, flag, |a| a.fetch_not(order))
    }
    shared!(bool, atomic::AtomicBool, flag);
    writes!(bool, flag; swap, fetch_and, fetch_nand, fetch_or, fetch_xor);
}

/// An atomic pointer of a test world.
#[repr(transparent)]
pub struct SimAtomicPtr<T>(atomic::AtomicPtr<T>);

impl<T> Default for SimAtomicPtr<T> {
    fn default() -> Self {
        Self(atomic::AtomicPtr::default())
    }
}

impl<T> fmt::Debug for SimAtomicPtr<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

fn pointer<T>(std: &atomic::AtomicPtr<T>) -> *mut T {
    std.load(Ordering::SeqCst)
}

impl<T: 'static> AtomicPointer<T> for SimAtomicPtr<T> {
    fn new(p: *mut T) -> Self {
        Self(atomic::AtomicPtr::new(p))
    }
    #[expect(unsafe_code, reason = "std's own view, with the same `# Safety`")]
    unsafe fn from_ptr<'a>(p: *mut *mut T) -> &'a Self {
        // SAFETY: this fn's `# Safety` is std's `from_ptr`'s, which the caller upholds.
        let std: &'a atomic::AtomicPtr<T> = unsafe { atomic::AtomicPtr::from_ptr(p) };
        // SAFETY: `Self` is `repr(transparent)` over std's atomic, so the reference is one to
        // `Self` too, for the same lifetime.
        unsafe { &*ptr::from_ref(std).cast::<Self>() }
    }
    shared!(*mut T, atomic::AtomicPtr<T>, pointer);
    writes!(*mut T, pointer; swap);
}
