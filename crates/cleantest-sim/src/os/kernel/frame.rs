//! The typed call this thread is making through a [`SimKernel`](super::SimKernel): opened by
//! `Kernel::enter`, closed by `Kernel::leave`, and read by the raw calls in between, which note
//! what the call's journal line and the shared-memory model need.
//!
//! A typed call that nests runs on one thread from `enter` to `leave`, and a call made inside it
//! ends first, so a stack per thread holds them: the raw calls read the innermost. A raw call
//! made with no call open is a resource's release (a drop).

use core::cell::{Cell, RefCell};
use std::{string::String, sync::Arc, thread, thread_local, vec::Vec};

use worldports::PageSize;

use crate::{alloc_depth::WorldCall, os::memory::HugeObject};

thread_local! {
    /// The typed calls open on this thread, the innermost last.
    static FRAMES: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
    /// The length and page size of the `Shm::create` this thread is about to make: its journal
    /// line names them (`shm.create orders 4096B Base`), and `PosixShm`'s typed call carries
    /// only the name.
    static CREATE: Cell<Option<(usize, PageSize)>> = const { Cell::new(None) };
    /// The journal detail of the `Os` call this thread is about to make, by its entry: the
    /// call's objects as the program knows them (a mapping by address and size, a descriptor by
    /// the object it names), where the typed call's own text gives numbers.
    static SHOWN: RefCell<Option<(&'static str, String)>> = const { RefCell::new(None) };
}

/// One open typed call.
pub(super) struct Frame {
    /// Its catalogue entry (`os.munmap`).
    pub(super) entry: &'static str,
    /// What its raw calls noted.
    pub(super) note: Note,
    /// Whether the world keeps no record of it: a call of a part the world only passes on, which
    /// journals no line.
    pub(super) silent: bool,
    /// Whether the thread was already panicking when it opened: a call a destructor makes on an
    /// unwind path, which stays open until its own `leave`.
    unwinding: bool,
    /// The world call the allocator leaves out, for the typed call's length. Declared last, so
    /// the note's strings are freed inside it.
    _world: WorldCall,
}

/// What a typed call's raw calls noted for its journal line and for the model.
#[derive(Default)]
pub(super) struct Note {
    /// The journal detail announced for an `Os` call (`0x7f…+8KiB [0x0..0x1000]`).
    pub(super) shown: Option<String>,
    /// The answer the line shows (a mapping's address, a PID).
    pub(super) answer: Option<String>,
    /// Lines journaled after the call's own (`os.clone_vm helper signalled SIGBUS`).
    pub(super) after: Vec<(&'static str, String)>,
    /// A shared-memory call's region name, as the program gave it.
    pub(super) region: Option<String>,
    /// The length and page size of the region a `shm.create` makes.
    pub(super) create: Option<(usize, PageSize)>,
    /// The huge page of the region `shm.create` makes, when it is a huge-page one.
    pub(super) huge: Option<usize>,
    /// The model's object of that huge-page region, until the region maps it.
    pub(super) object: Option<Arc<HugeObject>>,
}

/// Opens typed call `entry` on this thread, the world call `world` held until it closes.
pub(super) fn open(entry: &'static str, world: WorldCall, note: Note, silent: bool) {
    let frame = Frame {
        entry,
        note,
        silent,
        unwinding: thread::panicking(),
        _world: world,
    };
    // On a thread that is ending the call runs with no record.
    let _ = FRAMES.try_with(|f| f.borrow_mut().push(frame));
}

/// Closes the innermost typed call open on this thread, returning it.
pub(super) fn close() -> Option<Frame> {
    FRAMES.try_with(|f| f.borrow_mut().pop()).ok().flatten()
}

/// Closes the innermost typed call open on this thread when it is a call of `entry`, returning
/// it; `None` when that call was never opened here (it was refused, or declined and closed).
pub(super) fn close_of(entry: &str) -> Option<Frame> {
    FRAMES.try_with(|f| f.borrow_mut().pop_if(|fr| fr.entry == entry)).ok().flatten()
}

/// Closes the calls open on this thread whose bodies are unwinding (a panic began after they
/// opened): what reaches the kernel from here is a release on the unwind path. Their world
/// calls end with them, so the program's allocations count again.
fn close_unwound() {
    if !thread::panicking() {
        return;
    }
    loop {
        let stale = FRAMES.try_with(|f| f.borrow_mut().pop_if(|fr| !fr.unwinding)).ok().flatten();
        if stale.is_none() {
            break;
        }
    }
}

/// Runs `f` on the innermost call open on this thread, if any and not unwinding.
fn live<R>(f: impl FnOnce(&mut Frame) -> R) -> Option<R> {
    close_unwound();
    FRAMES.try_with(|fr| fr.borrow_mut().last_mut().map(f)).ok().flatten()
}

/// The entry of the typed call open on this thread; `None` in a release.
pub(super) fn entry() -> Option<&'static str> {
    live(|fr| fr.entry)
}

/// Runs `f` on the open call's note; `None` when no call is open.
pub(super) fn note<R>(f: impl FnOnce(&mut Note) -> R) -> Option<R> {
    live(|fr| f(&mut fr.note))
}

/// A call of the world's `Os` or `Shm`, for as long as the value lives: when its body unwinds,
/// the typed call it opened is closed as the unwind leaves it, and an announced detail no call
/// took is dropped.
#[must_use = "the call's unwind guard lasts as long as the value"]
pub(crate) struct Call(());

impl Drop for Call {
    fn drop(&mut self) {
        if thread::panicking() {
            close_unwound();
            let stale = SHOWN.try_with(RefCell::take);
            drop(stale);
        }
    }
}

/// A call of the world's `Os` or `Shm` begins: its unwind guard.
pub(crate) fn begin_call() -> Call {
    Call(())
}

/// A call of `entry` begins, its journal detail `detail()` (formatted in a world call, so the
/// allocator leaves it out): taken by the call's `enter`.
pub(crate) fn announce(entry: &'static str, detail: impl FnOnce() -> String) -> Call {
    let world = WorldCall::enter();
    let stale = SHOWN.try_with(|s| s.replace(Some((entry, detail()))));
    drop(stale);
    drop(world);
    Call(())
}

/// The detail announced for `entry`, taken; a detail announced for another entry is dropped.
pub(super) fn take_shown(entry: &'static str) -> Option<String> {
    let (announced, shown) = SHOWN.try_with(RefCell::take).ok().flatten()?;
    (announced == entry).then_some(shown)
}

/// Announces the arguments of the `Shm::create` this thread makes next, for its journal line;
/// cleared by `take_create` at its `enter`, and by `None` after it.
pub(crate) fn announce_create(args: Option<(usize, PageSize)>) {
    let _ = CREATE.try_with(|c| c.set(args));
}

/// The arguments `announce_create` announced, taken.
pub(super) fn take_create() -> Option<(usize, PageSize)> {
    CREATE.try_with(Cell::take).ok().flatten()
}

#[cfg(test)]
mod tests {
    use core::cell::Cell;
    use std::{
        boxed::Box,
        panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    };

    use super::{Note, begin_call, entry, open};
    use crate::alloc_depth::{WorldCall, world_depth};

    /// A body that unwinds past `leave` leaves no call open once the unwind leaves the call:
    /// the thread's allocations count as the program's again, and its next release is a drop.
    #[test]
    fn a_call_whose_body_unwinds_is_closed_by_its_guard() {
        let r = catch_unwind(AssertUnwindSafe(|| {
            let _call = begin_call();
            open("os.munmap", WorldCall::enter(), Note::default(), false);
            assert_eq!(entry(), Some("os.munmap"));
            resume_unwind(Box::new("the body unwinds"));
        }));
        assert!(r.is_err());
        assert_eq!(entry(), None);
        assert_eq!(world_depth(), 0);
    }

    /// A release on the unwind path of a body (a mapping the body held, dropped) is a release:
    /// it sees no call open.
    #[test]
    fn a_release_on_a_bodys_unwind_path_sees_no_call() {
        struct Held<'a>(&'a Cell<Option<Option<&'static str>>>);
        impl Drop for Held<'_> {
            fn drop(&mut self) {
                self.0.set(Some(entry()));
            }
        }
        let seen = Cell::new(None);
        let r = catch_unwind(AssertUnwindSafe(|| {
            let _call = begin_call();
            open("os.mmap_fixed", WorldCall::enter(), Note::default(), false);
            let _held = Held(&seen);
            resume_unwind(Box::new("the body unwinds"));
        }));
        assert!(r.is_err());
        assert_eq!(seen.get(), Some(None));
        assert_eq!(world_depth(), 0);
    }
}
