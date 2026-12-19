//! The test's own reads and writes of a region, `SimWorld`'s inspection calls on its `Shm`
//! (not the `Shm` trait's): `view` (a Pod row for `expect`), `write_at` and `read_at`.
//!
//! Which accesses are allowed depends on whether another thread can touch the region now. A
//! `u8`, `u16`, `u32` or `u64` at its natural alignment is always allowed, as **one** atomic
//! access of exactly that size (`write_at` a `Release` store, `read_at` an `Acquire` load), the
//! same size as the SUT's atomic at that address. Any other type is a plain copy, allowed only
//! while the process is quiescent: in a single-process world, while it runs no task but the
//! calling thread and the harness's main thread (`/proc/self/task`); a task the world does not
//! know refuses the copy, naming its tid. The slots that let a multi-process world prove
//! quiescence (two equal collections of every slot) are the multi-process world's.

use core::{
    fmt,
    mem::size_of,
    panic::Location,
    ptr::{self, NonNull},
    sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering},
};
use std::{
    format,
    fs::{self, OpenOptions},
    os::fd::AsFd,
    string::String,
    vec,
    vec::Vec,
};

use zerocopy::{FromBytes, Immutable, IntoBytes};

use super::{super::os::declined_panic, SimShm};
use cleantest_process::kernel as raw;
use cleantest_report::Sink;
use cleantest_report::{PodFields, Report};

/// A region read as a Pod row: what `expect` compares (`{ head: 3, tail: 3, .. }`).
pub struct ShmView<T>(T);
impl<T: fmt::Debug> fmt::Debug for ShmView<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ShmView").field(&self.0).finish()
    }
}
impl<T> ShmView<T> {
    /// Returns the value read.
    pub fn into_inner(self) -> T {
        self.0
    }
}
impl<T: PodFields + IntoBytes + Immutable> Report for ShmView<T> {
    fn report(&self, out: Sink<'_>) {
        out.pod(&self.0);
    }
}

/// How one access is made.
enum Access {
    /// One atomic access of the value's size (1, 2, 4 or 8 bytes, naturally aligned).
    Atomic,
    /// A plain copy (the process is quiescent).
    Plain,
}

impl SimShm {
    /// Reads region `name` whole as a `T`, for `expect`: `w.shm().view::<RingHeader>("orders")`.
    ///
    /// # Panics
    ///
    /// As [`SimShm::read_at`].
    #[track_caller]
    pub fn view<T: PodFields + FromBytes + IntoBytes + Immutable>(&self, name: &str) -> ShmView<T> {
        ShmView(self.read_at(name, 0))
    }
    /// Writes `value` at `offset` of region `name`, journaled as the test's
    /// (`shm.write_at orders +0 8B`).
    ///
    /// # Panics
    /// A write past the region's end, or a type the rule above refuses: the test fails, naming
    /// the region.
    #[track_caller]
    pub fn write_at<T: IntoBytes + Immutable + ?Sized>(&self, name: &str, offset: usize, value: &T) {
        let bytes = value.as_bytes();
        let how = self.access("write_at", name, offset, bytes.len(), Location::caller());
        let Some(map) = self.mapping("write_at", name, offset, bytes.len(), Location::caller()) else {
            return;
        };
        match how {
            Some(Access::Atomic) => map.window.store(offset, bytes),
            Some(Access::Plain) => {
                // SAFETY: checked: `access` found no task of this process but this thread and the
                // harness's main thread (`/proc/self/task`), which runs the harness, not the SUT,
                // so no thread of the SUT stores during the copy. Relied on, not checked here: no
                // other process maps the region (this world is one process and starts none, and the
                // region's file is in its own run directory), and no SUT signal handler stores
                // into it (a process this module cannot see does neither).
                unsafe { map.window.copy_in(offset, bytes) };
            }
            None => return,
        }
        self.process.journal.record_text("shm", "write_at", format!("{name} +{offset} {}B (participant: test)", bytes.len()));
    }
    /// Reads a `T` at `offset` of region `name`, journaled as the test's.
    ///
    /// # Panics
    /// As [`SimShm::write_at`].
    #[track_caller]
    pub fn read_at<T: FromBytes + IntoBytes + Immutable>(&self, name: &str, offset: usize) -> T {
        let len = size_of::<T>();
        let mut out = T::new_zeroed();
        let how = self.access("read_at", name, offset, len, Location::caller());
        let Some(map) = self.mapping("read_at", name, offset, len, Location::caller()) else { return out };
        match how {
            Some(Access::Atomic) => map.window.load(offset, out.as_mut_bytes()),
            Some(Access::Plain) => {
                // SAFETY: as in `write_at`: the same check (no task but this thread and the
                // harness's main thread) and the same two conditions relied on.
                unsafe { map.window.copy_out(offset, out.as_mut_bytes()) };
            }
            None => return out,
        }
        self.process.journal.record_text("shm", "read_at", format!("{name} +{offset} {len}B (participant: test)"));
        out
    }

    /// The access the rule allows for `len` bytes at `offset`, or `None` after failing the test.
    fn access(&self, call: &str, name: &str, offset: usize, len: usize, site: &'static Location<'static>) -> Option<Access> {
        if matches!(len, 1 | 2 | 4 | 8) && offset.is_multiple_of(len) {
            return Some(Access::Atomic);
        }
        let Some(tid) = unknown_task() else { return Some(Access::Plain) };
        let msg = self.process.journal.decline(
            "shm",
            format!("{call} {name} +{offset}"),
            format!(
                "{call} {name} +{offset}: a {len}-byte plain copy while the test process has a thread the world did not start (tid {tid}), which may store mid-copy; write the field's own type (`u8`, `u16`, `u32` or `u64` at its natural alignment), or end that thread first"
            ),
            site,
        );
        declined_panic(msg);
        None
    }

    /// Region `name` mapped for one access, checked to hold `offset + len` bytes.
    fn mapping(&self, call: &str, name: &str, offset: usize, len: usize, site: &'static Location<'static>) -> Option<Mapped> {
        let fail = |why: String| {
            let msg = self.process.journal.decline("shm", format!("{call} {name} +{offset}"), why, site);
            declined_panic(msg);
            None
        };
        let p = match self.process.machine.run() {
            Ok(r) => r.join("shm").join(name.trim_start_matches('/')),
            Err(e) => return fail(format!("{call} {name}: the world's directory: {e}")),
        };
        let f = match OpenOptions::new().read(true).write(true).open(&p) {
            Ok(f) => f,
            Err(e) => return fail(format!("{call} {name}: no region `{name}` in the world ({e}); an anonymous huge-page region has no name")),
        };
        let size = f.metadata().map_or(0, |m| usize::try_from(m.len()).unwrap_or(usize::MAX));
        if offset.checked_add(len).is_none_or(|end| end > size) {
            return fail(format!("{call} {name} +{offset}: {len} bytes past the region's end (it is {size} bytes)"));
        }
        // SAFETY: no `MAP_FIXED`: a new shared mapping; the kernel picks the address.
        match unsafe { raw::mmap(0, size, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, Some(f.as_fd()), 0) } {
            Ok(ptr) => {
                // SAFETY: the run `mmap` just made: `size` bytes, read-write, mapped until
                // `Mapped` drops; the SUT and other processes reach the region's bytes with their
                // own atomics or not at all while it is not quiescent (the rule above).
                let window = unsafe { Window::new(ptr, size) };
                Some(Mapped { window })
            }
            Err(e) => fail(format!("{call} {name}: mapping it: {e}")),
        }
    }
}

/// A region mapped for one access, unmapped after.
struct Mapped {
    window: Window,
}
impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: the run `mapping` made for this access, owned here and unmapped once. Its `Err`
        // can only name a bad range, which `mapping` rules out, and `drop` has no caller to
        // report to.
        let _ = unsafe { raw::munmap(self.window.ptr.as_ptr(), self.window.len) };
    }
}

/// A run of shared bytes every access is bounded to: an atomic access is checked to lie inside
/// the run and to be naturally aligned, so no input reaches memory outside it.
pub(crate) struct Window {
    ptr: NonNull<u8>,
    len: usize,
}
impl Window {
    /// The run `[ptr, ptr + len)`.
    ///
    /// # Safety
    ///
    /// The run is live, readable and writable for the window's life, `ptr` is aligned to 8, and
    /// any other thread or process that reaches its bytes uses atomics of the same size at the
    /// same addresses (plain copies are the caller's own, under [`Window::copy_in`]'s contract).
    pub(crate) const unsafe fn new(ptr: NonNull<u8>, len: usize) -> Self {
        Self { ptr, len }
    }
    /// The address of `n` bytes at `offset`, checked.
    ///
    /// # Panics
    ///
    /// When the bytes are not inside the run, or `offset` is not a multiple of `align`.
    fn at(&self, offset: usize, n: usize, align: usize) -> *mut u8 {
        assert!(
            offset.checked_add(n).is_some_and(|end| end <= self.len),
            "{n} bytes at +{offset} are outside the run of {} bytes",
            self.len
        );
        assert!(offset.is_multiple_of(align), "+{offset} is not aligned to {align}");
        self.ptr.as_ptr().wrapping_add(offset)
    }
    /// Stores `bytes` (1, 2, 4 or 8 of them) at `offset` as one `Release` atomic of that size.
    ///
    /// # Panics
    ///
    /// When `bytes` is another length, or the access is outside the run or unaligned.
    pub(crate) fn store(&self, offset: usize, bytes: &[u8]) {
        let n = bytes.len();
        let at = self.at(offset, n, n);
        let mut w = [0u8; 8];
        w[..n].copy_from_slice(bytes);
        match n {
            // SAFETY: `at` is inside the run and aligned to `n` (checked by `at`); the run is live
            // and every other access to it is atomic (`Window::new`'s contract).
            1 => unsafe { AtomicU8::from_ptr(at) }.store(w[0], Ordering::Release),
            // SAFETY: as above.
            2 => unsafe { AtomicU16::from_ptr(at.cast()) }.store(u16::from_ne_bytes([w[0], w[1]]), Ordering::Release),
            // SAFETY: as above.
            4 => unsafe { AtomicU32::from_ptr(at.cast()) }.store(u32::from_ne_bytes([w[0], w[1], w[2], w[3]]), Ordering::Release),
            // SAFETY: as above.
            8 => unsafe { AtomicU64::from_ptr(at.cast()) }.store(u64::from_ne_bytes(w), Ordering::Release),
            _ => panic!("an atomic store is 1, 2, 4 or 8 bytes, not {n}"),
        }
    }
    /// Loads `out.len()` (1, 2, 4 or 8) bytes at `offset` as one `Acquire` atomic of that size.
    ///
    /// # Panics
    ///
    /// As [`Window::store`].
    pub(crate) fn load(&self, offset: usize, out: &mut [u8]) {
        let n = out.len();
        let at = self.at(offset, n, n);
        let w: [u8; 8] = match n {
            // SAFETY: as in `store`: inside the run, aligned, every other access atomic.
            1 => pad(&[unsafe { AtomicU8::from_ptr(at) }.load(Ordering::Acquire)]),
            // SAFETY: as above.
            2 => pad(&unsafe { AtomicU16::from_ptr(at.cast()) }.load(Ordering::Acquire).to_ne_bytes()),
            // SAFETY: as above.
            4 => pad(&unsafe { AtomicU32::from_ptr(at.cast()) }.load(Ordering::Acquire).to_ne_bytes()),
            // SAFETY: as above.
            8 => unsafe { AtomicU64::from_ptr(at.cast()) }.load(Ordering::Acquire).to_ne_bytes(),
            _ => panic!("an atomic load is 1, 2, 4 or 8 bytes, not {n}"),
        };
        out.copy_from_slice(&w[..n]);
    }
    /// Copies `bytes` to `offset` with plain stores.
    ///
    /// # Safety
    ///
    /// No other thread or process reads or writes the run's bytes during the call.
    ///
    /// # Panics
    ///
    /// When the bytes are not inside the run.
    pub(crate) unsafe fn copy_in(&self, offset: usize, bytes: &[u8]) {
        let at = self.at(offset, bytes.len(), 1);
        // SAFETY: `at..at + len` is inside the run (checked by `at`), nothing else accesses it now
        // (this fn's `# Safety`), and `bytes` is the caller's value, outside the run.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), at, bytes.len()) };
    }
    /// Copies the bytes at `offset` into `out` with plain loads.
    ///
    /// # Safety
    ///
    /// As [`Window::copy_in`].
    ///
    /// # Panics
    ///
    /// When the bytes are not inside the run.
    pub(crate) unsafe fn copy_out(&self, offset: usize, out: &mut [u8]) {
        let at = self.at(offset, out.len(), 1);
        // SAFETY: as in `copy_in`; `out` is the caller's buffer, outside the run.
        unsafe { ptr::copy_nonoverlapping(at, out.as_mut_ptr(), out.len()) };
    }
}

/// `b`'s bytes, zero-padded to eight.
fn pad(b: &[u8]) -> [u8; 8] {
    let mut w = [0u8; 8];
    w[..b.len()].copy_from_slice(b);
    w
}

/// A task of the process other than the caller and the main thread, if one runs.
fn unknown_task() -> Option<i32> {
    let me = raw::gettid();
    let main = raw::getpid();
    let tasks: Vec<i32> = fs::read_dir("/proc/self/task").map_or_else(|_| vec![], |d| d.flatten().filter_map(|e| e.file_name().to_str().and_then(|s| s.parse().ok())).collect());
    tasks.into_iter().find(|t| *t != me && *t != main)
}
