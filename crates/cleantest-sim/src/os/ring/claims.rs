//! The ring's claims: fixed files registered and given up, slots lent, filled and given back,
//! receive pools, and the caller's registered ranges with their releases.

use core::{ptr::NonNull, time::Duration};
use std::{format, io, os::fd::BorrowedFd, vec::Vec};

use worldports::{BufferIndex, BufferRelease, FixedFile, Group, HandBackError, RingIssuer, Slot, Timestamp};

use super::{
    book::{KeptFile, Place, Refusal, refused},
    core::{MAX_LEN, MAX_SLOTS, RingCore},
    nvme::NvmeDevice,
    op::{Link, Op, Owner, Work},
    time::Class,
};
use cleantest_process::kernel as raw;

/// The answer of a claim refused, handing it back.
fn back<T>(error: io::Error, value: T) -> HandBackError<T> {
    HandBackError { error, value }
}

impl RingCore {
    /// `ring_register`: a duplicate of `fd` in the first empty entry.
    pub(crate) fn register<I: RingIssuer>(&mut self, fd: BorrowedFd<'_>, nvme: Option<NvmeDevice>) -> io::Result<FixedFile<I>> {
        self.live()?;
        let dup = KeptFile::new(&self.kernel, raw::dup_cloexec(fd)?);
        let Some((i, generation)) = self.books.register(dup, nvme) else {
            return Err(io::Error::from_raw_os_error(libc::ENFILE));
        };
        let rdev = nvme.map(|d| d.rdev());
        self.journal("ring_register", || format!("entry {i}"));
        Ok(self.identity.fixed_file(i, generation, rdev))
    }

    /// `ring_unregister`: empties the entry, or marks it closing and cancels what names it.
    pub(crate) fn unregister<I: RingIssuer>(&mut self, file: FixedFile<I>) -> Result<(), HandBackError<FixedFile<I>>> {
        if let Err(e) = self.live() {
            return Err(back(e, file));
        }
        let checked = self
            .identity
            .read_fixed_file(&file)
            .and_then(|(i, generation, _)| self.books.check_file(i, generation).map(|()| i).map_err(refused));
        let i = match checked {
            Ok(i) => i,
            Err(e) => return Err(back(e, file)),
        };
        let _ = self.identity.retire_fixed_file(file);
        let entry = &mut self.books.files[i as usize];
        if entry.naming == 0 {
            entry.fd = None;
            entry.nvme = None;
            self.journal("ring_unregister", || format!("entry {i}"));
            return Ok(());
        }
        entry.closing = true;
        let naming = entry.naming;
        self.journal("ring_unregister", || format!("entry {i}, closing: {naming} operations name it"));
        // The ring's own cancel of the entry, submitted at once and due at once: no draw.
        let now = self.now();
        let seq = self.next_seq();
        let mut op = Op {
            owner: Owner::Close,
            work: Work::CancelFile { index: i },
            class: Class::Nop,
            file: None,
            slot: None,
            fixed: None,
            multishot: false,
            chain: 0,
            link: Link::Free,
            armed: false,
            exec_at: Timestamp::ZERO,
            latency: Duration::ZERO,
            looked: None,
            seen: None,
            covered: Vec::new(),
            seq,
        };
        self.arm(&mut op, now);
        self.flight.push(op);
        self.settle();
        Ok(())
    }

    /// `ring_new_recv_group`.
    pub(crate) fn new_group(&mut self, slots: u32) -> io::Result<Group> {
        self.live()?;
        let used = u32::try_from(self.books.slots.len())
            .unwrap_or(u32::MAX)
            .saturating_add(u32::try_from(self.books.buffers.len()).unwrap_or(u32::MAX));
        if slots == 0 || used.saturating_add(slots) > MAX_SLOTS || self.books.pools.len() >= usize::from(u16::MAX) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a receive pool has at least one slot, and a ring at most 16,384 slots"));
        }
        self.charge(u64::from(slots) * self.books.slot_len as u64)?;
        let g = self.books.add_pool(slots);
        Ok(self.identity.group(g))
    }

    /// The index of `slot`, checked: this ring's, lent at its generation.
    pub(crate) fn lent<I: RingIssuer>(&self, slot: &Slot<I>) -> io::Result<u32> {
        let (i, generation) = self.identity.read_slot(slot)?;
        self.books.check_lent(i, generation).map_err(refused)?;
        Ok(i)
    }

    /// `ring_fill_at` (and `ring_fill`, at 0 setting the length): the bytes copied.
    pub(crate) fn fill<I: RingIssuer>(&mut self, slot: &Slot<I>, at: usize, bytes: &[u8], extend: bool) -> io::Result<usize> {
        self.live()?;
        let i = self.lent(slot)?;
        let s = &mut self.books.slots[i as usize];
        if at > s.bytes.len() {
            return Err(refused(Refusal::PastEnd));
        }
        let n = bytes.len().min(s.bytes.len() - at);
        s.bytes[at..at + n].copy_from_slice(&bytes[..n]);
        let end = at + n;
        s.len = if extend { end.max(s.len) } else { end };
        Ok(n)
    }

    /// `ring_set_len`.
    pub(crate) fn set_len<I: RingIssuer>(&mut self, slot: &Slot<I>, len: usize) -> io::Result<()> {
        self.live()?;
        let i = self.lent(slot)?;
        let s = &mut self.books.slots[i as usize];
        if len > s.bytes.len() {
            return Err(refused(Refusal::PastEnd));
        }
        s.len = len;
        Ok(())
    }

    /// `ring_slot_bytes_mut`.
    pub(crate) fn bytes_mut<I: RingIssuer>(&mut self, slot: &Slot<I>) -> io::Result<&mut [u8]> {
        self.live()?;
        let i = self.lent(slot)?;
        Ok(&mut self.books.slots[i as usize].bytes)
    }

    /// `ring_give_back`.
    pub(crate) fn give_back<I: RingIssuer>(&mut self, slot: Slot<I>) -> Result<(), HandBackError<Slot<I>>> {
        match self.live().and_then(|()| self.lent(&slot)) {
            Ok(i) => {
                let _ = self.identity.retire_slot(slot);
                self.books.home(i);
                Ok(())
            }
            Err(e) => Err(back(e, slot)),
        }
    }

    /// `ring_register_buffer`: the range in the first empty caller entry.
    ///
    /// # Safety
    ///
    /// As `Os::ring_register_buffer`: `[addr, addr + len)` stays mapped until the entry's release
    /// is reaped or the ring is dropped, and no reference reaches it while a fixed operation on
    /// it is out.
    pub(crate) unsafe fn register_buffer(&mut self, addr: NonNull<u8>, len: usize) -> io::Result<BufferIndex> {
        self.live()?;
        if len == 0 || len > MAX_LEN {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a registered range is 1 byte to 1 GiB"));
        }
        let Some(i) = self.books.buffers.iter().position(|b| b.range.is_none() && !b.unpinning) else {
            return Err(io::Error::from_raw_os_error(libc::ENFILE));
        };
        self.charge(len as u64)?;
        let b = &mut self.books.buffers[i];
        b.generation = b.generation.wrapping_add(1);
        // Exposed: a fixed operation turns the address back into a pointer.
        b.range = Some((addr.as_ptr().expose_provenance(), len));
        let (i, generation) = (u32::try_from(i).unwrap_or(u32::MAX), b.generation);
        self.journal("ring_register_buffer", || format!("entry {i}, {len} bytes"));
        Ok(self.identity.buffer(i, generation, addr.addr().get(), len))
    }

    /// `ring_unregister_buffer`: `ResourceBusy` while a fixed operation of the entry is out;
    /// else the release, which the ring's own completion, posted now, settles at its reap.
    pub(crate) fn unregister_buffer(&mut self, buffer: BufferIndex) -> Result<BufferRelease, HandBackError<BufferIndex>> {
        if let Err(e) = self.live() {
            return Err(back(e, buffer));
        }
        let checked = self.identity.read_buffer(&buffer).and_then(|(i, generation)| {
            self.books.check_buffer(i, generation).map_err(refused)?;
            Ok((i, generation))
        });
        let (i, generation) = match checked {
            Ok(v) => v,
            Err(e) => return Err(back(e, buffer)),
        };
        if self.books.buffers[i as usize].fixed_out > 0 {
            return Err(back(io::Error::new(io::ErrorKind::ResourceBusy, "a fixed operation of the entry is out"), buffer));
        }
        let _ = self.identity.retire_buffer(buffer);
        self.books.buffers[i as usize].unpinning = true;
        let seq = self.next_seq();
        let done = super::op::Done {
            owner: Owner::Release(i, generation),
            answer: super::op::Answer::Bytes(0),
            due: self.now(),
            seq,
            slot: None,
            shows: false,
            file: None,
            fixed: None,
            more: false,
            no_buffers: false,
            readiness: None,
            nvme: None,
            meta: None,
            accepted: None,
            zcrx: None,
        };
        self.cq.push(done);
        self.journal("ring_unregister_buffer", || format!("entry {i}"));
        Ok(self.identity.release(i, generation))
    }

    /// `ring_buffer_released`.
    pub(crate) fn buffer_released(&self, release: BufferRelease) -> io::Result<bool> {
        self.live()?;
        let (i, generation) = self.identity.read_release(&release)?;
        Ok(self.books.buffers.get(i as usize).is_none_or(|b| b.generation != generation || !b.unpinning))
    }

    /// `ring_released_buffers`.
    pub(crate) fn released_buffers(&mut self, out: &mut Vec<BufferRelease>) -> io::Result<usize> {
        self.live()?;
        let n = self.books.released.len();
        for (i, generation) in self.books.released.drain(..) {
            out.push(self.identity.release(i, generation));
        }
        Ok(n)
    }

    /// Whether slot `i` is with a completion: for a completion's drop.
    pub(crate) fn is_done(&self, i: u32) -> bool {
        self.books.slots.get(i as usize).is_some_and(|s| s.place == Place::Done)
    }
}
