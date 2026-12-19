//! Memory of the program's own that a card writes: a registration (`ibv_reg_mr`), a handle on
//! the program's bytes where they are, until the library lets them go.

use core::{
    fmt,
    ops::Range,
    ptr::NonNull,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::{
    string::String,
    sync::{Arc, Mutex, PoisonError, Weak},
    thread,
    vec::Vec,
};

use super::{Memories, Word};
use crate::device::ProcessId;

/// One registration, as the process's table of claims keeps it.
struct Claim {
    /// Which registration made it, so a release removes its own claim only.
    id: u64,
    range: Range<usize>,
    world: usize,
    process: ProcessId,
    name: String,
    file: String,
    of: Weak<Registered>,
}

/// Every range a world's registrations reach, for the whole process: two worlds are never
/// handed the same bytes.
static CLAIMS: Mutex<Vec<Claim>> = Mutex::new(Vec::new());
/// The next claim's id.
static NEXT_CLAIM: AtomicU64 = AtomicU64::new(0);

struct Registered {
    claim: u64,
    start: NonNull<u8>,
    len: usize,
    name: String,
    released: AtomicBool,
    world: Weak<Memories>,
}

// SAFETY: the pointer is the program's range, which the registration's caller promised valid
// until `release` or the world's end; every access through it is atomic, under the world's memory lock.
unsafe impl Send for Registered {}
// SAFETY: as for `Send`.
unsafe impl Sync for Registered {}

/// A handle on bytes of the program's own that a card reads and writes
/// ([`DeviceMemories::register_memory`](super::DeviceMemories::register_memory)). `Clone + Send +
/// Sync`; it ends at [`ProgramMemory::release`], for every clone.
#[derive(Clone)]
pub struct ProgramMemory(Arc<Registered>);

impl fmt::Debug for ProgramMemory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ProgramMemory({:?}, {} bytes)", self.0.name, self.0.len)
    }
}

/// Lets go of every claim of the world at `world`: its end.
pub(crate) fn forget_claims(world: usize) {
    CLAIMS.lock().unwrap_or_else(PoisonError::into_inner).retain(|c| c.world != world);
}

/// The registrations of `process` that nothing let go of, taken off the claims: its memory is
/// about to go.
pub(super) fn left_by(process: ProcessId) -> Vec<ProgramMemory> {
    let mut claims = CLAIMS.lock().unwrap_or_else(PoisonError::into_inner);
    claims.extract_if(.., |c| c.process == process).filter_map(|c| c.of.upgrade().map(ProgramMemory)).collect()
}

impl ProgramMemory {
    /// Registers `[start, start + len)` for `world`.
    ///
    /// # Safety
    ///
    /// The range is valid for reads and writes until [`ProgramMemory::release`] is called or the
    /// world ends, and
    /// the program's accesses to bytes a card may be writing are atomic words of the width the
    /// engine uses there.
    ///
    /// # Panics
    ///
    /// When another world of the process has claimed a byte of the range.
    pub(crate) unsafe fn register((world, process): (&Arc<Memories>, ProcessId), name: &str, file: &str, start: NonNull<u8>, len: usize) -> Self {
        let range = start.as_ptr().addr()..start.as_ptr().addr() + len;
        let me = Arc::as_ptr(world).addr();
        let mut claims = CLAIMS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(c) = claims.iter().find(|c| c.world != me && c.range.start < range.end && range.start < c.range.end) {
            panic!(
                "`{name}`: these bytes lie in `{}`, memory registered with `{}`, which belongs to another world of this process: two worlds are never handed the same bytes",
                c.name, c.file
            );
        }
        let id = NEXT_CLAIM.fetch_add(1, Ordering::Relaxed);
        let registered = Arc::new(Registered {
            claim: id,
            start,
            len,
            name: String::from(name),
            released: AtomicBool::new(false),
            world: Arc::downgrade(world),
        });
        claims.push(Claim {
            id,
            range,
            world: me,
            process,
            name: String::from(name),
            file: String::from(file),
            of: Arc::downgrade(&registered),
        });
        Self(registered)
    }

    /// Returns the name it was registered with.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.0.name
    }
    /// Returns its length in bytes.
    #[must_use]
    #[expect(clippy::len_without_is_empty, reason = "a registration names its length; an empty one is legal")]
    pub fn len(&self) -> usize {
        self.0.len
    }
    /// Returns the program's address of its first byte.
    #[must_use]
    pub fn address(&self) -> NonNull<u8> {
        self.0.start
    }
    /// Ends the registration for every clone, after an access in flight on another thread: when
    /// it returns nothing of the simulator's touches the bytes again. Again, nothing.
    pub fn release(&self) {
        let world = self.0.world.upgrade();
        let _seen = world.as_ref().map(|w| w.lock());
        self.0.released.store(true, Ordering::Release);
        CLAIMS.lock().unwrap_or_else(PoisonError::into_inner).retain(|c| c.id != self.0.claim);
    }
    /// Returns whether it has been let go.
    #[must_use]
    pub fn is_released(&self) -> bool {
        self.0.released.load(Ordering::Acquire)
    }

    #[track_caller]
    fn check(&self, offset: usize, size: usize, word: bool) {
        assert!(
            offset.checked_add(size).is_some_and(|e| e <= self.0.len),
            "`{}`: an access of {size} bytes at offset {offset} is past its end ({} bytes)",
            self.0.name,
            self.0.len
        );
        let at = self.0.start.as_ptr().addr() + offset;
        assert!(
            !word || at.is_multiple_of(size),
            "`{}`: a {size}-byte word at address {at:#x} is not aligned; use `read_bytes` and `write_bytes`",
            self.0.name
        );
    }

    #[track_caller]
    fn under<R>(&self, what: &str, f: impl FnOnce(*mut u8) -> R) -> Option<R> {
        let world = self.0.world.upgrade()?;
        let seen = world.lock();
        // `end` sets the flag under this lock: checked here, no access outlives the world.
        if world.is_ended() {
            return None;
        }
        if self.0.released.load(Ordering::Acquire) {
            drop(seen);
            world.fail(&self.0.name, format_args!("{what} `{}`, registered memory the library has let go", self.0.name));
            return None;
        }
        Some(f(self.0.start.as_ptr()))
    }

    #[track_caller]
    fn load<W: Word>(&self, offset: usize) -> W {
        self.check(offset, W::SIZE, true);
        // SAFETY: `check` put the word in the registered range, aligned; `register`'s caller
        // promised it valid until `release`, which has not happened (checked under the lock).
        self.under("read from", |base| unsafe { W::load(base.wrapping_add(offset)) }).unwrap_or_default()
    }

    #[track_caller]
    fn store<W: Word>(&self, offset: usize, v: W) {
        self.check(offset, W::SIZE, true);
        // SAFETY: as in `load`.
        self.under("wrote to", |base| unsafe { W::store(base.wrapping_add(offset), v) });
    }

    /// Reads one byte.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[must_use]
    #[track_caller]
    pub fn read_u8(&self, offset: usize) -> u8 {
        self.load(offset)
    }
    /// Reads one 16-bit word.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[must_use]
    #[track_caller]
    pub fn read_u16(&self, offset: usize) -> u16 {
        self.load(offset)
    }
    /// Reads one 32-bit word.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[must_use]
    #[track_caller]
    pub fn read_u32(&self, offset: usize) -> u32 {
        self.load(offset)
    }
    /// Reads one 64-bit word.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[must_use]
    #[track_caller]
    pub fn read_u64(&self, offset: usize) -> u64 {
        self.load(offset)
    }
    /// Writes one byte.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn write_u8(&self, offset: usize, value: u8) {
        self.store(offset, value);
    }
    /// Writes one 16-bit word.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn write_u16(&self, offset: usize, value: u16) {
        self.store(offset, value);
    }
    /// Writes one 32-bit word.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn write_u32(&self, offset: usize, value: u32) {
        self.store(offset, value);
    }
    /// Writes one 64-bit word.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn write_u64(&self, offset: usize, value: u64) {
        self.store(offset, value);
    }
    /// Compares and swaps a 64-bit word, `AcqRel`; after `release`, `Ok(current)`.
    ///
    /// # Errors
    ///
    /// What the word holds, when that is not `current`.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn compare_exchange_u64(&self, offset: usize, current: u64, new: u64) -> Result<u64, u64> {
        self.check(offset, 8, true);
        // SAFETY: as in `load`.
        self.under("swapped in", |base| unsafe { u64::exchange(base.wrapping_add(offset), current, new) })
            .unwrap_or(Ok(current))
    }
    /// Compares and swaps a 32-bit word.
    ///
    /// # Errors
    ///
    /// What the word holds, when that is not `current`.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn compare_exchange_u32(&self, offset: usize, current: u32, new: u32) -> Result<u32, u32> {
        self.check(offset, 4, true);
        // SAFETY: as in `load`.
        self.under("swapped in", |base| unsafe { u32::exchange(base.wrapping_add(offset), current, new) })
            .unwrap_or(Ok(current))
    }
    /// Applies a device's read-modify-write to a 64-bit word (a GPU's `atomicAdd_system`), `f` making
    /// the new value from the old; answers the old. Where the GPU's atomics on host memory are
    /// not native (over `PCIe`, as measured on an L4), it is a read and a later write, and a host store
    /// between them is lost; otherwise one atomic step.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn device_rmw_u64(&self, gpu: &str, offset: usize, f: impl Fn(u64) -> u64) -> u64 {
        self.check(offset, 8, true);
        let native = self.0.world.upgrade().is_some_and(|w| w.gpu(gpu).is_some_and(|g| g.native_atomics));
        if native {
            loop {
                let old = self.read_u64(offset);
                if self.compare_exchange_u64(offset, old, f(old)).is_ok() {
                    return old;
                }
            }
        }
        let old = self.read_u64(offset);
        // The device's read and its write are two PCIe transactions: the host may store between.
        thread::yield_now();
        self.write_u64(offset, f(old));
        old
    }
    /// Copies bytes out, as one access.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn read_bytes(&self, offset: usize, into: &mut [u8]) {
        self.check(offset, into.len(), false);
        let done = self.under("read from", |base| {
            for (i, b) in into.iter_mut().enumerate() {
                // SAFETY: as in `load`, a byte at a time.
                *b = unsafe { u8::load(base.wrapping_add(offset + i)) };
            }
        });
        if done.is_none() {
            into.fill(0);
        }
    }
    /// Copies bytes in, as one access.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn write_bytes(&self, offset: usize, from: &[u8]) {
        self.check(offset, from.len(), false);
        self.under("wrote to", |base| {
            for (i, &b) in from.iter().enumerate() {
                // SAFETY: as in `load`, a byte at a time.
                unsafe { u8::store(base.wrapping_add(offset + i), b) };
            }
        });
    }
}
