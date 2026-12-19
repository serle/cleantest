//! A ring's zero-copy receive queues, the kernel's side: an area bound to a card's receive queue,
//! the pages of it the card may fill, and a flow's bytes landed in them.

use core::{ptr, time::Duration};
use std::{io, sync::Arc, vec::Vec};

use worldports::Timestamp;

use super::{
    State, What,
    devmem::{Area, Binding},
    errno,
    stream::{MOST_FRAGMENTS, PAGE},
};
use crate::{os::DmaBufObject, sched::run};

/// The longest the kernel takes to restart a queue once its ring is gone.
const RESTART: Duration = Duration::from_millis(2);

impl Binding {
    /// Writes `bytes` at `offset` of the area, as the card does.
    pub(super) fn write_at(&self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        match &self.area {
            Area::DmaBuf(buf) => buf.write_at(offset, bytes),
            Area::Memory(addr) => {
                let at = usize::try_from(offset).ok().and_then(|o| addr.checked_add(o)).ok_or_else(|| errno(libc::EFAULT))?;
                // SAFETY: the page at `offset` is one of the area's, in `free` until this write
                // took it, so nothing lends it; the area is mapped, and reached by no reference,
                // while the ring that registered it lives (`Os::ring_zcrx_register`'s contract),
                // which is the one that asks. `bytes` is at most the page.
                unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), ptr::with_exposed_provenance_mut(at), bytes.len()) };
                Ok(())
            }
        }
    }
}

impl State {
    /// `IORING_REGISTER_ZCRX_IFQ`: binds the program's `len` bytes at `addr`, or `buf`, to
    /// `queue`; the binding's id.
    pub(crate) fn zcrx_bind(&mut self, ifindex: u32, queue: u32, area: Result<(usize, usize), Arc<DmaBufObject>>) -> io::Result<u32> {
        if !self.splits_headers(ifindex, queue)? {
            return Err(errno(libc::EOPNOTSUPP));
        }
        let port = self.port(ifindex)?;
        let p = &self.ports[port];
        p.queues[queue as usize].unbound(&p.program)?;
        let (area, len) = match area {
            Ok((addr, len)) => (Area::Memory(addr), len as u64),
            Err(buf) => {
                let len = buf.size;
                (Area::DmaBuf(buf), len)
            }
        };
        let id = self.number();
        let q = &mut self.ports[port].queues[queue as usize];
        (q.dmabuf, q.ring) = (Some(id), true);
        self.bindings.insert(
            id,
            Binding {
                port,
                queues: Vec::from([queue]),
                area,
                free: (0..len / PAGE as u64).collect(),
            },
        );
        Ok(id)
    }

    /// The ring of `binding` is gone at `now`: the kernel restarts the queue some time after.
    pub(crate) fn zcrx_closed(&mut self, binding: u32, now: Timestamp) {
        let wait = if run::scheduled() { self.stream.up_to(RESTART) } else { Duration::ZERO };
        if wait.is_zero() {
            self.devmem_unbound(binding);
        } else {
            self.pend(now.checked_add(wait).unwrap_or(Timestamp::MAX), What::Restarted { binding });
        }
    }

    /// How many pages `binding`'s area has for socket `id`, which has bytes to read, the card's
    /// own reads of the refill ring (`refill`) included. As Linux 7.0's `io_uring/zcrx.c` has it:
    /// bytes in another binding's memory are `EFAULT`; a flow that lands on no binding is copied
    /// into a free page, `ENOMEM` with none or on a dma-buf, and that copy reads no refill; for a
    /// flow on the queue itself no free page means nothing arrives (`EAGAIN`).
    pub(crate) fn zcrx_room(&mut self, id: u32, binding: u32, refill: &mut Vec<u64>) -> io::Result<usize> {
        let lands = self.landing_binding(id)?;
        let b = self.bindings.get_mut(&binding).ok_or_else(|| errno(libc::EFAULT))?;
        let copied = match lands {
            Some(on) if on == binding => {
                b.free.extend(refill.drain(..));
                false
            }
            Some(_) => return Err(errno(libc::EFAULT)),
            None if matches!(b.area, Area::DmaBuf(_)) => return Err(errno(libc::ENOMEM)),
            None => true,
        };
        match b.free.len() as u64 {
            0 => Err(errno(if copied { libc::ENOMEM } else { libc::EAGAIN })),
            free => Ok(usize::try_from(free.min(MOST_FRAGMENTS)).unwrap_or(usize::MAX)),
        }
    }

    /// Puts `bytes` in free pages of `binding`'s area, the page of each drawn in a scheduled run:
    /// where each piece is, and its length.
    pub(crate) fn zcrx_landed(&mut self, binding: u32, bytes: &[u8]) -> io::Result<Vec<(u64, u32)>> {
        let mut pieces = Vec::new();
        for chunk in bytes.chunks(PAGE) {
            let b = self.bindings.get_mut(&binding).ok_or_else(|| errno(libc::EFAULT))?;
            let at = if run::scheduled() { self.stream.below(b.free.len() as u64) } else { 0 };
            let page = b.free.iter().nth(usize::try_from(at).unwrap_or(0)).copied().ok_or_else(|| errno(libc::EFAULT))?;
            b.free.remove(&page);
            let offset = page * PAGE as u64;
            b.write_at(offset, chunk)?;
            pieces.push((offset, u32::try_from(chunk.len()).unwrap_or(u32::MAX)));
        }
        Ok(pieces)
    }

    /// Whether `id`'s flow lands on a queue with no free page: nothing of it arrives.
    pub(crate) fn tcp_starved(&mut self, id: u32) -> bool {
        self.landing_binding(id).ok().flatten().and_then(|b| self.bindings.get(&b)).is_some_and(|b| b.free.is_empty())
    }

    /// Whether `id`'s flow lands in a ring's area, which a devmem receive does not read.
    pub(crate) fn tcp_lands_in_a_ring(&mut self, id: u32) -> io::Result<bool> {
        let Some((port, queue)) = self.tcp(id)?.steered else { return Ok(false) };
        let q = &self.ports[port].queues[queue as usize];
        Ok(q.dmabuf.is_some() && q.ring)
    }
}
