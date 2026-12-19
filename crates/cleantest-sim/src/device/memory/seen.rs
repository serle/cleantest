//! Who sees which bytes: the visibility log of a world's device memory.
//!
//! The real machine has caches, write-combining buffers and a `PCIe` fabric that reorders weak
//! stores; a write by one agent (a card, a GPU, the host) is not at once what another reads. The
//! simulated machine keeps, for each reader, the bytes it still sees from before a write that is
//! hidden from it, and a rule for when each becomes visible:
//!
//! ```text
//!  writer → reader   hidden until                                     knob (on the GPU's entry)
//!  card   → gpu      a flush that began after the write  card_writes.visible_to_kernels
//!  gpu    → host     a weak store: `window` later stores, or a publish pcie_reorder
//!  host   → device   a store fence by the writing thread, or a full   wc.hold
//!                    write-combining buffer
//! ```
//!
//! Every other pair is visible at once, and a world whose rules hide nothing keeps no log:
//! the cost is one map per reader, empty unless a rule hides a write.

use core::ops::Range;
use std::collections::BTreeMap;

/// Who reads or writes device memory: the classes the visibility rules name.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[non_exhaustive]
pub enum Agent {
    /// The host's CPUs: the program, or a library's code that runs on them.
    Host,
    /// A GPU's kernels and copy engines.
    Gpu,
    /// A card on the fabric (a NIC, an FPGA, a DPU): its DMA writes.
    Card,
    /// A Vulkan queue family of a GPU, by its index: on queue-owned memory it reads what another
    /// agent wrote only once it has acquired it.
    Queue(u8),
}

impl Agent {
    /// The readers a stale map is kept for; a queue family reads by ownership instead.
    const KEPT: [Self; 3] = [Self::Host, Self::Gpu, Self::Card];

    const fn index(self) -> Option<usize> {
        match self {
            Self::Host => Some(0),
            Self::Gpu => Some(1),
            Self::Card => Some(2),
            Self::Queue(_) => None,
        }
    }
}

/// The byte a queue family reads of queue-owned memory it has not acquired (undefined).
pub(crate) const POISON: u8 = 0xa5;

/// The scope a GPU's store is made at: how far its order is promised (PTX `.sys`, `.gpu`, or a
/// relaxed store with no fence).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
#[non_exhaustive]
pub enum Scope {
    /// Ordered for every observer, the host across `PCIe` included.
    #[default]
    System,
    /// Ordered for the device's own threads only: the host may see it out of order.
    Device,
    /// No order promised.
    Relaxed,
}

/// When a card's write into a GPU's memory is visible to the GPU's kernels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CardWrites {
    /// Stale until a flush that began after the write (the adversarial setting).
    AfterFlush,
    /// At once, as measured on an L4 over `PCIe`.
    AtCompletion,
}

/// The visibility rules of one GPU's memory, from its entry's knobs or the world's default.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Rules {
    pub(crate) card_writes: CardWrites,
    /// A card write that lands while a flush runs is not covered by it.
    pub(crate) late_during_flush: bool,
    /// Parts per million of relaxed stores held back from the host.
    pub(crate) relaxed_ppm: u32,
    /// The same, for a device-scope store.
    pub(crate) device_ppm: u32,
    /// How many later stores of the GPU to the memory a held store waits for at most.
    pub(crate) window: u32,
    /// A host store to write-combined memory waits for a store fence.
    pub(crate) wc_hold: bool,
    /// A queue family's read of queue-owned bytes it has not acquired answers poison, and its
    /// writes wait for the host barrier; otherwise both are seen at once.
    pub(crate) unacquired_poison: bool,
}

impl Rules {
    /// The adversarial setting: every rule hides what the documentation allows it to (the
    /// default where stage code is tested).
    pub(crate) const ADVERSARIAL: Self = Self {
        card_writes: CardWrites::AfterFlush,
        late_during_flush: true,
        relaxed_ppm: 20_000,
        device_ppm: 10_000,
        window: 4,
        wc_hold: true,
        unacquired_poison: true,
    };
    /// The measured setting: what an L4 over `PCIe` shows. A family's conformance suite runs on
    /// it, as it runs the same inputs on real hardware.
    pub(crate) const MEASURED: Self = Self {
        card_writes: CardWrites::AtCompletion,
        late_during_flush: false,
        relaxed_ppm: 0,
        device_ppm: 0,
        window: 0,
        wc_hold: false,
        unacquired_poison: false,
    };
}

/// What one region is, for the rules.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Kind {
    /// The rules of the GPU whose memory it is, or the world's for memory of no GPU.
    pub(crate) rules: Rules,
    /// It is a GPU's memory: a card's write into it is the `GPUDirect` case.
    pub(crate) gpu: bool,
    /// Host stores to it are write-combined.
    pub(crate) write_combined: bool,
    /// Vulkan's queue-family ownership rules it (memory imported into or exported from Vulkan).
    pub(crate) queue_owned: bool,
}

/// A byte a reader still sees from before a write hidden from it.
#[derive(Clone, Copy, Debug)]
struct Stale {
    /// The byte the reader sees.
    byte: u8,
    /// The newest hidden write's writer, epoch and thread.
    writer: Agent,
    epoch: u64,
    thread: i32,
    /// For a store held back by the `PCIe` reorder rule: how many more stores it waits for.
    countdown: Option<u32>,
}

/// The bytes of a write in progress, for [`Seen::write`].
pub(crate) struct Write<'a> {
    pub(crate) region: u64,
    pub(crate) kind: Kind,
    pub(crate) writer: Agent,
    pub(crate) scope: Scope,
    pub(crate) offset: usize,
    /// The bytes there before the write.
    pub(crate) old: &'a [u8],
    pub(crate) thread: i32,
}

/// The bytes a write-combining buffer holds per thread before it drains by itself.
pub(crate) const WC_BUFFER: usize = 512;

/// The world's visibility log: each reader's stale bytes, by region and offset.
#[derive(Debug)]
pub(crate) struct Seen {
    stale: [BTreeMap<(u64, usize), Stale>; 3],
    /// Counts writes: a flush covers the writes made before it began.
    epoch: u64,
    /// The world's draws for the reorder rule.
    rng: u64,
    /// Queue-owned memory: each byte's last writer and the epoch of its write.
    written: BTreeMap<(u64, usize), (Agent, u64)>,
    /// Each queue family's acquire from each writer: the first epoch it does not cover.
    acquired: BTreeMap<(Agent, u8), u64>,
}

impl Seen {
    pub(crate) fn new(seed: u64) -> Self {
        Self {
            stale: Default::default(),
            epoch: 0,
            rng: seed | 1,
            written: BTreeMap::new(),
            acquired: BTreeMap::new(),
        }
    }

    /// The epoch now: what a flush that begins now covers is everything below it.
    pub(crate) const fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Logs a write: for each reader it is hidden from, the bytes it saw stay; for each it is
    /// visible to, its stale bytes there go.
    pub(crate) fn write(&mut self, w: &Write<'_>) {
        self.epoch += 1;
        if w.writer == Agent::Gpu {
            self.count_down(w.region);
        }
        if w.kind.queue_owned && w.kind.rules.unacquired_poison {
            for i in 0..w.old.len() {
                self.written.insert((w.region, w.offset + i), (w.writer, self.epoch));
            }
        }
        for reader in Agent::KEPT {
            if reader == w.writer {
                continue;
            }
            let hidden = self.hides(w, reader);
            let Some(at) = reader.index() else { continue };
            let map = &mut self.stale[at];
            let Some(countdown) = hidden else {
                map.extract_if((w.region, w.offset)..(w.region, w.offset + w.old.len()), |_, _| true).for_each(drop);
                continue;
            };
            for (i, &byte) in w.old.iter().enumerate() {
                let of = |byte| Stale {
                    byte,
                    writer: w.writer,
                    epoch: self.epoch,
                    thread: w.thread,
                    countdown,
                };
                // A byte that was hidden before stays the older one; it is visible once the newest
                // hidden write is.
                map.entry((w.region, w.offset + i)).and_modify(|s| *s = of(s.byte)).or_insert_with(|| of(byte));
            }
        }
        if w.kind.write_combined && w.writer == Agent::Host && w.kind.rules.wc_hold && self.buffered(w.thread) > WC_BUFFER {
            self.fence(w.thread);
        }
    }

    /// Whether `w` is hidden from `reader`, and for a reordered store its countdown.
    fn hides(&mut self, w: &Write<'_>, reader: Agent) -> Option<Option<u32>> {
        let r = w.kind.rules;
        match (w.writer, reader) {
            (Agent::Card, Agent::Gpu) if w.kind.gpu && r.card_writes == CardWrites::AfterFlush => Some(None),
            (Agent::Gpu, Agent::Host) => {
                let ppm = match w.scope {
                    Scope::System => 0,
                    Scope::Device => r.device_ppm,
                    Scope::Relaxed => r.relaxed_ppm,
                };
                (ppm > 0 && r.window > 0 && self.draw() % 1_000_000 < u64::from(ppm)).then_some(Some(r.window))
            }
            (Agent::Host, Agent::Gpu | Agent::Card) if w.kind.write_combined && r.wc_hold => Some(None),
            // A queue's write reaches a host wait only through the host barrier.
            (Agent::Queue(_), Agent::Host) if w.kind.queue_owned && r.unacquired_poison => Some(None),
            _ => None,
        }
    }

    fn draw(&mut self) -> u64 {
        let s = &mut self.rng;
        *s ^= *s << 13;
        *s ^= *s >> 7;
        *s ^= *s << 17;
        *s
    }

    /// A GPU store to `region`: each store held back from the host there waits for one fewer.
    fn count_down(&mut self, region: u64) {
        self.stale[0].retain(|&(r, _), s| match &mut s.countdown {
            Some(n) if r == region => {
                *n = n.saturating_sub(1);
                *n > 0
            }
            _ => true,
        });
    }

    /// The bytes `thread` has stored to write-combined memory that no reader sees yet.
    fn buffered(&self, thread: i32) -> usize {
        self.stale[1].values().filter(|s| s.writer == Agent::Host && s.thread == thread).count()
    }

    /// A write every reader sees at once (an engine's own, untagged): no reader's stale bytes
    /// are left in `range` of `region`.
    pub(crate) fn clear(&mut self, region: u64, range: Range<usize>) {
        self.epoch += 1;
        let range = (region, range.start)..(region, range.end);
        self.written.extract_if(range.clone(), |_, _| true).for_each(drop);
        for map in &mut self.stale {
            map.extract_if(range.clone(), |_, _| true).for_each(drop);
        }
    }

    /// Lays what `reader` still sees over `bytes`, the region's bytes from `offset`.
    pub(crate) fn overlay(&self, reader: Agent, region: u64, offset: usize, bytes: &mut [u8]) {
        let Some(at) = reader.index() else {
            self.overlay_queue(reader, region, offset, bytes);
            return;
        };
        let map = &self.stale[at];
        if map.is_empty() {
            return;
        }
        for (&(_, at), s) in map.range((region, offset)..(region, offset + bytes.len())) {
            bytes[at - offset] = s.byte;
        }
    }

    /// Makes `writer`'s writes visible to `reader`: every one made before epoch `before`, or
    /// every one when `before` is `None`.
    pub(crate) fn publish(&mut self, writer: Agent, reader: Agent, before: Option<u64>) {
        let upto = before.unwrap_or(self.epoch + 1);
        match reader.index() {
            Some(at) => self.stale[at].retain(|_, s| s.writer != writer || s.epoch >= upto),
            None => {
                let Agent::Queue(family) = reader else { return };
                let e = self.acquired.entry((writer, family)).or_insert(0);
                *e = upto.max(*e);
            }
        }
    }

    /// What queue family `reader` reads of queue-owned bytes: poison where another agent wrote
    /// after its last acquire from that writer.
    fn overlay_queue(&self, reader: Agent, region: u64, offset: usize, bytes: &mut [u8]) {
        let Agent::Queue(family) = reader else { return };
        for (&(_, at), &(writer, epoch)) in self.written.range((region, offset)..(region, offset + bytes.len())) {
            let covered = self.acquired.get(&(writer, family)).is_some_and(|&upto| epoch < upto);
            if writer != reader && !covered {
                bytes[at - offset] = POISON;
            }
        }
    }

    /// A store fence by `thread`: its write-combined stores reach every reader.
    pub(crate) fn fence(&mut self, thread: i32) {
        for map in &mut self.stale {
            map.retain(|_, s| s.writer != Agent::Host || s.thread != thread);
        }
    }

    /// Forgets a region that ended.
    pub(crate) fn forget(&mut self, region: u64) {
        self.written.retain(|&(r, _), _| r != region);
        for map in &mut self.stale {
            map.retain(|&(r, _), _| r != region);
        }
    }

    /// Returns whether no reader sees a stale byte and no queue-owned write is logged.
    pub(crate) fn is_empty(&self) -> bool {
        self.written.is_empty() && self.stale.iter().all(BTreeMap::is_empty)
    }

    /// How many bytes each reader sees stale, in [`Agent`] order: for a report.
    pub(crate) fn counts(&self) -> [usize; 3] {
        self.stale.each_ref().map(BTreeMap::len)
    }
}
