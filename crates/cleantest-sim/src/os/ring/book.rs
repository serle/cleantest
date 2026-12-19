//! The simulated ring's books: where each slot is, its pools, its fixed-file table and its table
//! of the caller's registered ranges. Plain owned state: the ring's caller holds it by `&mut`.

use core::fmt;
use std::{
    boxed::Box,
    collections::VecDeque,
    io,
    os::fd::{AsFd as _, BorrowedFd, OwnedFd},
    vec,
    vec::Vec,
};

use crate::os::WeakKernel;

use super::nvme::NvmeDevice;

/// Why the books refused a claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Refusal {
    /// The slot is not lent at the claim's generation.
    #[error("the slot is not lent at this claim's generation")]
    StaleSlot,
    /// The fixed file was given up since the claim was made.
    #[error("the fixed file was given up: its entry is not open at this claim's generation")]
    StaleFile,
    /// The registered range was given back since the claim was made.
    #[error("the registered range was given back: its entry is not registered at this claim's generation")]
    StaleBuffer,
    /// One slot named twice in one chain.
    #[error("a chain names one slot twice")]
    RepeatedSlot,
    /// An offset or a length past the slot's end.
    #[error("past the slot's end")]
    PastEnd,
}

/// The `InvalidInput` of a refused claim.
pub(crate) fn refused(why: Refusal) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, why)
}

/// Where a slot is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// In the send pool.
    Send,
    /// In receive pool `0`, for the kernel to pick.
    Pool(u16),
    /// Lent to the program as a claim.
    Lent,
    /// Named by an operation in flight.
    Kernel,
    /// Completed, lent to a completion not yet dropped.
    Done,
}

/// One slot.
#[derive(Debug)]
pub(crate) struct SlotBook {
    pub(crate) place: Place,
    pub(crate) generation: u32,
    /// The receive pool it last left.
    pub(crate) home: Option<u16>,
    /// The bytes the program set or the kernel received.
    pub(crate) len: usize,
    pub(crate) bytes: Box<[u8]>,
}

/// A receive pool: the slots it holds, and how many it should.
#[derive(Debug, Default)]
pub(crate) struct PoolBook {
    pub(crate) free: VecDeque<u32>,
    pub(crate) size: u32,
}

/// The ring's own duplicate of a descriptor the program registered: what it names lives while the
/// ring keeps it, and ends with it when the program has closed its own.
pub(crate) struct KeptFile {
    fd: Option<OwnedFd>,
    kernel: WeakKernel,
}

impl KeptFile {
    pub(crate) fn new(kernel: &WeakKernel, fd: OwnedFd) -> Self {
        if let Some(kernel) = kernel.upgrade() {
            kernel.objects().shared(fd.as_fd());
        }
        Self { fd: Some(fd), kernel: kernel.clone() }
    }

    /// Of a descriptor the ring made itself, an accepted socket's: the table's alone.
    pub(crate) fn taken(kernel: &WeakKernel, fd: OwnedFd) -> Self {
        Self { fd: Some(fd), kernel: kernel.clone() }
    }

    pub(crate) fn as_fd(&self) -> Option<BorrowedFd<'_>> {
        self.fd.as_ref().map(OwnedFd::as_fd)
    }
}

impl fmt::Debug for KeptFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("KeptFile").field(&self.fd).finish()
    }
}

impl Drop for KeptFile {
    fn drop(&mut self) {
        if let (Some(kernel), Some(fd)) = (self.kernel.upgrade(), self.fd.take()) {
            drop(kernel.let_go(fd));
        }
    }
}

/// One fixed-file entry.
#[derive(Debug, Default)]
pub(crate) struct FileBook {
    /// The ring's duplicate of the registered descriptor; `None` when empty.
    pub(crate) fd: Option<KeptFile>,
    pub(crate) generation: u32,
    /// Given up, waiting for the operations naming it.
    pub(crate) closing: bool,
    /// Operations pushed naming it and not yet reaped.
    pub(crate) naming: u32,
    /// The NVMe namespace it is the generic device of.
    pub(crate) nvme: Option<NvmeDevice>,
}

/// One entry of the caller's registered ranges.
#[derive(Debug, Default)]
pub(crate) struct BufBook {
    pub(crate) generation: u32,
    /// The range, while registered.
    pub(crate) range: Option<(usize, usize)>,
    /// Given back, its release not yet reaped.
    pub(crate) unpinning: bool,
    /// Fixed operations naming it, pushed and not reaped.
    pub(crate) fixed_out: u32,
}

/// The ring's books.
#[derive(Debug)]
pub(crate) struct Books {
    pub(crate) slots: Vec<SlotBook>,
    pub(crate) send: VecDeque<u32>,
    pub(crate) pools: Vec<PoolBook>,
    pub(crate) slot_len: usize,
    pub(crate) files: Vec<FileBook>,
    /// The entries the program registers into; the rest are for accepted sockets.
    pub(crate) ring_files: u32,
    pub(crate) buffers: Vec<BufBook>,
    /// Releases reaped and not yet drained, as `(index, generation)`.
    pub(crate) released: Vec<(u32, u32)>,
}

impl Books {
    /// Books of `send` send slots, a first receive pool of `recv`, `files` entries for the
    /// program and as many for the kernel, `buffers` caller entries, each slot `slot_len` bytes.
    pub(crate) fn new(send: u32, recv: u32, slot_len: usize, files: u32, buffers: u32) -> Self {
        let mut b = Self {
            slots: Vec::new(),
            send: VecDeque::new(),
            pools: Vec::new(),
            slot_len,
            files: (0..files.saturating_mul(2)).map(|_| FileBook::default()).collect(),
            ring_files: files,
            buffers: (0..buffers).map(|_| BufBook::default()).collect(),
            released: Vec::new(),
        };
        for _ in 0..send {
            let i = b.add_slot(Place::Send);
            b.send.push_back(i);
        }
        b.add_pool(recv);
        b
    }

    fn add_slot(&mut self, place: Place) -> u32 {
        let i = u32::try_from(self.slots.len()).unwrap_or(u32::MAX);
        self.slots.push(SlotBook {
            place,
            generation: 0,
            home: None,
            len: 0,
            bytes: vec![0; self.slot_len].into_boxed_slice(),
        });
        i
    }

    /// Adds a receive pool of `n` new slots; returns its group.
    pub(crate) fn add_pool(&mut self, n: u32) -> u16 {
        let g = u16::try_from(self.pools.len()).unwrap_or(u16::MAX);
        let mut pool = PoolBook { free: VecDeque::new(), size: n };
        for _ in 0..n {
            let i = self.add_slot(Place::Pool(g));
            pool.free.push_back(i);
        }
        self.pools.push(pool);
        g
    }

    /// Lends a send slot: its index and generation; `None` when every one is out.
    pub(crate) fn lend(&mut self) -> Option<(u32, u32)> {
        let i = self.send.pop_front()?;
        Some((i, self.relend(i)))
    }

    /// Moves slot `i` to the program as a new lend, and returns its generation.
    fn relend(&mut self, i: u32) -> u32 {
        let s = &mut self.slots[i as usize];
        s.place = Place::Lent;
        s.generation = s.generation.wrapping_add(1);
        s.generation
    }

    /// Takes done slot `i` to the program as a claim, its bytes kept.
    pub(crate) fn take(&mut self, i: u32) -> u32 {
        self.relend(i)
    }

    /// Checks that slot `i` is lent at `generation`.
    pub(crate) fn check_lent(&self, i: u32, generation: u32) -> Result<(), Refusal> {
        match self.slots.get(i as usize) {
            Some(s) if s.place == Place::Lent && s.generation == generation => Ok(()),
            _ => Err(Refusal::StaleSlot),
        }
    }

    /// Returns slot `i`, done or given back, to a pool: the receive pool it last left if short,
    /// else the first receive pool if short, else the send pool.
    pub(crate) fn home(&mut self, i: u32) {
        let short = |p: &PoolBook| u32::try_from(p.free.len()).unwrap_or(u32::MAX) < p.size;
        let last = self.slots[i as usize].home;
        let to = last
            .filter(|g| self.pools.get(usize::from(*g)).is_some_and(short))
            .or_else(|| self.pools.first().filter(|p| short(p)).map(|_| 0));
        let s = &mut self.slots[i as usize];
        s.len = 0;
        if let Some(g) = to {
            s.place = Place::Pool(g);
            self.pools[usize::from(g)].free.push_back(i);
        } else {
            s.place = Place::Send;
            self.send.push_back(i);
        }
    }

    /// Picks a slot of receive pool `group` for a message: done, lent to its completion.
    pub(crate) fn pick(&mut self, group: u16) -> Option<u32> {
        let i = self.pools.get_mut(usize::from(group))?.free.pop_front()?;
        let s = &mut self.slots[i as usize];
        s.place = Place::Done;
        s.home = Some(group);
        Some(i)
    }

    /// Slots lent to the program.
    pub(crate) fn lent(&self) -> u32 {
        u32::try_from(self.slots.iter().filter(|s| s.place == Place::Lent).count()).unwrap_or(u32::MAX)
    }

    /// Checks fixed file `i` is open at `generation`.
    pub(crate) fn check_file(&self, i: u32, generation: u32) -> Result<(), Refusal> {
        match self.files.get(i as usize) {
            Some(f) if f.fd.is_some() && !f.closing && f.generation == generation => Ok(()),
            _ => Err(Refusal::StaleFile),
        }
    }

    /// Registers `fd` in the first empty program entry: its index and generation; `None` when
    /// every entry is taken.
    pub(crate) fn register(&mut self, fd: KeptFile, nvme: Option<NvmeDevice>) -> Option<(u32, u32)> {
        let n = self.ring_files as usize;
        Self::fill(self.files.iter_mut().enumerate().take(n), fd, nvme)
    }

    /// Enters an accepted socket in the first empty entry of the accept range: its index and
    /// generation; `None`, the connection closed, when every one is taken.
    pub(crate) fn accepted(&mut self, fd: KeptFile) -> Option<(u32, u32)> {
        let n = self.ring_files as usize;
        Self::fill(self.files.iter_mut().enumerate().skip(n), fd, None)
    }

    /// Closes the accepted socket of entry `i`, whose claim the program never took.
    pub(crate) fn refused_connection(&mut self, i: u32, generation: u32) {
        if self.check_file(i, generation).is_ok() {
            self.files[i as usize].fd = None;
        }
    }

    fn fill<'a>(mut entries: impl Iterator<Item = (usize, &'a mut FileBook)>, fd: KeptFile, nvme: Option<NvmeDevice>) -> Option<(u32, u32)> {
        let (i, f) = entries.find(|(_, f)| f.fd.is_none() && !f.closing)?;
        f.fd = Some(fd);
        f.generation = f.generation.wrapping_add(1);
        f.nvme = nvme;
        Some((u32::try_from(i).unwrap_or(u32::MAX), f.generation))
    }

    /// An operation naming entry `i` was reaped: empties a closing entry named no more.
    pub(crate) fn unname(&mut self, i: u32) {
        if let Some(f) = self.files.get_mut(i as usize) {
            f.naming = f.naming.saturating_sub(1);
            if f.closing && f.naming == 0 {
                f.closing = false;
                f.fd = None;
                f.nvme = None;
            }
        }
    }

    /// Entries closing.
    pub(crate) fn closing(&self) -> u32 {
        u32::try_from(self.files.iter().filter(|f| f.closing).count()).unwrap_or(u32::MAX)
    }

    /// Checks buffer entry `i` is registered at `generation`: its range.
    pub(crate) fn check_buffer(&self, i: u32, generation: u32) -> Result<(usize, usize), Refusal> {
        match self.buffers.get(i as usize) {
            Some(b) if b.generation == generation && !b.unpinning => b.range.ok_or(Refusal::StaleBuffer),
            _ => Err(Refusal::StaleBuffer),
        }
    }
}
