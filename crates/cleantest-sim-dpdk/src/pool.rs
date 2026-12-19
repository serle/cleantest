//! Pools of packets: [`Pool`], a C `rte_mempool` with its caches and its packets, in pages of
//! the world's.
//!
//! ```text
//!  ┌─ rte_mempool ─┬─ a cache per lcore ─┬─ private ─┬─ packet ─┬─ packet ─┬─ ..
//!  │ pool_data ─► the Pool, whose ring holds the free packets no cache has
//!                                                    └ header, rte_mbuf, the program's, data
//! ```
//!
//! The program takes packets through the header's inline code, which reads a cache itself and
//! asks the pool's driver, [`dequeue`], for the rest. A packet comes back through [`Pool::put`].

use core::{
    ffi::{CStr, c_char, c_int, c_uint, c_void},
    mem::{MaybeUninit, offset_of, size_of},
    ptr::{self, NonNull},
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use cleantest_sim::device::DeviceMemory;
use devlib_dpdk::abi::{
    LCORE_ID_ANY, RTE_MBUF_F_EXTERNAL, RTE_MBUF_PORT_INVALID, RTE_MEMPOOL_CACHE_MAX_SIZE, RTE_PKTMBUF_HEADROOM, rte_mbuf, rte_mbuf_ext_shared_info, rte_mempool, rte_mempool_cache, rte_mempool_ops,
    rte_mempool_ops_table,
};

use crate::nic::Bytes;

/// How many lcores DPDK is built for.
pub(crate) const LCORES: usize = 128;
/// C's cache line, which everything in a pool is aligned to.
const LINE: usize = 64;
/// `struct rte_mempool_objhdr`: the list's link, the pool, the packet's address.
const OBJECT_HEADER: usize = 64;
/// `struct rte_pktmbuf_pool_private`: the room, the private size, the flags.
const PRIVATE: usize = 8;
/// The room for objects a cache has.
const CACHE_ROOM: usize = 2 * RTE_MEMPOOL_CACHE_MAX_SIZE as usize;

/// A packet, by its header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Packet(pub(crate) NonNull<rte_mbuf>);

// SAFETY: a pointer, which is read and written under the rules of whoever holds the packet: the
// card and the library's tables only keep it.
unsafe impl Send for Packet {}

impl Packet {
    pub(crate) const fn as_ptr(self) -> *mut rte_mbuf {
        self.0.as_ptr()
    }
}

/// The free packets no cache holds, the longest free first.
#[derive(Debug)]
struct Ring {
    free: VecDeque<Packet>,
    /// For each packet, whether it is in `free`.
    here: Vec<bool>,
}

/// A pool asked for.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shape {
    pub(crate) packets: u32,
    pub(crate) cache: u32,
    /// The size of the program's own area of each packet.
    pub(crate) private: u16,
    /// The length of each packet's buffer, its headroom counted.
    pub(crate) room: u16,
    /// The buffers are memory the program named.
    pub(crate) pinned: bool,
}

impl Shape {
    const fn caches(&self) -> usize {
        if self.cache == 0 { 0 } else { LCORES * size_of::<rte_mempool_cache>() }
    }
    const fn private_at(&self) -> usize {
        size_of::<rte_mempool>().next_multiple_of(LINE) + self.caches()
    }
    const fn first(&self) -> usize {
        (self.private_at() + PRIVATE).next_multiple_of(LINE)
    }
    const fn packet(&self) -> usize {
        let behind = if self.pinned { size_of::<rte_mbuf_ext_shared_info>() } else { self.room as usize };
        size_of::<rte_mbuf>() + self.private as usize + behind
    }
    const fn stride(&self) -> usize {
        (OBJECT_HEADER + self.packet()).next_multiple_of(LINE)
    }
    /// The bytes the whole pool takes.
    pub(crate) const fn bytes(&self) -> usize {
        self.first() + self.packets as usize * self.stride()
    }
}

/// A live pool.
#[derive(Debug)]
pub(crate) struct Pool {
    memory: DeviceMemory,
    shape: Shape,
    name: String,
    ring: Mutex<Ring>,
}

/// The pool driver: what `rte_mempool_ops_table` names for the header's inline code.
///
/// # Safety
///
/// `mp` is a live pool, and `objects` has room for `n`.
pub(crate) unsafe extern "C" fn dequeue(mp: *mut rte_mempool, objects: *mut *mut c_void, n: c_uint) -> c_int {
    // SAFETY: the pool is live, by the contract.
    let pool = unsafe { (*mp).pool_data }.cast::<Pool>();
    // SAFETY: the library keeps the `Pool` for as long as the C pool is live.
    let pool = unsafe { &*pool };
    let Some(taken) = pool.take_from_ring(n as usize) else { return -libc::ENOBUFS };
    for (i, packet) in taken.into_iter().enumerate() {
        // SAFETY: `i` is below `n`, the caller's room.
        let to = unsafe { objects.add(i) };
        // SAFETY: as above.
        unsafe { to.write(packet.as_ptr().cast()) };
    }
    0
}

/// The table of pool drivers: a ring, the only one there is.
pub(crate) const DRIVERS: rte_mempool_ops_table = {
    // SAFETY: the type is integers, pointers and `Option`s of functions, for all of which zeros
    // are a value.
    let mut table: rte_mempool_ops_table = unsafe { MaybeUninit::zeroed().assume_init() };
    table.num_ops = 1;
    table.ops[0] = rte_mempool_ops {
        name: named(c"ring_mp_mc"),
        dequeue: Some(dequeue),
        ..table.ops[0]
    };
    table
};

/// `name` as a C array, cut to leave room for its end.
pub(crate) const fn named<const N: usize>(name: &CStr) -> [c_char; N] {
    let bytes = name.to_bytes();
    let mut out = [0; N];
    let mut i = 0;
    while i < bytes.len() && i + 1 < N {
        out[i] = bytes[i].cast_signed();
        i += 1;
    }
    out
}

impl Pool {
    /// Makes a pool in `memory`, fresh pages of at least [`Shape::bytes`] bytes. `pinned` holds
    /// the buffer of each packet, where the shape says they are the program's.
    pub(crate) fn new(memory: DeviceMemory, name: &CStr, shape: Shape, socket: c_int, pinned: &[*mut c_void]) -> Arc<Self> {
        let count = shape.packets as usize;
        let pool = Arc::new(Self {
            memory,
            shape,
            name: name.to_string_lossy().into_owned(),
            ring: Mutex::new(Ring {
                free: VecDeque::with_capacity(count),
                here: vec![true; count],
            }),
        });
        let at = pool.as_ptr();
        let has_caches = shape.cache > 0;
        let header = rte_mempool {
            name: named(name),
            pool_data: Arc::as_ptr(&pool).cast_mut().cast(),
            socket_id: socket,
            size: shape.packets,
            cache_size: shape.cache,
            elt_size: u32::try_from(shape.packet()).unwrap_or(u32::MAX),
            header_size: 64,
            trailer_size: u32::try_from(shape.stride() - OBJECT_HEADER - shape.packet()).unwrap_or(0),
            private_data_size: 8,
            local_cache: if has_caches {
                pool.within(size_of::<rte_mempool>().next_multiple_of(LINE))
            } else {
                ptr::null_mut()
            },
            populated_size: shape.packets,
            nb_mem_chunks: 1,
            ..Default::default()
        };
        // SAFETY: the pages are fresh, aligned, and hold a whole pool.
        unsafe { at.write(header) };
        for lcore in 0..if has_caches { LCORES } else { 0 } {
            // SAFETY: the pool's room for its caches, one for each lcore.
            let cache = unsafe { &mut *header.local_cache.wrapping_add(lcore) };
            (cache.size, cache.flushthresh) = (shape.cache, shape.cache * 3 / 2);
        }
        let private = [u32::from(shape.room) | u32::from(shape.private) << 16, u32::from(shape.pinned)];
        // SAFETY: the pool's private area is inside its pages, and is these 8 bytes.
        unsafe { pool.within::<[u32; 2]>(shape.private_at()).write(private) };
        for i in 0..count {
            pool.make_packet(i, pinned.get(i).copied());
        }
        let all = (0..count).map(|i| pool.packet(i));
        pool.ring().free.extend(all);
        pool
    }

    /// A pointer `offset` bytes into the pool's pages.
    fn within<T>(&self, offset: usize) -> *mut T {
        debug_assert!(offset < self.memory.len(), "a pool's parts are inside its pages");
        self.memory.address().as_ptr().wrapping_add(offset).cast()
    }

    fn packet(&self, i: usize) -> Packet {
        let at = self.within(self.shape.first() + i * self.shape.stride() + OBJECT_HEADER);
        Packet(NonNull::new(at).unwrap_or(NonNull::dangling()))
    }

    fn make_packet(&self, i: usize, pinned: Option<*mut c_void>) {
        let packet = self.packet(i).as_ptr();
        // SAFETY: the object's header is the 64 bytes before its packet; the pool's word is its
        // third.
        unsafe { packet.cast::<*mut rte_mempool>().wrapping_sub(OBJECT_HEADER / 8 - 2).write(self.as_ptr()) };
        let own = packet.wrapping_byte_add(size_of::<rte_mbuf>() + usize::from(self.shape.private));
        let shared = own.cast::<rte_mbuf_ext_shared_info>();
        let buffer = pinned.unwrap_or(own.cast());
        if pinned.is_some() {
            // SAFETY: a pinned packet has its shared record in its own room.
            unsafe {
                shared.write_unaligned(rte_mbuf_ext_shared_info {
                    free_cb: None,
                    fcb_opaque: packet.cast(),
                    refcnt: 1,
                });
            }
        }
        let header = rte_mbuf {
            buf_addr: buffer,
            buf_iova: buffer.expose_provenance() as u64,
            data_off: RTE_PKTMBUF_HEADROOM.min(self.shape.room),
            refcnt: 1,
            nb_segs: 1,
            port: RTE_MBUF_PORT_INVALID,
            ol_flags: if pinned.is_some() { RTE_MBUF_F_EXTERNAL } else { 0 },
            buf_len: self.shape.room,
            pool: self.as_ptr(),
            shinfo: if pinned.is_some() { shared } else { ptr::null_mut() },
            priv_size: self.shape.private,
            ..Default::default()
        };
        // SAFETY: the packet's place in fresh pages.
        unsafe { packet.write(header) };
    }

    /// Makes a packet's data its own buffer again.
    ///
    /// # Safety
    ///
    /// `packet` is this pool's, and the caller alone holds it.
    pub(crate) unsafe fn detach(&self, packet: Packet) {
        let own = packet.as_ptr().cast::<u8>().wrapping_add(size_of::<rte_mbuf>() + usize::from(self.shape.private));
        // SAFETY: by the contract, the header is the caller's.
        let m = unsafe { &mut *packet.as_ptr() };
        (m.priv_size, m.buf_len, m.buf_addr, m.buf_iova) = (self.shape.private, self.shape.room, own.cast(), own.addr() as u64);
        (m.data_off, m.data_len, m.ol_flags) = (RTE_PKTMBUF_HEADROOM.min(self.shape.room), 0, 0);
    }

    pub(crate) fn as_ptr(&self) -> *mut rte_mempool {
        self.within(0)
    }
    /// The pool's pages as a card reaches them.
    pub(crate) fn bytes(&self) -> Bytes {
        Bytes::World(self.memory.clone())
    }
    pub(crate) fn name(&self) -> &str {
        &self.name
    }
    pub(crate) const fn shape(&self) -> &Shape {
        &self.shape
    }
    pub(crate) const fn memory(&self) -> &DeviceMemory {
        &self.memory
    }
    /// Where the packets are, and their length.
    pub(crate) fn objects(&self) -> (*mut c_void, usize) {
        (self.within(self.shape.first()), self.shape.packets as usize * self.shape.stride())
    }

    /// Which of the pool's packets is at `at`; `None` for an address that is none's.
    fn index(&self, at: usize) -> Option<usize> {
        let offset = at.checked_sub(self.memory.address().addr().get() + self.shape.first() + OBJECT_HEADER)?;
        let i = offset / self.shape.stride();
        (offset.is_multiple_of(self.shape.stride()) && i < self.shape.packets as usize).then_some(i)
    }

    fn ring(&self) -> MutexGuard<'_, Ring> {
        self.ring.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take_from_ring(&self, n: usize) -> Option<Vec<Packet>> {
        let mut ring = self.ring();
        if ring.free.len() < n {
            return None;
        }
        let taken: Vec<Packet> = ring.free.drain(..n).collect();
        for packet in &taken {
            if let Some(i) = self.index(packet.0.addr().get()) {
                ring.here[i] = false;
            }
        }
        Some(taken)
    }

    /// The calling thread's cache, if the pool has caches and DPDK knows the thread.
    ///
    /// # Safety
    ///
    /// `lcore` is the calling thread's number, so that nobody else reads or writes the cache.
    unsafe fn cache(&self, lcore: c_uint) -> Option<NonNull<rte_mempool_cache>> {
        if self.shape.cache == 0 || lcore == LCORE_ID_ANY || lcore as usize >= LCORES {
            return None;
        }
        let first: *mut rte_mempool_cache = self.within(size_of::<rte_mempool>().next_multiple_of(LINE));
        NonNull::new(first.wrapping_add(lcore as usize))
    }

    /// Takes `n` free packets, the thread's hottest first: all or none.
    ///
    /// # Safety
    ///
    /// `lcore` is the calling thread's number.
    pub(crate) unsafe fn take(&self, lcore: c_uint, n: usize) -> Option<Vec<Packet>> {
        // SAFETY: the contract.
        let Some(mut cache) = (unsafe { self.cache(lcore) }) else { return self.take_from_ring(n) };
        // SAFETY: the pool's caches are one for each lcore, and this one is the thread's alone.
        let cache = unsafe { cache.as_mut() };
        let had = (cache.len as usize).min(CACHE_ROOM);
        let hot = n.min(had);
        let rest = self.take_from_ring(n - hot)?;
        cache.len = u32::try_from(had - hot).unwrap_or(0);
        let hot = cache.objs[had - hot..had].iter().rev().filter_map(|o| NonNull::new(o.cast())).map(Packet);
        Some(hot.chain(rest).collect())
    }

    /// Gives free packets back, through the thread's cache. `Err` names the first that was free
    /// already, or is no packet of the pool's: none is given back then.
    ///
    /// # Safety
    ///
    /// `lcore` is the calling thread's number.
    pub(crate) unsafe fn put(&self, lcore: c_uint, packets: &[Packet]) -> Result<(), Packet> {
        // SAFETY: the contract.
        let mut cache = unsafe { self.cache(lcore) };
        // SAFETY: as in [`take`](Self::take).
        let cache = cache.as_mut().map(|c| unsafe { c.as_mut() });
        let held: &[*mut c_void] = cache.as_ref().map_or(&[], |c| &c.objs[..(c.len as usize).min(CACHE_ROOM)]);
        let mut ring = self.ring();
        let free = |p: &Packet| {
            let i = self.index(p.0.addr().get());
            i.is_none_or(|i| ring.here[i]) || held.iter().any(|o| o.addr() == p.0.addr().get())
        };
        let twice = packets.iter().enumerate().find(|(i, p)| free(p) || packets[..*i].contains(p));
        if let Some((_, packet)) = twice {
            return Err(*packet);
        }
        let mut to_ring = |these: &mut dyn Iterator<Item = Packet>| {
            for packet in these {
                if let Some(i) = self.index(packet.0.addr().get()) {
                    ring.here[i] = true;
                }
                ring.free.push_back(packet);
            }
        };
        let Some(cache) = cache.filter(|c| packets.len() <= c.flushthresh as usize) else {
            to_ring(&mut packets.iter().copied());
            return Ok(());
        };
        let mut len = cache.len as usize;
        if len + packets.len() > cache.flushthresh as usize {
            to_ring(&mut cache.objs[..len].iter().filter_map(|o| NonNull::new(o.cast())).map(Packet));
            len = 0;
        }
        for (to, packet) in cache.objs[len..].iter_mut().zip(packets) {
            *to = packet.as_ptr().cast();
        }
        cache.len = u32::try_from(len + packets.len()).unwrap_or(u32::MAX);
        Ok(())
    }

    /// Whether a packet is free: in the ring, or in the thread's own cache.
    ///
    /// # Safety
    ///
    /// `lcore` is the calling thread's number.
    pub(crate) unsafe fn has(&self, lcore: c_uint, packet: Packet) -> bool {
        let at = packet.0.addr().get();
        // SAFETY: the contract.
        let cache = unsafe { self.cache(lcore) };
        let cached = cache.is_some_and(|c| {
            // SAFETY: as in [`take`](Self::take).
            let c = unsafe { c.as_ref() };
            c.objs[..(c.len as usize).min(CACHE_ROOM)].iter().any(|o| o.addr() == at)
        });
        cached || self.index(at).is_none_or(|i| self.ring().here[i])
    }

    /// How many packets are free. Other threads' caches are read as they are.
    pub(crate) fn free(&self) -> usize {
        let ring = self.ring().free.len();
        let caches = if self.shape.cache == 0 { 0 } else { LCORES };
        let first = size_of::<rte_mempool>().next_multiple_of(LINE) + offset_of!(rte_mempool_cache, len);
        let held = (0..caches).map(|lcore| {
            // SAFETY: the length of a cache of the pool's; the count is stale by its contract.
            let len = unsafe { ptr::read_volatile(self.within::<u32>(first + lcore * size_of::<rte_mempool_cache>())) };
            len as usize
        });
        (ring + held.sum::<usize>()).min(self.shape.packets as usize)
    }
}
