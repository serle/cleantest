//! A world's device memory: its table, its one memory lock, and the visibility log under it.
//!
//! ```text
//!  Memories (one per machine)
//!    lock: Mutex<Seen>    the memory lock: every access through a handle, and the log   (a leaf)
//!    table: Mutex<..>     the regions by the program's address, for `memory_at`         (a leaf)
//!    accounts, abandoned, next                                                           (leaves)
//!  Region.cuts: Mutex<..> a memory's live slices: taken alone, or inside the memory lock
//! ```
//!
//! The order is the memory lock, then a region's `cuts`; every other lock is a leaf, never
//! held with another. Nothing is called while a lock is held: no closure of the caller's, no
//! world call. A failure (an access to retired memory) is recorded after the memory lock is
//! let go.

use core::{
    fmt, mem,
    panic::Location,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};
use std::{
    collections::BTreeMap,
    format,
    string::String,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    vec::Vec,
};

use super::{
    DeviceMemory, Region,
    gpus::{Account, Gpu},
    origin::Abandoned,
    program,
    seen::{Agent, Rules, Seen},
};
use crate::{SimClock, device::ProcessId, journal::Journal};

/// What a world's device memory shares.
pub(crate) struct Memories {
    lock: Mutex<Seen>,
    table: Mutex<Vec<Arc<Region>>>,
    pub(super) journal: Journal,
    /// The inventory's GPUs; a memory of no GPU, or of one not listed, takes `rules`.
    pub(super) gpus: Vec<Gpu>,
    rules: Rules,
    next: Mutex<u64>,
    /// The world has ended: a handle's access records nothing, reads zero and writes nothing.
    ended: AtomicBool,
    /// Each GPU's BAR1 use and fault (a leaf lock).
    pub(super) accounts: Mutex<BTreeMap<String, Account>>,
    /// Ranges handed back on a synthesized end (a leaf lock).
    pub(super) abandoned: Mutex<Vec<Abandoned>>,
    pub(super) clock: SimClock,
}

impl fmt::Debug for Memories {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Memories(..)")
    }
}

impl Region {
    pub(crate) fn is_of(&self, process: ProcessId) -> bool {
        self.process == process
    }
    /// Whether its process has it still.
    pub(crate) fn is_kept(&self) -> bool {
        !self.is_retired() && !self.left.load(Ordering::Acquire)
    }
    /// Its process ends: the program's address loses its access, and the bytes stay for whoever
    /// else holds them.
    pub(crate) fn leave(&self) {
        if self.is_kept() {
            self.left.store(true, Ordering::Release);
            self.pages.retire();
        }
    }
}

impl Memories {
    /// The memory of a world whose GPUs' knobs are `gpus` and whose default is `rules`.
    pub(crate) fn new(journal: Journal, clock: SimClock, seed: u64, rules: Rules, gpus: Vec<Gpu>) -> Arc<Self> {
        Arc::new(Self {
            lock: Mutex::new(Seen::new(seed)),
            table: Mutex::new(Vec::new()),
            journal,
            gpus,
            rules,
            next: Mutex::new(0),
            ended: AtomicBool::new(false),
            accounts: Mutex::default(),
            abandoned: Mutex::default(),
            clock,
        })
    }

    /// Whether the world has ended.
    pub(crate) fn is_ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    /// Takes the memory lock.
    pub(crate) fn lock(&self) -> MutexGuard<'_, Seen> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn table(&self) -> MutexGuard<'_, Vec<Arc<Region>>> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The rules for memory of `device` (a GPU's UUID), or of no device.
    pub(crate) fn rules(&self, device: Option<&str>) -> Rules {
        device.and_then(|d| self.gpu(d)).map_or(self.rules, |g| g.rules)
    }

    /// A number for a new region of this world.
    pub(crate) fn number(&self) -> u64 {
        let mut n = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        *n += 1;
        *n
    }

    /// Keeps `region` until the world ends.
    pub(crate) fn keep(&self, region: &Arc<Region>) {
        self.table().push(Arc::clone(region));
    }

    /// The device memory that `address` of `process` lies in, and the offset.
    pub(crate) fn at(self: &Arc<Self>, process: ProcessId, address: usize) -> Option<(DeviceMemory, usize)> {
        let table = self.table();
        let r = table.iter().find(|r| r.is_of(process) && r.program_range().contains(&address))?;
        let offset = address - r.program_range().start;
        Some((DeviceMemory::whole(Arc::clone(r)), offset))
    }

    /// The live device memory whose bytes are the file `is` picks.
    #[cfg(not(miri))]
    pub(super) fn whose(&self, is: impl Fn(&DeviceMemory) -> bool) -> Option<DeviceMemory> {
        self.table().iter().filter(|r| !r.is_retired()).map(|r| DeviceMemory::whole(Arc::clone(r))).find(is)
    }

    /// The name of a device memory of this world that a process still has, if any.
    pub(crate) fn live(&self) -> Option<String> {
        self.table().iter().find(|r| r.is_kept()).map(|r| String::from(r.name()))
    }

    /// Makes `writer`'s writes visible to `reader` in every memory of the world.
    pub(crate) fn publish(&self, writer: Agent, reader: Agent) {
        self.lock().publish(writer, reader, None);
    }

    /// A store fence by the calling thread: its write-combined stores reach every reader.
    pub(crate) fn fence(&self) {
        self.lock().fence(this_thread());
    }

    /// Begins a flush by `gpu` (its UUID) of `writer`'s writes for `reader`: what it covers is
    /// fixed now when that GPU's rules say a write during it is late.
    pub(crate) fn begin_flush(self: &Arc<Self>, gpu: Option<&str>, writer: Agent, reader: Agent) -> Flush {
        let epoch = self.lock().epoch();
        let late = self.rules(gpu).late_during_flush;
        Flush {
            world: Arc::downgrade(self),
            writer,
            reader,
            epoch: late.then_some(epoch + 1),
        }
    }

    /// Records a failure of the test, named by `who`.
    #[track_caller]
    pub(crate) fn fail(&self, who: &str, why: impl fmt::Display) {
        let _ = self.journal.decline("device", String::from(who), format!("{who}: {why}"), Location::caller());
    }

    /// `process` has ended, and every card let go of what it had: nothing touches its memory from
    /// here, which is about to be taken away, and what others hold of its device memory stays.
    pub(crate) fn process_ends(&self, process: ProcessId) {
        for memory in program::left_by(process) {
            memory.release();
        }
        let theirs: Vec<_> = self.table().iter().filter(|r| r.is_of(process)).cloned().collect();
        let _seen = self.lock();
        theirs.iter().for_each(|r| r.leave());
    }

    /// The machine lost its power: its memory is gone, what each GPU had used of its BAR and its
    /// faults with it. What draws there are from here start from `seed`.
    pub(crate) fn power_off(&self, seed: u64) {
        self.retire(false);
        *self.lock() = Seen::new(seed);
        let gone = {
            self.accounts.lock().unwrap_or_else(PoisonError::into_inner).clear();
            mem::take(&mut *self.abandoned.lock().unwrap_or_else(PoisonError::into_inner))
        };
        drop(gone);
    }

    /// The world's end: every region is retired, its log forgotten, and the table let go.
    pub(crate) fn end(&self) {
        self.retire(true);
    }

    fn retire(&self, ends: bool) {
        let regions = mem::take(&mut *self.table());
        let mut seen = self.lock();
        // Under the memory lock, so an access holding it has finished and the next one sees it.
        self.ended.store(ends, Ordering::Release);
        program::forget_claims(ptr::from_ref(self).addr());
        for r in &regions {
            r.retire_quietly();
            seen.forget(r.number());
        }
    }

    /// How many bytes each reader still sees stale (host, GPU, card).
    pub(crate) fn stale_counts(&self) -> [usize; 3] {
        self.lock().counts()
    }
}

/// The calling thread's id, which a write-combining buffer is kept by.
pub(crate) fn this_thread() -> i32 {
    #[cfg(not(miri))]
    {
        cleantest_process::kernel::gettid()
    }
    #[cfg(miri)]
    {
        // Miri runs every thread with one buffer: a fence on any drains them all.
        0
    }
}

/// A flush under way: what it covers was fixed when it began.
///
/// `cuFlushGPUDirectRDMAWrites` and its kin: the family's fake begins it when the call enters
/// and ends it when the call returns. With `card_writes.late_during_flush` (the adversarial
/// setting), a write that lands between the two is not covered; otherwise the
/// flush covers every write made before it ends.
#[derive(Debug)]
#[must_use = "a flush covers nothing until it ends"]
pub struct Flush {
    world: Weak<Memories>,
    writer: Agent,
    reader: Agent,
    /// The first epoch it does not cover; `None`, every write made before it ends.
    epoch: Option<u64>,
}

impl Flush {
    /// Ends the flush: the writes it covers are visible to its reader.
    pub fn end(self) {
        if let Some(world) = self.world.upgrade() {
            world.lock().publish(self.writer, self.reader, self.epoch);
        }
    }
}
