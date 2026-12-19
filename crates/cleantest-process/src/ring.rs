//! A ring: one producer (a participant) and one consumer (the test process) over a shared
//! region, so a participant's events reach the test process and a producer killed mid-record
//! leaves only whole records behind.
//!
//! ```text
//!   header: head (the consumer's position)  tail (the producer's)  capacity
//!   data:   ... [len u32][bytes, padded to 4] [len u32][bytes] ...
//!                ▲ head                                 ▲ tail: published with one Release store
//! ```
//!
//! The producer writes a whole record into free space, then advances `tail`; the consumer reads
//! only below `tail`, then advances `head`. Positions are `u32`s that wrap at 2^32 (a futex word
//! each), and a position's byte is `position & (capacity - 1)`. The capacity is a power of two, so
//! that byte runs on unbroken across the wrap, and at most 2^31, so `tail - head` (wrapping) is
//! always the unread length. Each side reads the capacity once, when it is made: a peer that
//! rewrites the header afterwards cannot send either side outside the data.
//!
//! A model checker tried a producer that dies at any step: every record read is whole and the next
//! in order, and every published record is read.

use core::{
    ptr::{self, NonNull},
    sync::atomic::{AtomicU32, Ordering},
};
use std::vec::Vec;

use thiserror::Error;

/// The ring's header, at the start of its region.
#[repr(C, align(64))]
pub struct RingHeader {
    head: AtomicU32,
    tail: AtomicU32,
    /// Set once, before the ring is shared; each side reads it once, when it is made.
    capacity: AtomicU32,
}

/// The bytes a record's length prefix takes.
const PREFIX: u32 = 4;
/// The largest capacity: past it, `tail - head` could not tell a full ring from an empty one.
const MAX_CAPACITY: u32 = 1 << 31;

/// Returns whether a ring can have `capacity` data bytes: a power of two from the prefix's 4 bytes
/// to 2^31.
const fn is_valid_capacity(capacity: u32) -> bool {
    capacity.is_power_of_two() && capacity >= PREFIX && capacity <= MAX_CAPACITY
}

/// Why a record was not written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RingFull {
    /// The record is longer than the ring could ever hold.
    #[error("a record of {len} bytes is longer than the ring's {capacity}")]
    TooLong {
        /// The record's length with its prefix and padding.
        len: usize,
        /// The ring's capacity.
        capacity: u32,
    },
    /// The unread records leave too little room: wait for `head` to move from `head`.
    #[error("the ring has no room until the consumer reads past {head}")]
    NoRoom {
        /// The consumer's position the full check read: a wait expects this value.
        head: u32,
    },
}

/// One side of a ring: the region's header and its data, and the capacity the side was made with.
#[derive(Clone, Copy)]
struct Region {
    header: NonNull<RingHeader>,
    data: NonNull<u8>,
    /// The header's capacity when the side was made, never read from the header again.
    capacity: u32,
}

/// The ring's producer: one per ring, in one participant.
pub struct Producer {
    region: Region,
}

/// The ring's consumer: one per ring, in the test process.
pub struct Consumer {
    region: Region,
}

// SAFETY: a producer writes only free space and its `tail`; the region is shared memory meant for
// any thread of any process, valid as long as the side lives (`from_raw`'s `# Safety`).
unsafe impl Send for Producer {}
// SAFETY: a consumer reads only below `tail` and writes only its `head`; as above.
unsafe impl Send for Consumer {}

impl RingHeader {
    /// Returns an empty ring's header for `capacity` data bytes, for a ring in ordinary memory (a
    /// ring in a file is zero-filled, then [`RingHeader::init`]).
    ///
    /// # Panics
    ///
    /// When `capacity` is not a power of two from 4 to 2^31.
    #[cfg(test)]
    pub const fn new(capacity: u32) -> Self {
        assert!(is_valid_capacity(capacity), "a ring's capacity is a power of two from 4 to 2^31");
        Self {
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
            capacity: AtomicU32::new(capacity),
        }
    }
    /// Sets the capacity of a zero-filled header, before the ring is shared.
    ///
    /// # Panics
    ///
    /// When `capacity` is not a power of two from 4 to 2^31.
    pub fn init(&self, capacity: u32) {
        assert!(is_valid_capacity(capacity), "a ring's capacity of {capacity} bytes is not a power of two from 4 to 2^31");
        self.capacity.store(capacity, Ordering::Release);
    }
    /// Returns the ring's data bytes as the header names them now (a side reads them once, when
    /// it is made).
    pub fn capacity(&self) -> u32 {
        self.capacity.load(Ordering::Acquire)
    }
    /// Returns the consumer's position, a futex word a producer short of room waits on.
    pub fn head(&self) -> &AtomicU32 {
        &self.head
    }
    /// Returns `head`, `tail` and `capacity`, which a test rewrites as a corrupt or hostile peer
    /// would.
    #[cfg(test)]
    pub fn words(&self) -> [&AtomicU32; 3] {
        [&self.head, &self.tail, &self.capacity]
    }
}

impl Region {
    /// Returns the side over the header at `header` and the data at `data`, with the capacity the
    /// header names now.
    ///
    /// # Safety
    ///
    /// As the sides' `from_raw`.
    ///
    /// # Panics
    ///
    /// When that capacity is not a power of two from 4 to 2^31.
    unsafe fn new(header: NonNull<RingHeader>, data: NonNull<u8>) -> Self {
        // SAFETY: `header` points to a live, initialised header (the caller's contract).
        let capacity = unsafe { header.as_ref() }.capacity();
        assert!(is_valid_capacity(capacity), "a ring's header names a capacity of {capacity} bytes, not a power of two from 4 to 2^31");
        Self { header, data, capacity }
    }
    fn header(&self) -> &RingHeader {
        // SAFETY: `header` points to a live, initialised header for as long as the side lives
        // (`from_raw`'s `# Safety`); its atomics are its only fields written after creation.
        unsafe { self.header.as_ref() }
    }
    /// Returns the data byte position `at` names: the capacity is a power of two, so the mask is
    /// `at` modulo the capacity, unbroken across the wrap of the `u32`s.
    fn byte(&self, at: u32) -> usize {
        (at & (self.capacity - 1)) as usize
    }
    /// Copies `bytes` into the data at position `at` (wrapping round the end).
    ///
    /// # Safety
    ///
    /// `[at, at + bytes.len())` (mod capacity) is free space no consumer reads until `tail`
    /// passes it, and `bytes.len()` is at most the side's capacity.
    unsafe fn put(&self, at: u32, bytes: &[u8]) {
        let cap = self.capacity as usize;
        let start = self.byte(at);
        let first = bytes.len().min(cap - start);
        let (a, b) = bytes.split_at(first);
        // SAFETY: `start < cap` and `start + first <= cap`, inside the data, whose `cap` bytes the
        // side was made over (`from_raw`'s `# Safety`); the range is free space only this
        // producer writes (this fn's `# Safety`), and `bytes` is a separate allocation.
        unsafe { ptr::copy_nonoverlapping(a.as_ptr(), self.data.as_ptr().wrapping_add(start), a.len()) };
        // SAFETY: the wrapped part starts at the data's first byte; `b.len() <= start` since the
        // whole is at most the capacity; free space as above.
        unsafe { ptr::copy_nonoverlapping(b.as_ptr(), self.data.as_ptr(), b.len()) };
    }
    /// Copies `out.len()` bytes from the data at position `at` (wrapping round the end).
    ///
    /// # Safety
    ///
    /// `[at, at + out.len())` (mod capacity) lies below a `tail` loaded with `Acquire`, and
    /// `out.len()` is at most the side's capacity.
    unsafe fn get(&self, at: u32, out: &mut [u8]) {
        let cap = self.capacity as usize;
        let start = self.byte(at);
        let first = out.len().min(cap - start);
        let (a, b) = out.split_at_mut(first);
        // SAFETY: inside the data; published bytes no producer writes again until `head` passes
        // them (this fn's `# Safety`), and `out` is a separate allocation.
        unsafe { ptr::copy_nonoverlapping(self.data.as_ptr().wrapping_add(start), a.as_mut_ptr(), a.len()) };
        // SAFETY: the wrapped part, from the data's first byte; as above.
        unsafe { ptr::copy_nonoverlapping(self.data.as_ptr(), b.as_mut_ptr(), b.len()) };
    }
}

/// Returns a record's length in the ring: its prefix, its bytes, padded to 4.
fn footprint(len: usize) -> usize {
    (PREFIX as usize + len).next_multiple_of(PREFIX as usize)
}

impl Producer {
    /// Returns the producer of the ring whose header is at `header`, its data at `data`, made
    /// with the capacity the header names now.
    ///
    /// # Safety
    ///
    /// `header` points to an initialised [`RingHeader`], and `data` to as many bytes as the
    /// capacity it names when this is called, both valid for as long as the producer lives; no
    /// other producer of this ring exists in any process. That capacity must be a power of two
    /// from 4 to 2^31, which this call checks: positions are `u32`s that wrap at 2^32, so
    /// `position % capacity` names the same byte on both sides of the wrap only for a power of
    /// two, and `tail - head` is the unread length only for a capacity at most 2^31. The producer
    /// never reads the capacity again, so a peer that rewrites it later cannot move an index
    /// outside the data.
    ///
    /// # Panics
    ///
    /// When the header's capacity is not a power of two from 4 to 2^31.
    pub unsafe fn from_raw(header: NonNull<RingHeader>, data: NonNull<u8>) -> Self {
        // SAFETY: the caller's contract, passed on.
        let region = unsafe { Region::new(header, data) };
        Self { region }
    }
    /// Writes one whole record, then publishes it.
    ///
    /// # Errors
    ///
    /// [`RingFull::TooLong`] when the record could never fit; [`RingFull::NoRoom`] when the
    /// unread records leave too little room now (wait on `head`, expecting the value it names).
    pub fn push(&self, record: &[u8]) -> Result<(), RingFull> {
        let h = self.region.header();
        let cap = self.region.capacity;
        let need = footprint(record.len());
        let len = u32::try_from(record.len()).map_err(|_| RingFull::TooLong { len: need, capacity: cap })?;
        if need > cap as usize {
            return Err(RingFull::TooLong { len: need, capacity: cap });
        }
        let head = h.head.load(Ordering::Acquire);
        let tail = h.tail.load(Ordering::Relaxed);
        let free = cap.saturating_sub(tail.wrapping_sub(head)) as usize;
        if free < need {
            return Err(RingFull::NoRoom { head });
        }
        // SAFETY: `need` bytes from `tail` are free (checked just above against a `head` loaded
        // with `Acquire`, so the consumer finished reading them), and `need <= cap`, the side's
        // own capacity, whatever `head` and `tail` hold.
        unsafe { self.region.put(tail, &len.to_le_bytes()) };
        // SAFETY: as above: inside the same free run, after the prefix.
        unsafe { self.region.put(tail.wrapping_add(PREFIX), record) };
        // The padding is never read: the next record starts past it.
        let next = tail.wrapping_add(u32::try_from(need).unwrap_or(cap));
        h.tail.store(next, Ordering::Release);
        Ok(())
    }
    /// Returns the consumer's position word, which a producer short of room waits on.
    pub fn head(&self) -> &AtomicU32 {
        self.region.header().head()
    }
}

impl Consumer {
    /// Returns the consumer of the ring whose header is at `header`, its data at `data`, made
    /// with the capacity the header names now.
    ///
    /// # Safety
    ///
    /// As [`Producer::from_raw`]'s, with no other consumer of this ring in any process.
    ///
    /// # Panics
    ///
    /// As [`Producer::from_raw`].
    pub unsafe fn from_raw(header: NonNull<RingHeader>, data: NonNull<u8>) -> Self {
        // SAFETY: the caller's contract, passed on.
        let region = unsafe { Region::new(header, data) };
        Self { region }
    }
    /// Reads every whole record published so far, oldest first, handing each to `each`.
    /// Returns how many it read; a malformed length or `tail` (a producer writing past its own
    /// rules) ends the drain with everything after it left unread.
    pub fn drain(&self, mut each: impl FnMut(&[u8])) -> usize {
        let h = self.region.header();
        let cap = self.region.capacity;
        let tail = h.tail.load(Ordering::Acquire);
        let mut head = h.head.load(Ordering::Relaxed);
        let mut n = 0;
        // More unread bytes than the ring holds is a corrupt `tail`: reading on would go round the
        // data for up to 2^30 records.
        if tail.wrapping_sub(head) > cap {
            return n;
        }
        let mut buf = Vec::new();
        while tail.wrapping_sub(head) >= PREFIX {
            let mut prefix = [0; PREFIX as usize];
            // SAFETY: the prefix lies below `tail` (checked), loaded with `Acquire`; 4 <= cap.
            unsafe { self.region.get(head, &mut prefix) };
            let len = u32::from_le_bytes(prefix) as usize;
            let need = footprint(len);
            if need > tail.wrapping_sub(head) as usize || need > cap as usize {
                break;
            }
            buf.resize(len, 0);
            // SAFETY: the record lies below `tail` (`need` checked just above), and `len < cap`.
            unsafe { self.region.get(head.wrapping_add(PREFIX), &mut buf) };
            each(&buf);
            head = head.wrapping_add(u32::try_from(need).unwrap_or(cap));
            h.head.store(head, Ordering::Release);
            n += 1;
        }
        n
    }
}
