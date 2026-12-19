//! The zero-copy receive calls: a card's receive queue registered with an area of the program's
//! or a dma-buf, the pieces a receive lends of it, and the refill that gives each back.

use core::{ptr, slice};
use std::{io, os::fd::BorrowedFd, sync::Arc, vec::Vec};

use cleantest_machine::Cap;
use worldports::{HandBackError, Timestamp, ZcrxBuf, ZcrxConfig, ZcrxQueue};

use super::{
    core::{PAGE, RingCore},
    op::{Answer, Done, Op},
};
use crate::os::DmaBufObject;

/// The most entries a refill ring has (`IO_RQ_MAX_ENTRIES`).
const MAX_REFILL: u32 = 32_768;

/// One registered queue of a ring.
#[derive(Debug)]
pub(crate) struct ZcrxRing {
    /// The network's binding of the area to the queue.
    pub(crate) binding: u32,
    /// The area's address and length, when the host has a view of it.
    area: Option<(usize, usize)>,
    entries: usize,
    /// The pages given back that the kernel has not read yet.
    pub(super) refill: Vec<u64>,
}

fn invalid(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, why)
}

impl RingCore {
    /// Registers a receive queue over `area`: a program's memory, its address and length, or a
    /// dma-buf.
    pub(crate) fn zcrx_register(&mut self, cfg: &ZcrxConfig, area: Result<(usize, usize), Option<Arc<DmaBufObject>>>) -> io::Result<ZcrxQueue> {
        self.live()?;
        if cfg.refill_entries == 0 || cfg.refill_entries > MAX_REFILL {
            return Err(invalid("a refill ring holds 1 to 32,768 entries"));
        }
        let memory = area.as_ref().ok().copied();
        if memory.is_some_and(|(at, len)| len == 0 || !len.is_multiple_of(PAGE) || !at.is_multiple_of(PAGE)) {
            return Err(invalid("a zero-copy receive area is whole pages"));
        }
        let (Some(kernel), Some(process)) = (self.kernel(), self.world.upgrade()) else {
            return Err(io::Error::from_raw_os_error(libc::EBADF));
        };
        if !process.machine.host.lock().machine.caps().has(Cap::NET_ADMIN) {
            return Err(io::Error::from_raw_os_error(libc::EPERM));
        }
        // The card before the memory, as the kernel looks at them.
        if !kernel.network().splits_headers(cfg.ifindex, cfg.rxq)? {
            return Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP));
        }
        let area = match area {
            Ok(memory) => Ok(memory),
            Err(buf) => Err(buf.ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?),
        };
        let charge = memory.map_or(0, |(_, len)| len as u64);
        self.charge(charge)?;
        let bound = kernel.network().zcrx_bind(cfg.ifindex, cfg.rxq, area);
        let binding = match bound {
            Ok(binding) => binding,
            Err(e) => {
                self.uncharge(charge);
                return Err(e);
            }
        };
        let id = u32::try_from(self.zcrx.len()).unwrap_or(u32::MAX);
        self.zcrx.push(ZcrxRing {
            binding,
            area: memory,
            entries: cfg.refill_entries.next_power_of_two() as usize,
            refill: Vec::new(),
        });
        Ok(self.identity.zcrx_queue(id))
    }

    /// The place of the registered queue `queue` names.
    pub(super) fn zcrx_queue(&self, queue: &ZcrxQueue) -> io::Result<u32> {
        let id = self.identity.read_zcrx_queue(queue)?;
        if (id as usize) < self.zcrx.len() {
            Ok(id)
        } else {
            Err(invalid("no zero-copy receive queue of this ring has that id"))
        }
    }

    /// A zero-copy receive's execution: a completion per piece, the last one at the stream's
    /// end or with an error; `false` while the socket has nothing, or its card no page.
    pub(super) fn receives_pieces(&mut self, op: &Op, fd: BorrowedFd<'_>, queue: u32, due: Timestamp) -> bool {
        let Some(kernel) = self.kernel() else { return true };
        loop {
            let room = self.cq_cap().saturating_sub(self.cq.len());
            let z = &mut self.zcrx[queue as usize];
            let read = kernel.zcrx_read(fd, z.binding, &mut z.refill, room);
            match read {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return false,
                Ok(pieces) if pieces.is_empty() => {
                    // The stream's end fails a chain, as the kernel's `req_set_fail` has it.
                    self.finish(op, Answer::Bytes(0), due, None, true);
                    return true;
                }
                Err(e) => {
                    self.finish(op, Answer::of(Err(e)), due, None, true);
                    return true;
                }
                Ok(pieces) => {
                    for (offset, len) in pieces {
                        let seq = self.next_seq();
                        let mut d = Done::of(op, Answer::Bytes(len as usize), due, seq);
                        d.zcrx = Some((queue, offset, len));
                        d.more = true;
                        self.journal_op(op, d.answer);
                        self.post(op, d, false);
                    }
                }
            }
        }
    }

    /// Gives the piece at `offset` of `queue`'s area back: `false` with the refill ring full.
    pub(super) fn zcrx_give_back(&mut self, queue: u32, offset: u64) -> bool {
        let Some(z) = self.zcrx.get_mut(queue as usize).filter(|z| z.refill.len() < z.entries) else {
            return false;
        };
        z.refill.push(offset / PAGE as u64);
        true
    }

    /// Gives a lent buffer back to its queue, for the card to read at the next receive of the queue's own flow.
    pub(crate) fn zcrx_refill(&mut self, buf: ZcrxBuf) -> Result<(), HandBackError<ZcrxBuf>> {
        let read = self.live().and_then(|()| self.identity.read_zcrx_buf(&buf));
        let (queue, offset, _) = match read {
            Ok(read) => read,
            Err(error) => return Err(HandBackError { error, value: buf }),
        };
        if self.zcrx_give_back(queue, offset) {
            return Ok(());
        }
        Err(HandBackError {
            error: io::Error::new(io::ErrorKind::WouldBlock, "the refill ring is full"),
            value: buf,
        })
    }

    /// The bytes of a lent buffer.
    pub(crate) fn zcrx_bytes<'r>(&'r self, buf: &'r ZcrxBuf) -> io::Result<&'r [u8]> {
        self.live()?;
        let (queue, offset, len) = self.identity.read_zcrx_buf(buf)?;
        self.zcrx_piece(queue, offset, len)
    }

    /// The `len` bytes at `offset` of `queue`'s area, a piece lent to the caller.
    pub(super) fn zcrx_piece(&self, queue: u32, offset: u64, len: u32) -> io::Result<&[u8]> {
        let z = self.zcrx.get(queue as usize).ok_or_else(|| invalid("no zero-copy receive queue of this ring lent the buffer"))?;
        let (addr, area) = z.area.ok_or_else(|| invalid("a dma-buf area has no host view"))?;
        let at = usize::try_from(offset).ok().filter(|at| at.checked_add(len as usize).is_some_and(|end| end <= area));
        let at = at.ok_or_else(|| invalid("a buffer past its area"))?;
        // SAFETY: the bytes lie inside the area (checked above), which stays mapped while the
        // ring lives (`Os::ring_zcrx_register`'s contract); the piece is lent, its page out of the
        // binding's free ones, so no receive writes it while the borrow of the ring lives.
        Ok(unsafe { slice::from_raw_parts(ptr::with_exposed_provenance(addr + at), len as usize) })
    }
}
