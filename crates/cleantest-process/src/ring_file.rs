//! A ring's mapped file and the one side of it a process holds: the test process makes the file
//! and drains it, and the process it started maps it and writes its records.

use core::{cell::UnsafeCell, ptr::NonNull, time::Duration};
use std::{
    fs::File,
    io,
    os::fd::BorrowedFd,
    path::Path,
    sync::{Mutex, PoisonError},
};

use crate::{
    kernel as raw,
    mapped::MappedBlock,
    ring::{Consumer, Producer, RingFull, RingHeader},
};

/// A ring's data bytes: room for a child's journal lines between two drains.
const RING_BYTES: u32 = 1 << 20;

/// A ring's file: its header, then its data.
#[repr(C)]
pub struct RingRegion {
    header: RingHeader,
    data: UnsafeCell<[u8; RING_BYTES as usize]>,
}

// SAFETY: the data is touched only through the ring's protocol (the producer writes free space
// only, the consumer reads only published bytes), and the header only through its atomics.
unsafe impl Sync for RingRegion {}

/// A ring's mapped file and the one side of it this process holds.
pub struct RingFile<S> {
    side: Mutex<S>,
    /// Keeps the mapping the side points into alive; dropped after `side`.
    _map: MappedBlock<RingRegion>,
}

impl RingFile<Consumer> {
    /// Makes the ring file `path`, empty, and holds its consumer.
    pub fn create(path: &Path) -> io::Result<Self> {
        // SAFETY: `RingRegion` is `#[repr(C)]` atomics and bytes, valid for any bits and all zero;
        // its header is touched through atomics and its data through the ring's protocol only.
        let map = unsafe { MappedBlock::<RingRegion>::create_zeroed(path) }?;
        map.header.init(RING_BYTES);
        let (h, d) = parts(&map);
        // SAFETY: `h` and `d` point into `map`, which `_map` keeps alive as long as the consumer;
        // the capacity is a power of two from 4 to 2^31; the test process is the ring's only consumer.
        let side = unsafe { Consumer::from_raw(h, d) };
        Ok(Self { side: Mutex::new(side), _map: map })
    }
    /// Makes an anonymous ring (a memfd), empty, and holds its consumer; the file goes to the
    /// process that will produce into it ([`RingFile::join_fd`]).
    pub fn create_anon() -> io::Result<(Self, File)> {
        // SAFETY: as in `create`.
        let (map, file) = unsafe { MappedBlock::<RingRegion>::create_zeroed_anon(c"cleantest-ring") }?;
        map.header.init(RING_BYTES);
        let (h, d) = parts(&map);
        // SAFETY: as in `create`.
        let side = unsafe { Consumer::from_raw(h, d) };
        Ok((Self { side: Mutex::new(side), _map: map }, file))
    }
    /// Reads every whole record published so far.
    pub fn drain(&self, each: impl FnMut(&[u8])) -> usize {
        self.side.lock().unwrap_or_else(PoisonError::into_inner).drain(each)
    }
}

impl RingFile<Producer> {
    /// Maps the ring file `path`, made by the test process, and holds its producer.
    pub fn join(path: &Path) -> io::Result<Self> {
        // SAFETY: as in `create`; the capacity is checked below before the producer is made.
        let map = unsafe { MappedBlock::<RingRegion>::join(path) }?;
        Self::produce(map)
    }
    /// Maps the ring file `fd`, made by the test process's [`RingFile::create_anon`], and holds
    /// its producer.
    pub fn join_fd(fd: BorrowedFd<'_>) -> io::Result<Self> {
        // SAFETY: as in `create`; the capacity is checked before the producer is made.
        let map = unsafe { MappedBlock::<RingRegion>::join_fd(fd) }?;
        Self::produce(map)
    }
    /// Holds the producer of the mapped ring `map`, once its capacity is checked.
    fn produce(map: MappedBlock<RingRegion>) -> io::Result<Self> {
        if map.header.capacity() != RING_BYTES {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let (h, d) = parts(&map);
        // SAFETY: as in `create`; this child is the ring's only producer (its own ring).
        let side = unsafe { Producer::from_raw(h, d) };
        Ok(Self { side: Mutex::new(side), _map: map })
    }
    /// Writes one record, as [`push`](Self::push) does, if no other thread of this process is
    /// writing: a panic raised while this thread writes, or while a thread the fork copied held
    /// the writer, sends nothing rather than wait on a lock that is never released.
    pub fn try_push(&self, record: &[u8]) -> bool {
        let Ok(p) = self.side.try_lock() else { return false };
        loop {
            match p.push(record) {
                Err(RingFull::NoRoom { head }) => {
                    let _ = raw::futex_wait(p.head(), head, Some(WAIT));
                }
                r => return r.is_ok(),
            }
        }
    }
    /// Writes one record if no other thread of this process is writing and the ring has room now,
    /// without waiting: a lock-free `try_lock`, atomics and a copy, so a signal handler may call
    /// it.
    pub fn push_now(&self, record: &[u8]) -> bool {
        self.side.try_lock().is_ok_and(|p| p.push(record).is_ok())
    }
    /// Writes one record, waiting while the ring is full for the test process to drain it.
    pub fn push(&self, record: &[u8]) -> Result<(), RingFull> {
        let p = self.side.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            match p.push(record) {
                Err(RingFull::NoRoom { head }) => {
                    // The wait expects the head the full check read: a drain since then returns at
                    // once.
                    let _ = raw::futex_wait(p.head(), head, Some(WAIT));
                }
                r => return r,
            }
        }
    }
}

/// How long a producer short of room waits before it checks again.
const WAIT: Duration = Duration::from_millis(100);

/// The header and data pointers of a mapped ring.
fn parts(map: &MappedBlock<RingRegion>) -> (NonNull<RingHeader>, NonNull<u8>) {
    let r: &RingRegion = map;
    (NonNull::from(&r.header), NonNull::new(r.data.get().cast()).unwrap_or(NonNull::dangling()))
}
