//! `AF_XDP` sockets, the kernel's side: the UMEM registered, the rings made, the queue bound,
//! frames sent at a kick and delivered as they arrive, and the release that can come after the
//! last close.

use core::{ptr::NonNull, time::Duration};
use std::{format, io, os::fd::OwnedFd, vec, vec::Vec};

use worldports::{Timestamp, XdpBind, XdpDesc, XdpMode, XdpStatistics};
use worldports_host::XdpRing;

use super::{
    Later, State, What, errno, later,
    memory::Bytes,
    ports::{Owner, ifindex},
    program::{Incoming, Program},
    ring::{Ring, mmap_offsets},
};
use crate::device::PinnedPages;
use crate::os::ring::Span;
use crate::sched::run;
use cleantest_process::kernel as raw;

/// The bytes the kernel keeps free before a received frame (`XDP_PACKET_HEADROOM`).
const PACKET_HEADROOM: u32 = 256;
/// The most frames one copy-mode kick sends (`TX_BATCH_SIZE`).
const TX_BATCH: usize = 32;
/// The smallest and largest ring the kernel makes here: one entry to 2^20.
const MAX_ENTRIES: u32 = 1 << 20;

/// A UMEM as it is registered.
#[derive(Debug)]
pub(crate) struct Registration {
    pub(crate) addr: NonNull<u8>,
    pub(crate) len: usize,
    pub(crate) chunk_size: u32,
    pub(crate) headroom: u32,
    /// The world records the whole range as one mapping, so it knows when it goes.
    pub(crate) recorded: bool,
    /// Its bytes, pinned for the process that registers it.
    pub(crate) pinned: PinnedPages,
}

/// A registered UMEM, for as long as a socket on it is not released.
pub(super) struct Umem {
    addr: usize,
    len: usize,
    chunk_size: u32,
    headroom: u32,
    recorded: bool,
    /// The program unmapped part of it: the card's pages are no longer the program's.
    gone: bool,
    /// Its bytes, held pinned for the process that registered it.
    pinned: PinnedPages,
}

impl Umem {
    pub(super) fn unmapped(&mut self, addr: usize, len: usize) {
        self.gone |= addr < self.addr + self.len && self.addr < addr.saturating_add(len);
    }
    /// The address of `len` bytes at `at`, when they lie in one chunk.
    fn within(&self, at: u64, len: u32) -> Option<usize> {
        let chunk = u64::from(self.chunk_size);
        let end = at.checked_add(u64::from(len.max(1)))?;
        (end <= self.len as u64 && at / chunk == (end - 1) / chunk).then(|| self.addr + usize::try_from(at).unwrap_or(0))
    }
}

/// Where a socket is bound.
#[derive(Clone, Copy, Debug)]
struct Bound {
    port: usize,
    queue: u32,
    zero_copy: bool,
    need_wakeup: bool,
}

/// One `AF_XDP` socket.
#[derive(Default)]
pub(super) struct Socket {
    umem: Option<u32>,
    rx: Option<Ring<XdpDesc>>,
    tx: Option<Ring<XdpDesc>>,
    fill: Option<Ring<u64>>,
    completion: Option<Ring<u64>>,
    bound: Option<Bound>,
    /// A chunk taken off the fill ring that no frame used.
    spare: Option<u64>,
    /// Frames taken off the tx ring whose completion is not yet posted.
    sending: u32,
    /// Zero-copy: the card found the fill ring empty, and takes nothing until it is kicked.
    starved: bool,
    /// The program closed its last descriptor.
    closed: bool,
    /// Another descriptor, not the program's, holds it.
    extra_ref: bool,
    statistics: XdpStatistics,
}

impl Socket {
    /// A map of sockets takes it: it is bound.
    pub(super) const fn is_bound(&self) -> bool {
        self.bound.is_some()
    }
    /// Some descriptor holds it.
    pub(super) const fn is_open(&self) -> bool {
        !self.closed || self.extra_ref
    }
    /// It is bound to `queue` of `port`.
    pub(super) fn is_on(&self, port: usize, queue: u32) -> bool {
        self.bound.is_some_and(|b| (b.port, b.queue) == (port, queue))
    }
}

impl State {
    fn socket(&mut self, socket: u32) -> io::Result<&mut Socket> {
        self.sockets.get_mut(&socket).ok_or_else(|| errno(libc::EBADF))
    }

    /// A new socket's number.
    pub(crate) fn xsk_new(&mut self) -> io::Result<u32> {
        if self.memory.is_none() {
            self.memory = Some(Bytes::open()?);
        }
        let n = self.number();
        self.sockets.insert(n, Socket::default());
        Ok(n)
    }

    /// `XDP_UMEM_REG`: `EINVAL` for a range or a chunk the kernel refuses, `EBUSY` for a second.
    ///
    /// # Safety
    ///
    /// As `Kernel::xdp_umem_reg`: the range is mapped, and reached by no reference, while the
    /// socket or one sharing its UMEM is open; `r.recorded` only for a range whose unmapping the
    /// network is told of before it is made.
    pub(crate) unsafe fn xsk_register(&mut self, socket: u32, r: Registration) -> io::Result<()> {
        let (addr, page) = (r.addr.addr().get(), raw::page_size());
        let chunk = r.chunk_size as usize;
        let fits = chunk.is_power_of_two() && (2048..=page).contains(&chunk) && addr.is_multiple_of(page) && r.len >= chunk;
        if !fits || r.headroom >= r.chunk_size - PACKET_HEADROOM {
            return Err(errno(libc::EINVAL));
        }
        if self.socket(socket)?.umem.is_some() {
            return Err(errno(libc::EBUSY));
        }
        let n = self.number();
        self.umems.insert(
            n,
            Umem {
                addr,
                len: r.len,
                chunk_size: r.chunk_size,
                headroom: r.headroom,
                recorded: r.recorded,
                gone: false,
                pinned: r.pinned,
            },
        );
        self.socket(socket)?.umem = Some(n);
        Ok(())
    }

    /// One ring made, of `entries` entries: `EINVAL` for a size that is no power of two or a
    /// ring made before.
    pub(crate) fn xsk_ring(&mut self, socket: u32, ring: XdpRing, entries: u32) -> io::Result<()> {
        if !entries.is_power_of_two() || entries > MAX_ENTRIES {
            return Err(errno(libc::EINVAL));
        }
        let s = self.socket(socket)?;
        let made = match ring {
            XdpRing::Rx => s.rx.is_some(),
            XdpRing::Tx => s.tx.is_some(),
            XdpRing::Fill => s.fill.is_some(),
            XdpRing::Completion => s.completion.is_some(),
        };
        if made || s.bound.is_some() {
            return Err(errno(libc::EINVAL));
        }
        match ring {
            XdpRing::Rx => s.rx = Some(Ring::new(entries)?),
            XdpRing::Tx => s.tx = Some(Ring::new(entries)?),
            XdpRing::Fill => s.fill = Some(Ring::new(entries)?),
            XdpRing::Completion => s.completion = Some(Ring::new(entries)?),
        }
        Ok(())
    }

    /// The file behind the ring mapped at `offset` of the socket: `EINVAL` for none.
    pub(crate) fn xsk_ring_file(&mut self, socket: u32, offset: u64) -> io::Result<OwnedFd> {
        let s = self.socket(socket)?;
        let at = |ring: XdpRing| ring.map_offset() == offset;
        let file = if at(XdpRing::Rx) {
            s.rx.as_ref().map(Ring::file)
        } else if at(XdpRing::Tx) {
            s.tx.as_ref().map(Ring::file)
        } else if at(XdpRing::Fill) {
            s.fill.as_ref().map(Ring::file)
        } else if at(XdpRing::Completion) {
            s.completion.as_ref().map(Ring::file)
        } else {
            None
        };
        raw::dup_cloexec(file.ok_or_else(|| errno(libc::EINVAL))?)
    }

    /// `bind(2)`: the socket on its queue, sharing `shared`'s UMEM when given.
    pub(crate) fn xsk_bind(&mut self, socket: u32, bind: &XdpBind, shared: Option<u32>) -> io::Result<()> {
        let port = self.port(bind.ifindex)?;
        let queue = self.ports[port].queues.get(bind.queue as usize).ok_or_else(|| errno(libc::EINVAL))?;
        let (held, devmem) = (queue.owner != Owner::Nobody, queue.dmabuf.is_some());
        let first = match shared {
            Some(first) => {
                let f = self.socket(first)?;
                let on = f.bound.ok_or_else(|| errno(libc::EBADF))?;
                if (on.port, on.queue) == (port, bind.queue) {
                    // One queue has one fill and completion ring, the first socket's.
                    return Err(errno(libc::EINVAL));
                }
                Some((f.umem, on))
            }
            None => None,
        };
        let card = self.ports[port].spec.zero_copy;
        let s = self.socket(socket)?;
        let whole = s.rx.is_some() && s.tx.is_some() && s.fill.is_some() && s.completion.is_some();
        if s.bound.is_some() || !whole || s.umem.is_some() == first.is_some() {
            return Err(errno(libc::EINVAL));
        }
        if held || devmem {
            return Err(errno(libc::EBUSY));
        }
        let (umem, zero_copy, need_wakeup) = match first {
            Some((umem, on)) => (umem, on.zero_copy, on.need_wakeup),
            None => (s.umem, card && bind.mode != XdpMode::Copy, bind.need_wakeup),
        };
        if !card && (zero_copy || bind.mode == XdpMode::ZeroCopy) {
            return Err(errno(libc::EOPNOTSUPP));
        }
        s.umem = umem;
        s.bound = Some(Bound {
            port,
            queue: bind.queue,
            zero_copy,
            need_wakeup,
        });
        s.starved = zero_copy;
        if need_wakeup && let (Some(tx), Some(fill)) = (&s.tx, &s.fill) {
            tx.ask_kick(true);
            fill.ask_kick(zero_copy);
        }
        self.ports[port].queues[bind.queue as usize].owner = Owner::Socket(socket);
        let extra = self.ports[port].spec.xsk.extra_ref;
        self.socket(socket)?.extra_ref = extra;
        Ok(())
    }

    /// The bound socket a kick is on: `ENXIO` for one not bound, `ENETDOWN` on an interface that
    /// is down, or in zero-copy on one with no XDP program.
    fn kicked(&mut self, socket: u32) -> io::Result<Bound> {
        let on = self.socket(socket)?.bound.ok_or_else(|| errno(libc::ENXIO))?;
        let port = &self.ports[on.port];
        if !port.up || on.zero_copy && matches!(port.program, Program::None) {
            return Err(errno(libc::ENETDOWN));
        }
        Ok(on)
    }

    /// A transmit kick: the frames on the tx ring leave. In copy mode at most 32, their bytes
    /// read now, with `EAGAIN` while more wait.
    pub(crate) fn xsk_kick_tx(&mut self, socket: u32, now: Timestamp) -> io::Result<()> {
        let on = self.kicked(socket)?;
        let mut sent = 0;
        loop {
            let s = self.socket(socket)?;
            let (Some(tx), Some(completion)) = (&mut s.tx, &s.completion) else {
                return Err(errno(libc::ENOBUFS));
            };
            if tx.is_empty() {
                s.statistics.tx_ring_empty_descs += 1;
                return Ok(());
            }
            let full = completion.room() <= s.sending;
            if full || !on.zero_copy && sent == TX_BATCH {
                return Err(errno(libc::EAGAIN));
            }
            let Some(d) = tx.pop() else { return Ok(()) };
            s.sending += 1;
            sent += 1;
            self.send(socket, on, d, now);
        }
    }

    /// One frame off the tx ring onto the wire.
    fn send(&mut self, socket: u32, on: Bound, d: XdpDesc, now: Timestamp) {
        let at = self.frame(socket, d.addr, d.len);
        let Some(at) = at.filter(|_| d.options == 0) else {
            if let Ok(s) = self.socket(socket) {
                s.statistics.tx_invalid_descs += 1;
            }
            self.complete(socket, d.addr);
            return;
        };
        let Span { least, most } = self.ports[on.port].spec.latency;
        if on.zero_copy {
            let at = self.departure(now, on.port, on.queue, least);
            self.pend(at, What::Depart { socket, addr: d.addr, len: d.len });
        } else {
            let frame = Incoming {
                port: on.port,
                queue: on.queue,
                bytes: self.read(at, d.len),
                returned: 0,
            };
            let left = self.transmit(now, frame);
            // The chunk is the program's again once the card has sent the copy, wherever that ends.
            let gone = self.departure(left, on.port, on.queue, most);
            self.pend(gone, What::Gone { socket, addr: d.addr });
        }
    }

    /// Where the frame at `addr` of `socket`'s UMEM lies, if it is inside one chunk.
    fn frame(&self, socket: u32, addr: u64, len: u32) -> Option<usize> {
        let umem = self.sockets.get(&socket)?.umem?;
        self.umems.get(&umem)?.within(addr, len)
    }

    /// The bytes at `at`; zeros where the program has none any more (the card reads pages it
    /// still holds, which the program gave up).
    fn read(&self, at: usize, len: u32) -> Vec<u8> {
        let len = len as usize;
        self.memory.as_ref().and_then(|m| m.read(at, len).ok()).unwrap_or_else(|| vec![0; len])
    }

    /// The card reads a zero-copy frame, and its chunk is the program's again.
    pub(super) fn depart(&mut self, now: Timestamp, socket: u32, addr: u64, len: u32) {
        let Some(on) = self.sockets.get(&socket).and_then(|s| s.bound) else { return };
        let Some(at) = self.frame(socket, addr, len) else { return };
        let frame = Incoming {
            port: on.port,
            queue: on.queue,
            bytes: self.read(at, len),
            returned: 0,
        };
        let left = self.transmit(now, frame);
        self.pend(left, What::Gone { socket, addr });
    }

    /// Posts the completion of the chunk at `addr`.
    pub(super) fn complete(&mut self, socket: u32, addr: u64) {
        let Some(s) = self.sockets.get_mut(&socket) else { return };
        s.sending = s.sending.saturating_sub(1);
        if let Some(c) = &mut s.completion {
            // Room is kept for every frame taken off the tx ring.
            let _ = c.push(addr);
        }
    }

    /// Copies a frame into the next chunk of `socket`'s fill ring and puts it on the rx ring.
    pub(super) fn deliver(&mut self, socket: u32, bytes: &[u8]) {
        let Some(s) = self.sockets.get_mut(&socket) else { return };
        let (Some(on), Some(umem)) = (s.bound, s.umem.and_then(|u| self.umems.get(&u))) else { return };
        let (Some(rx), Some(fill)) = (&mut s.rx, &mut s.fill) else { return };
        let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        if s.starved && on.need_wakeup {
            return;
        }
        if len > umem.chunk_size - umem.headroom - PACKET_HEADROOM {
            s.statistics.rx_dropped += 1;
            return;
        }
        let chunk = loop {
            let Some(addr) = s.spare.take().or_else(|| fill.pop()) else {
                s.statistics.rx_fill_ring_empty_descs += 1;
                if on.zero_copy {
                    s.starved = true;
                    fill.ask_kick(on.need_wakeup);
                } else {
                    s.statistics.rx_dropped += 1;
                }
                return;
            };
            if addr < umem.len as u64 {
                break addr & !u64::from(umem.chunk_size - 1);
            }
            s.statistics.rx_invalid_descs += 1;
        };
        if rx.room() == 0 {
            s.statistics.rx_ring_full += 1;
            s.spare = Some(chunk);
            return;
        }
        let addr = chunk + u64::from(umem.headroom + PACKET_HEADROOM);
        let at = umem.addr + usize::try_from(addr).unwrap_or(0);
        // After the close only a mapping the world has watched all along is known to be the
        // block still; a range it never recorded may be the allocator's again.
        let ours = !umem.gone && (umem.recorded || !s.closed);
        let written = ours
            && self.memory.as_ref().is_some_and(|m| {
                // SAFETY: the range is inside a chunk the program gave the kernel, of a UMEM
                // that is either still open or still the mapping it was (`gone` is set before
                // any unmap of it is made): `xsk_register`'s contract.
                unsafe { m.write(at, bytes) }.is_ok()
            });
        let _ = rx.push(XdpDesc { addr, len, options: 0 });
        if s.closed {
            let what = if written { "written into" } else { "lost: unmapped since," };
            let port = &self.ports[on.port].spec.name;
            let line = format!("{port} queue {}: {len} bytes {what} chunk {:#x} of a closed socket's UMEM", on.queue, chunk);
            self.note("late_frame", line);
        }
    }

    /// A receive kick: a card that ran dry looks at the fill ring again.
    pub(crate) fn xsk_kick_rx(&mut self, socket: u32) -> io::Result<()> {
        let on = self.kicked(socket)?;
        let s = self.socket(socket)?;
        if on.zero_copy
            && let Some(fill) = &s.fill
        {
            s.starved = fill.is_empty() && s.spare.is_none();
            fill.ask_kick(s.starved && on.need_wakeup);
        }
        Ok(())
    }

    /// `getsockopt(SOL_XDP)`: `ENOPROTOOPT` for an option the kernel does not answer.
    pub(crate) fn xsk_option(&mut self, socket: u32, name: i32, value: &mut [u8]) -> io::Result<usize> {
        let s = self.socket(socket)?;
        let answer: Vec<u8> = match name {
            libc::XDP_MMAP_OFFSETS => mmap_offsets().to_vec(),
            libc::XDP_STATISTICS => {
                let c = &s.statistics;
                let counts = [c.rx_dropped, c.rx_invalid_descs, c.tx_invalid_descs, c.rx_ring_full, c.rx_fill_ring_empty_descs, c.tx_ring_empty_descs];
                counts.into_iter().flat_map(u64::to_ne_bytes).collect()
            }
            libc::XDP_OPTIONS => u32::from(s.bound.is_some_and(|b| b.zero_copy)).to_ne_bytes().to_vec(),
            _ => return Err(errno(libc::ENOPROTOOPT)),
        };
        let to = value.get_mut(..answer.len()).ok_or_else(|| errno(libc::EINVAL))?;
        to.copy_from_slice(&answer);
        Ok(answer.len())
    }

    /// Hands the frames of the queue `socket` is bound to, to it: `EINVAL` for one not bound,
    /// `EBUSY` where a library's program has the port.
    pub(super) fn steer(&mut self, socket: u32) -> io::Result<()> {
        let on = self.socket(socket)?.bound.ok_or_else(|| errno(libc::EINVAL))?;
        let port = &mut self.ports[on.port];
        if matches!(port.program, Program::Attached(..)) {
            return Err(errno(libc::EBUSY));
        }
        port.program = Program::Steered;
        port.queues[on.queue as usize].steered = Some(socket);
        Ok(())
    }

    /// The program's last descriptor of `socket` is closed at `now`: the queue stays bound until
    /// the kernel's own release.
    pub(crate) fn xsk_closed(&mut self, socket: u32, now: Timestamp) {
        let Some(s) = self.sockets.get_mut(&socket) else { return };
        s.closed = true;
        if !s.extra_ref {
            self.releasing(socket, now);
        }
    }

    /// The last reference to `socket` goes at `now`, and its release comes after the port's delay.
    fn releasing(&mut self, socket: u32, now: Timestamp) {
        let Some(on) = self.sockets.get(&socket).map(|s| s.bound) else { return };
        let Some(on) = on else { return self.released(socket) };
        let x = self.ports[on.port].spec.xsk;
        let delay = if x.release_declared || run::scheduled() {
            x.release.draw(&mut self.stream)
        } else {
            Duration::ZERO
        };
        if delay.is_zero() {
            self.released(socket);
        } else {
            self.pend(later(now, delay), What::Release { socket });
        }
    }

    /// Drops the other descriptors of the sockets on `name`: how many there were.
    pub(super) fn release_extra_refs(&mut self, name: &str, now: Timestamp) -> io::Result<usize> {
        let port = self.port_named(name)?;
        let held: Vec<(u32, bool)> = self
            .sockets
            .iter()
            .filter(|(_, s)| s.extra_ref && s.bound.is_some_and(|b| b.port == port))
            .map(|(n, s)| (*n, s.closed))
            .collect();
        for (n, closed) in &held {
            self.socket(*n)?.extra_ref = false;
            if *closed {
                self.releasing(*n, now);
            }
        }
        Ok(held.len())
    }

    /// The kernel releases `socket`: its queue is free, or another program's at once.
    pub(super) fn released(&mut self, socket: u32) {
        let Some(s) = self.sockets.remove(&socket) else { return };
        if let Some(on) = s.bound {
            let port = &mut self.ports[on.port];
            let q = &mut port.queues[on.queue as usize];
            if q.owner == Owner::Socket(socket) {
                q.owner = if port.spec.xsk.rebind_by_other { Owner::Other } else { Owner::Nobody };
            }
            if q.steered == Some(socket) {
                q.steered = None;
            }
            let line = format!("{} queue {} (interface {})", port.spec.name, on.queue, ifindex(on.port));
            self.note("xsk_released", line);
        }
        if let Some(umem) = s.umem
            && !self.sockets.values().any(|s| s.umem == Some(umem))
        {
            self.later.extend(self.umems.remove(&umem).map(|u| Later::Unpin(u.pinned)));
        }
    }
}
