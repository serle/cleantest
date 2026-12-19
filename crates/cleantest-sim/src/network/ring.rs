//! The kernel's end of an `AF_XDP` socket's rings: four memfds the program maps as it would the
//! socket, mapped here too, with the producer, consumer and flags words where `XDP_MMAP_OFFSETS`
//! says. The program's end is `Host`'s own code.

use core::{
    marker::PhantomData,
    ptr::NonNull,
    sync::atomic::{AtomicU32, Ordering},
};
use std::{
    io,
    os::fd::{AsFd as _, BorrowedFd, OwnedFd},
};

use worldports::XdpDesc;

use cleantest_process::kernel as raw;

/// Where the words and the entries lie, the same in every ring: each word on a line of its own.
const PRODUCER: usize = 0;
const CONSUMER: usize = 64;
const FLAGS: usize = 128;
const ENTRIES: usize = 192;

/// `struct xdp_mmap_offsets`: producer, consumer, entries and flags, for the rx, tx, fill and
/// completion rings.
pub(super) fn mmap_offsets() -> [u8; 128] {
    let mut out = [0; 128];
    let words = [PRODUCER, CONSUMER, ENTRIES, FLAGS];
    for (to, at) in out.as_chunks_mut::<8>().0.iter_mut().zip(words.iter().cycle()) {
        *to = (*at as u64).to_ne_bytes();
    }
    out
}

/// What one entry of a ring is: a descriptor (rx, tx) or a chunk's address (fill, completion).
pub(super) trait Entry: Copy {}
impl Entry for XdpDesc {}
impl Entry for u64 {}

/// One ring as the kernel holds it.
pub(super) struct Ring<T> {
    memory: OwnedFd,
    base: NonNull<u8>,
    len: usize,
    entries: u32,
    /// The kernel's own index: the producer's of a ring it fills, the consumer's of one it
    /// reads. The shared word is written from it and never read back.
    index: u32,
    entry: PhantomData<T>,
}

// SAFETY: the mapping `base` names is the value's own, unmapped only by its drop, and reached
// through `&mut self` or by atomic words; nothing is tied to a thread.
unsafe impl<T: Entry> Send for Ring<T> {}

impl<T: Entry> Ring<T> {
    /// A ring of `entries` entries, a power of two.
    pub(super) fn new(entries: u32) -> io::Result<Self> {
        let bytes = (entries as usize).checked_mul(size_of::<T>()).and_then(|n| n.checked_add(ENTRIES + raw::page_size()));
        let len = bytes.ok_or_else(|| io::Error::from_raw_os_error(libc::ENOMEM))? / raw::page_size() * raw::page_size();
        let memory = raw::memfd_create(c"cleantest-xsk-ring", libc::MFD_CLOEXEC)?;
        raw::ftruncate(memory.as_fd(), len as u64)?;
        // SAFETY: no `MAP_FIXED`: a new mapping where the kernel picks, of the file just made.
        let base = unsafe { raw::mmap(0, len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, Some(memory.as_fd()), 0) }?;
        Ok(Self {
            memory,
            base,
            len,
            entries,
            index: 0,
            entry: PhantomData,
        })
    }

    /// The file the program maps.
    pub(super) fn file(&self) -> BorrowedFd<'_> {
        self.memory.as_fd()
    }

    fn word(&self, at: usize) -> &AtomicU32 {
        // SAFETY: `at` is one of the three word offsets, inside the mapping (at least a page).
        let word = unsafe { self.base.as_ptr().add(at) };
        // SAFETY: the word is mapped for as long as `self`, aligned (each offset is a multiple of
        // 64), and both ends reach it by atomic operations only.
        unsafe { AtomicU32::from_ptr(word.cast()) }
    }

    fn slot(&self, index: u32) -> *mut T {
        let at = ENTRIES + (index & (self.entries - 1)) as usize * size_of::<T>();
        // SAFETY: the masked index is below `entries`, so the slot is inside the mapping
        // (`new` sized it), and `ENTRIES` is a multiple of an entry's alignment.
        unsafe { self.base.as_ptr().add(at) }.cast()
    }

    /// How many more entries the kernel can put in a ring it fills.
    pub(super) fn room(&self) -> u32 {
        let taken = self.word(CONSUMER).load(Ordering::Acquire);
        self.entries - self.index.wrapping_sub(taken).min(self.entries)
    }

    /// Puts `entry` in a ring the kernel fills; `false` when it is full.
    pub(super) fn push(&mut self, entry: T) -> bool {
        if self.room() == 0 {
            return false;
        }
        // SAFETY: the slot is inside the mapping, aligned, and the consumer has released it
        // (its index, loaded with `Acquire` in `room`).
        unsafe { self.slot(self.index).write(entry) };
        self.index = self.index.wrapping_add(1);
        self.word(PRODUCER).store(self.index, Ordering::Release);
        true
    }

    /// Whether the program has put nothing more in a ring the kernel reads.
    pub(super) fn is_empty(&self) -> bool {
        self.word(PRODUCER).load(Ordering::Acquire) == self.index
    }

    /// Takes the next entry of a ring the kernel reads.
    pub(super) fn pop(&mut self) -> Option<T> {
        if self.is_empty() {
            return None;
        }
        // SAFETY: the slot is inside the mapping and aligned, and holds an entry the producer
        // published (its index, loaded with `Acquire` in `is_empty`); every bit pattern is a
        // valid `T` (`Entry` is sealed to two plain integers' types).
        let entry = unsafe { self.slot(self.index).read() };
        self.index = self.index.wrapping_add(1);
        self.word(CONSUMER).store(self.index, Ordering::Release);
        Some(entry)
    }

    /// Asks the program for a kick, or stops asking (`XDP_RING_NEED_WAKEUP`).
    pub(super) fn ask_kick(&self, on: bool) {
        let flag = if on { libc::XDP_RING_NEED_WAKEUP } else { 0 };
        self.word(FLAGS).store(flag, Ordering::Relaxed);
    }
}

impl<T> Drop for Ring<T> {
    fn drop(&mut self) {
        // SAFETY: the mapping `new` made, given up once. A refusal leaves it mapped, which
        // nothing relies on.
        let _ = unsafe { raw::munmap(self.base.as_ptr(), self.len) };
    }
}
