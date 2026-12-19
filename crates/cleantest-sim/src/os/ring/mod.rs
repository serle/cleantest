//! The simulated `io_uring` ring: `SimOs`'s `Ring` and `Completion`. Every operation runs against
//! the world's own parts (its files through the crash model, its sockets) at an execution instant
//! on the world's clock and completes `latency` later, both drawn from the ring's own stream in
//! a scheduled run, so a seed sweep varies the order and a run replays. No kernel ring is made:
//! the ring's descriptor is a modelled object, and the ring's state is its caller's.

mod book;
mod calls;
mod claims;
mod core;
mod exec;
mod face;
mod futex;
mod nvme;
mod op;
mod run;
mod sockets;
mod time;
mod wait;
mod zcrx;

use ::core::{
    fmt,
    marker::PhantomData,
    sync::atomic::{AtomicU32, Ordering},
};
use std::{
    io,
    os::fd::AsFd as _,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    vec::Vec,
};

use worldports::{AsDescriptor, Completion, FixedFile, FixedSlice, ForkGuard as _, Leak, NvmeCompletion, Readiness, RecvMeta, RingIssuer, Slot, Timestamp, Token, ZcrxBuf};
use worldports_host::{HostDescriptor, Kernel as _, Leaked};

use self::op::{Answer, Done};
pub(crate) use self::{
    calls::ring_calls,
    core::{Made, RingCore},
    face::Face,
    nvme::{NvmeDevice, namespaces_of},
    time::{Class, RingTiming, Span, Stream},
};
use super::SimOs;

/// What a machine's kernel keeps for the rings of every process on it: their timing, the NVMe
/// writes in its namespaces' volatile caches, and the waits on shared words.
#[derive(Debug)]
pub(crate) struct RingModel {
    timing: RingTiming,
    cache: Mutex<nvme::Cache>,
    futexes: futex::Waiters,
    /// How many rings the machine has had.
    numbered: AtomicU32,
}

/// The rings a process made.
#[derive(Debug, Default)]
pub(crate) struct Rings {
    made: AtomicU32,
    /// What each ring made left of its time, while the ring lives.
    faces: Faces,
}

/// The faces of a process's rings.
#[derive(Clone, Default)]
pub(crate) struct Faces(Arc<Mutex<Vec<Weak<Face>>>>);

impl fmt::Debug for Faces {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Faces")
    }
}

impl Faces {
    fn lock(&self) -> MutexGuard<'_, Vec<Weak<Face>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Forgets every ring.
    pub(crate) fn clear(&self) {
        self.lock().clear();
    }
    /// The next instant past `seen` at which a call of one of the rings may answer otherwise.
    pub(crate) fn turns(&self, seen: Timestamp) -> Option<Timestamp> {
        self.lock().iter().filter_map(|face| face.upgrade()?.turns(seen)).min()
    }
}

impl RingModel {
    pub(crate) fn new(timing: RingTiming) -> Self {
        Self {
            timing,
            cache: Mutex::new(nvme::Cache::default()),
            futexes: futex::Waiters::default(),
            numbered: AtomicU32::new(0),
        }
    }

    /// The NVMe writes in the namespaces' volatile caches.
    pub(crate) fn cache(&self) -> MutexGuard<'_, nvme::Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The machine lost its power: what its drives had in their volatile caches is gone, and so are
    /// the waits. Rings are numbered on.
    pub(crate) fn power_off(&self) {
        *self.cache() = nvme::Cache::default();
        self.futexes.clear();
    }

    /// The futex waits in the machine's rings.
    pub(crate) const fn futexes(&self) -> &futex::Waiters {
        &self.futexes
    }

    /// The next ring's number on the machine, from 1.
    pub(crate) fn next_number(&self) -> u32 {
        // Relaxed: the counter orders nothing but itself.
        self.numbered.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// The timing every ring of the machine draws from.
    pub(crate) const fn timing(&self) -> RingTiming {
        self.timing
    }
}

impl Rings {
    /// Whether the process has made a ring.
    pub(crate) fn any(&self) -> bool {
        self.made.load(Ordering::Relaxed) > 0
    }

    /// What the process's rings left of their time.
    pub(crate) const fn faces(&self) -> &Faces {
        &self.faces
    }

    /// A ring was made, and shows `face`.
    fn made(&self, face: &Arc<Face>) {
        let mut faces = self.faces.lock();
        faces.retain(|f| f.strong_count() > 0);
        faces.push(Arc::downgrade(face));
    }

    /// The next ring's number in the process, from 1.
    pub(crate) fn next_ordinal(&self) -> u32 {
        // Relaxed: the counter orders nothing but itself.
        self.made.fetch_add(1, Ordering::Relaxed) + 1
    }
}

/// A test world's completion ring, of issuer `I`: every call on it is a call of [`SimOs`].
pub struct SimRing<I: RingIssuer> {
    pub(crate) core: RingCore,
    _issuer: PhantomData<I>,
}

impl<I: RingIssuer> SimRing<I> {
    pub(crate) const fn new(core: RingCore) -> Self {
        Self { core, _issuer: PhantomData }
    }
}

impl<I: RingIssuer> fmt::Debug for SimRing<I> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.core, f)
    }
}

impl<I: RingIssuer> AsDescriptor<SimOs> for SimRing<I> {
    fn as_descriptor(&self) -> HostDescriptor<'_> {
        match &self.core.fd {
            Some(fd) => HostDescriptor::new(fd.as_fd()),
            None => HostDescriptor::FOREIGN,
        }
    }
}

impl<I: RingIssuer> Leak for SimRing<I> {
    fn leak(mut self) {
        let n = self.core.clear();
        self.keep(n);
        ::core::mem::forget(self);
    }
}

impl<I: RingIssuer> SimRing<I> {
    /// Keeps the ring's descriptor open for the rest of the process, told to the world.
    fn keep(&mut self, in_flight: u32) {
        let Some(fd) = self.core.fd.take() else { return };
        if let Some(kernel) = self.core.kernel() {
            kernel.leak(Leaked::Ring { fd: fd.as_fd(), in_flight });
        }
        ::core::mem::forget(fd);
    }
}

impl<I: RingIssuer> Drop for SimRing<I> {
    fn drop(&mut self) {
        if self.core.guard.is_forked() {
            // The parent's ring: the child closes nothing of it.
            if let Some(fd) = self.core.fd.take() {
                ::core::mem::forget(fd);
            }
            return;
        }
        let in_flight = self.core.clear();
        let off_issuer = self.core.issuer.is_some_and(|t| t != std::thread::current().id());
        if off_issuer && in_flight > 0 {
            // A single-issuer ring dropped off its maker with operations out: kept, as the
            // production ring keeps its memory rather than unmap pages the kernel may write.
            self.keep(in_flight);
            return;
        }
        let charged = self.core.charged;
        self.core.uncharge(charged);
        for f in &mut self.core.books.files {
            drop(f.fd.take());
        }
        if let Some(kernel) = self.core.kernel() {
            let now = self.core.now();
            for z in &self.core.zcrx {
                kernel.network().zcrx_closed(z.binding, now);
            }
        }
        if let Some(fd) = self.core.fd.take() {
            match self.core.kernel() {
                Some(kernel) => drop(kernel.close(fd)),
                None => drop(fd),
            }
        }
    }
}

/// One completion of a simulated ring, lent until dropped.
/// `I` is its ring's issuer.
pub struct SimCompletion<'r, I: RingIssuer> {
    ring: &'r mut RingCore,
    done: Done,
    _issuer: PhantomData<I>,
}

impl<'r, I: RingIssuer> SimCompletion<'r, I> {
    pub(crate) const fn new(ring: &'r mut RingCore, done: Done) -> Self {
        Self { ring, done, _issuer: PhantomData }
    }
}

impl<I: RingIssuer> fmt::Debug for SimCompletion<'_, I> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimCompletion").field("token", &self.token()).field("answer", &self.done.answer).finish_non_exhaustive()
    }
}

impl<I: RingIssuer> Completion<I> for SimCompletion<'_, I> {
    fn token(&self) -> Token {
        match self.done.owner {
            op::Owner::Program(t) => t,
            _ => Token(u64::MAX),
        }
    }
    fn result(&self) -> io::Result<usize> {
        self.done.answer.to_result()
    }
    fn bytes(&self) -> &[u8] {
        if let Some((queue, offset, len)) = self.done.zcrx {
            return self.ring.zcrx_piece(queue, offset, len).unwrap_or(&[]);
        }
        match (self.done.slot, self.done.shows, self.done.answer) {
            (Some(i), true, Answer::Bytes(_)) => {
                let s = &self.ring.books.slots[i as usize];
                &s.bytes[..s.len]
            }
            _ => &[],
        }
    }
    fn meta(&self) -> Option<&RecvMeta> {
        self.done.meta.as_ref()
    }
    fn readiness(&self) -> Option<Readiness> {
        self.done.readiness
    }
    fn nvme(&self) -> Option<NvmeCompletion> {
        self.done.nvme
    }
    fn more(&self) -> bool {
        self.done.more
    }
    fn no_buffers(&self) -> bool {
        self.done.no_buffers
    }
    fn take_slot(&mut self) -> Option<Slot<I>> {
        let i = self.done.slot.take()?;
        let generation = self.ring.books.take(i);
        Some(self.ring.identity.slot(i, generation))
    }
    fn take_fixed_file(&mut self) -> Option<FixedFile<I>> {
        let (i, generation) = self.done.accepted.take()?;
        Some(self.ring.identity.fixed_file(i, generation, None))
    }
    fn take_zcrx(&mut self) -> Option<ZcrxBuf> {
        let (queue, offset, len) = self.done.zcrx.take()?;
        Some(self.ring.identity.zcrx_buf(queue, offset, len))
    }
    fn take_fixed_slice(&mut self) -> Option<FixedSlice> {
        self.done.fixed.take().map(|(_, s)| s)
    }
}

impl<I: RingIssuer> Drop for SimCompletion<'_, I> {
    fn drop(&mut self) {
        if let Some(i) = self.done.slot.take()
            && self.ring.is_done(i)
        {
            self.ring.books.home(i);
        }
        if let Some((queue, offset, _)) = self.done.zcrx.take() {
            // With the refill ring full the piece is lost to its queue.
            let _ = self.ring.zcrx_give_back(queue, offset);
        }
        if let Some((i, generation)) = self.done.accepted.take() {
            self.ring.books.refused_connection(i, generation);
        }
    }
}
