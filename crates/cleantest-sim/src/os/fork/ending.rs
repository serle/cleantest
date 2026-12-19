//! A forked child's endings that cannot go through std's output: a panic's text, written by
//! `write(2)` from a buffer on the stack, and the end of a child that panics outside `f` or uses
//! the parent's world, sent down its ring before `_exit`.
//!
//! std's own hook takes the stderr lock, or libtest's capture mutex when the thread's output is
//! captured, and another thread of the parent may have held either at the fork: in the child no
//! thread ever releases it, so the child would hang in its own panic, and the parent's `wait()`
//! with it. The fork holds the stderr and stdout locks across `fork()`, but libtest's capture has
//! no API to hold; so in a forked child the hook takes no output lock. Its one lock is the ring's
//! writer, taken only by `try_lock`: a panic raised while the writer is held (by this thread, or
//! by a thread the fork did not copy) sends no record, and the exit status 101 still tells the
//! parent the child panicked. std itself holds its hook's read lock while any hook runs.
//!
//! ```text
//!  parent, before its first fork:  hook = forked child ? raw : the previous hook
//!  child: panic in f        ─► raw text to fd 2 ─► unwind to fork_with's catch ─► record, _exit(101)
//!         panic outside f   ─► raw text to fd 2 ─► record, _exit(101)
//!         parent's world    ─► raw text to fd 2 ─► record, _exit(101)   (no unwind, no hook)
//! ```
//!
//! A model checker tried a fork while other threads hold any of these locks: a child that takes
//! none of the output locks always ends.

use core::{
    fmt::{self, Write as _},
    panic::Location,
    ptr,
    sync::atomic::{AtomicBool, AtomicPtr, Ordering},
};
use std::{boxed::Box, io, panic, sync::Arc, sync::Once};

use super::{EXIT_PANICKED, guard::in_forked_child};
use crate::os::children::{ChildSide, Record, exit_now};

/// The forked child's side, once it is live: one reference of its `Arc`, never given back, so
/// the side outlives every thread of the child (which ends by `_exit`, never by returning); null
/// in every other process.
static SIDE: AtomicPtr<ChildSide> = AtomicPtr::new(ptr::null_mut());
/// Whether the child is running `f`, whose panic unwinds to `fork_with`'s catch; outside it a
/// panic ends the child at the hook.
static IN_F: AtomicBool = AtomicBool::new(false);

/// The bytes a panic's record may take, its kind byte first; a longer text is cut.
const RECORD_BYTES: usize = 2048;

/// A panic's record on the stack: the kind byte, then the text, written by `write!` and cut at
/// [`RECORD_BYTES`].
struct PanicRecord {
    buf: [u8; RECORD_BYTES],
    len: usize,
}

impl PanicRecord {
    const fn new() -> Self {
        let mut buf = [0; RECORD_BYTES];
        buf[0] = Record::Panicked as u8;
        Self { buf, len: 1 }
    }
    /// The text, without the kind byte.
    fn text(&self) -> &[u8] {
        &self.buf[1..self.len]
    }
    /// The whole record.
    fn record(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl fmt::Write for PanicRecord {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = RECORD_BYTES - self.len;
        let n = s.len().min(room);
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// Writes `bytes` to fd 2 by `write(2)`, taking no lock, again after a signal interrupts it; a
/// failed write is dropped, since there is nowhere left to report it.
fn raw_stderr(bytes: &[u8]) {
    let mut rest = bytes;
    while !rest.is_empty() {
        // SAFETY: `rest` is valid for `rest.len()` bytes; fd 2 is a number the kernel checks.
        let n = unsafe { libc::write(libc::STDERR_FILENO, rest.as_ptr().cast(), rest.len()) };
        match usize::try_from(n) {
            Ok(0) => return,
            Ok(n) => rest = &rest[n..],
            Err(_) if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

/// Installs, once per process and before its first fork, the hook that in a forked child writes
/// a panic's text by `write(2)` and, outside `f`, ends the child; in every other process it is
/// the hook it replaced. A hook the test sets after its first fork replaces this one.
pub(super) fn install_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if !in_forked_child() {
                previous(info);
                return;
            }
            let mut rec = PanicRecord::new();
            let _ = write!(rec, "a forked child {info}");
            raw_stderr(rec.text());
            raw_stderr(b"\n");
            if !IN_F.load(Ordering::Relaxed) {
                send_and_exit(&rec);
            }
        }));
    });
}

/// Keeps the child's side for the rest of the process, once it is live and before `f`: from here
/// a refusal or a panic outside `f` sends its record there.
pub(super) fn enter(side: Arc<ChildSide>) {
    // The reference is never given back: the child ends by `_exit`, so the side outlives every
    // thread that can read `SIDE`.
    SIDE.store(Arc::into_raw(side).cast_mut(), Ordering::Release);
}

/// Marks the child as running `f`: a panic now unwinds to `fork_with`'s catch.
pub(super) fn enter_f() {
    IN_F.store(true, Ordering::Relaxed);
}

/// Marks the child as done with `f`: a panic now ends the child at the hook.
pub(super) fn leave_f() {
    IN_F.store(false, Ordering::Relaxed);
}

/// Ends a forked child that used the parent's world at `at`: its text to fd 2 and down its ring
/// as its panic, then `_exit(101)`, without unwinding (a drop on the way could reach the parent's
/// world again) and without std's hook.
pub(super) fn refuse(text: fmt::Arguments<'_>, at: &Location<'_>) -> ! {
    let mut rec = PanicRecord::new();
    let _ = write!(rec, "{text} (at {at})");
    raw_stderr(b"a forked child panicked: ");
    raw_stderr(rec.text());
    raw_stderr(b"\n");
    send_and_exit(&rec)
}

/// Sends `rec` as the child's panic, if its side is live and no other thread is writing to its
/// ring, and `_exit`s with the panic's status.
fn send_and_exit(rec: &PanicRecord) -> ! {
    let side = SIDE.load(Ordering::Acquire);
    if !side.is_null() {
        // SAFETY: `SIDE` holds a reference of the side's `Arc` that is never given back (`enter`),
        // so the pointee lives for the rest of the process, on every thread.
        unsafe { &*side }.try_send_record(rec.record());
    }
    exit_now(EXIT_PANICKED)
}
