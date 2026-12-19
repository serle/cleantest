//! The memory a GPU reaches: which bytes are at a device address, whose, and since when.
//!
//! ```text
//!  cuMemAlloc        bytes of the card; the host cannot read the address
//!  cuMemHostAlloc    pages of the world's, at one address for the host and the GPU
//!  cuMemHostRegister the program's own pages, at their own address
//!  cuMemMap          an allocation made by the piece, at an address reserved before
//!  cuExternalMemoryGetMappedBuffer   a part of what another library exported
//! ```

use std::{collections::BTreeMap, fmt};

use cleantest_sim::device::{Agent, DeviceMemory, Outbox, ProgramMemory, Scope, Want, Watch};
use devlib_cuda::abi::{CUdeviceptr, CUmemAccess_flags, CUmemAllocationProp};

use super::{Gpu, external::Import};
use crate::model::GRANULARITY;

/// The bytes under a range.
#[derive(Clone, Debug)]
pub(crate) enum Bytes {
    Device(DeviceMemory),
    Program(ProgramMemory),
}

/// How a range came to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Made {
    /// `cuMemAlloc`.
    Allocated,
    /// `cuMemHostAlloc`, with its flags.
    Host(u32),
    /// `cuMemHostRegister`, with its flags.
    Registered(u32),
    /// `cuMemMap`, of this allocation, and whether the GPU may read it and write it yet.
    Mapped { allocation: u64, access: CUmemAccess_flags },
    /// `cuExternalMemoryGetMappedBuffer`, of this import.
    External(u64),
}

/// A run of device addresses with bytes under it.
#[derive(Clone, Debug)]
pub(crate) struct Range {
    pub(crate) bytes: Bytes,
    /// Where it begins in `bytes`.
    pub(super) from: usize,
    pub(crate) len: usize,
    pub(crate) made: Made,
    /// The context it was made in; an allocation by the piece is of none.
    pub(crate) context: u64,
}

impl Range {
    pub(super) const fn new(bytes: Bytes, (from, len): (usize, usize), made: Made, context: u64) -> Self {
        Self { bytes, from, len, made, context }
    }
}

/// An allocation made with `cuMemCreate`, or imported.
pub(crate) struct Allocation {
    pub(crate) memory: DeviceMemory,
    pub(crate) len: usize,
    pub(crate) prop: CUmemAllocationProp,
    /// Its handle's holds, and its mappings.
    holds: u32,
    /// Made here, so its bytes are this card's and counted.
    owned: bool,
    /// Imported: it is exported again as a dma-buf alone.
    pub(crate) imported: bool,
}

impl fmt::Debug for Allocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            memory, len, holds, owned, imported, ..
        } = self;
        f.debug_struct("Allocation")
            .field("memory", memory)
            .field("len", len)
            .field("holds", holds)
            .field("owned", owned)
            .field("imported", imported)
            .finish_non_exhaustive()
    }
}

// SAFETY: the one pointer is `win32HandleMetaData`, which Linux leaves null and nothing here reads.
unsafe impl Send for Allocation {}

/// What a GPU reaches.
#[derive(Debug)]
pub struct Memory {
    total: u64,
    used: u64,
    pub(super) ranges: BTreeMap<CUdeviceptr, Range>,
    pub(super) reserved: BTreeMap<CUdeviceptr, (usize, DeviceMemory)>,
    pub(super) allocations: BTreeMap<u64, Allocation>,
    pub(super) imports: BTreeMap<u64, Import>,
}

/// Why a call on memory is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum No {
    /// An argument is wrong.
    Invalid,
    /// The card has not that much left.
    Full,
}

impl Gpu {
    /// The bytes of the card that this process did not allocate and somebody has: what others
    /// allocated, and what an importer holds that its maker let go of.
    pub(crate) fn of_others(&self, out: &mut Outbox<'_, Self>) -> u64 {
        let theirs: u64 = out.elsewhere(|gpu| gpu.memory.used).into_iter().sum();
        let of = |gpu: &Self, owned: bool| -> Vec<DeviceMemory> {
            let those = gpu.memory.allocations.values().filter(|a| a.owned == owned);
            those.map(|a| a.memory.clone()).collect()
        };
        let mut borrowed = of(self, false);
        borrowed.extend(out.elsewhere(|gpu| of(gpu, false)).into_iter().flatten());
        if borrowed.is_empty() {
            return theirs;
        }
        let mut counted = of(self, true);
        counted.extend(out.elsewhere(|gpu| of(gpu, true)).into_iter().flatten());
        let mut left = 0;
        for memory in borrowed {
            if !counted.iter().any(|c| c.is_same_bytes(&memory)) {
                left += memory.len() as u64;
                counted.push(memory);
            }
        }
        theirs + left
    }
}

/// What became of an allocation's last hold.
pub(crate) type Last = Option<DeviceMemory>;

impl Memory {
    pub(crate) const fn new(total: u64) -> Self {
        Self {
            total,
            used: 0,
            ranges: BTreeMap::new(),
            reserved: BTreeMap::new(),
            allocations: BTreeMap::new(),
            imports: BTreeMap::new(),
        }
    }
    /// The bytes left beside the `others` that other processes have, and the bytes there are.
    pub(crate) const fn free(&self, others: u64) -> (u64, u64) {
        (self.total.saturating_sub(self.used + others), self.total)
    }
    pub(crate) const fn has(&self, len: usize, others: u64) -> bool {
        len as u64 <= self.free(others).0
    }

    fn take(&mut self, len: usize) -> Result<(), No> {
        if !self.has(len, 0) {
            return Err(No::Full);
        }
        self.used += len as u64;
        Ok(())
    }

    /// The range `at` lies in, and how far in.
    pub(crate) fn range(&self, at: CUdeviceptr) -> Option<(CUdeviceptr, &Range)> {
        let (start, range) = self.ranges.range(..=at).next_back()?;
        (at - start < range.len as u64).then_some((*start, range))
    }

    /// The bytes of `[at, at + len)`, and where they begin: whole inside one range.
    fn find(&self, at: CUdeviceptr, len: usize) -> Option<(&Range, usize)> {
        let (start, range) = self.range(at)?;
        let offset = usize::try_from(at - start).ok()?;
        (offset.checked_add(len)? <= range.len).then_some((range, range.from + offset))
    }
    pub(crate) fn reaches(&self, at: CUdeviceptr, len: usize) -> bool {
        self.runs(at, len, false).is_some()
    }
    /// The bytes under `[at, at + len)`, in order: one range's, or those of pieces mapped side by
    /// side.
    fn runs(&self, at: CUdeviceptr, len: usize, writes: bool) -> Option<Vec<(&Bytes, usize, usize)>> {
        if let Some((bytes, from)) = self.allowed(at, len, writes) {
            return Some(vec![(bytes, from, len)]);
        }
        let mut runs = Vec::new();
        let mut done = 0;
        while done < len {
            let at = at + done as u64;
            let (start, range) = self.range(at).filter(|(_, r)| matches!(r.made, Made::Mapped { .. }))?;
            let here = (len - done).min(range.len - usize::try_from(at - start).ok()?);
            let (bytes, from) = self.allowed(at, here, writes)?;
            runs.push((bytes, from, here));
            done += here;
        }
        Some(runs)
    }
    /// Whether `[at, at + len)` is host memory the library pinned: a copy of it waits for nobody.
    pub(crate) fn is_pinned(&self, at: CUdeviceptr, len: usize) -> bool {
        self.find(at, len).is_some_and(|(r, _)| matches!(r.made, Made::Host(_) | Made::Registered(_)))
    }

    /// Reads as the GPU does; `false` where it cannot reach the whole run.
    pub(crate) fn read(&self, at: CUdeviceptr, into: &mut [u8]) -> bool {
        let Some(runs) = self.runs(at, into.len(), false) else { return false };
        let mut rest = into;
        for (bytes, from, len) in runs {
            let (here, after) = rest.split_at_mut(len);
            match bytes {
                Bytes::Device(m) => m.by(Agent::Gpu).read_bytes(from, here),
                Bytes::Program(m) => m.read_bytes(from, here),
            }
            rest = after;
        }
        true
    }
    /// Writes as the GPU does; `false`, and nothing written, where it cannot reach the whole run.
    pub(crate) fn write(&self, at: CUdeviceptr, from: &[u8]) -> bool {
        let Some(runs) = self.runs(at, from.len(), true) else { return false };
        let mut rest = from;
        for (bytes, to, len) in runs {
            let (here, after) = rest.split_at(len);
            match bytes {
                Bytes::Device(m) => m.by(Agent::Gpu).scoped(Scope::Relaxed).write_bytes(to, here),
                Bytes::Program(m) => m.write_bytes(to, here),
            }
            rest = after;
        }
        true
    }
    pub(crate) fn load(&self, at: CUdeviceptr) -> Option<u64> {
        match self.allowed(at, 8, false)? {
            (Bytes::Device(m), from) => Some(m.by(Agent::Gpu).read_u64(from)),
            (Bytes::Program(m), from) => Some(m.read_u64(from)),
        }
    }
    pub(crate) fn store(&self, at: CUdeviceptr, value: u64) -> bool {
        match self.allowed(at, 8, true) {
            Some((Bytes::Device(m), to)) => m.by(Agent::Gpu).scoped(Scope::Relaxed).write_u64(to, value),
            Some((Bytes::Program(m), to)) => m.write_u64(to, value),
            None => return false,
        }
        true
    }
    /// Writes a 32-bit word or a 64-bit one, which the stream does and no kernel.
    pub(crate) fn store_word(&self, at: CUdeviceptr, value: u64, wide: bool) -> bool {
        if wide {
            return self.store(at, value);
        }
        let low = u32::try_from(value & 0xffff_ffff).unwrap_or(u32::MAX);
        match self.allowed(at, 4, true) {
            Some((Bytes::Device(m), to)) => m.by(Agent::Gpu).write_u32(to, low),
            Some((Bytes::Program(m), to)) => m.write_u32(to, low),
            None => return false,
        }
        true
    }

    fn allowed(&self, at: CUdeviceptr, len: usize, writes: bool) -> Option<(&Bytes, usize)> {
        let (range, from) = self.find(at, len)?;
        let open = match range.made {
            Made::Mapped { access, .. } => access == CUmemAccess_flags::READWRITE || (!writes && access == CUmemAccess_flags::READ),
            // `CU_MEMHOSTREGISTER_READ_ONLY`.
            Made::Registered(flags) => !writes || flags & 8 == 0,
            Made::Allocated | Made::Host(_) | Made::External(_) => true,
        };
        open.then_some((&range.bytes, from))
    }

    /// Makes every write of the GPU so far visible to the host, in its order.
    pub(crate) fn publish(&self) {
        // One memory's publication is its whole world's.
        let any = self.ranges.values().find_map(|r| if let Bytes::Device(m) = &r.bytes { Some(m) } else { None });
        if let Some(memory) = any {
            memory.publish(Agent::Gpu, Agent::Host);
        }
    }

    /// A watch on the word at `at`.
    pub(crate) fn watch(&self, at: CUdeviceptr, wide: bool, want: Want) -> Option<Watch> {
        let (bytes, from) = self.allowed(at, if wide { 8 } else { 4 }, false)?;
        Some(match bytes {
            Bytes::Device(m) if wide => m.watch_u64(from, want),
            Bytes::Device(m) => m.watch_u32(from, want),
            Bytes::Program(m) if wide => m.watch_u64(from, want),
            Bytes::Program(m) => m.watch_u32(from, want),
        })
    }

    /// Takes in memory of the card's own, or host memory, made in `context`.
    pub(crate) fn hold(&mut self, memory: DeviceMemory, len: usize, made: Made, context: u64) -> Result<CUdeviceptr, No> {
        if made == Made::Allocated {
            self.take(len)?;
        }
        let at = memory.address().as_ptr().expose_provenance() as u64;
        let range = Range {
            bytes: Bytes::Device(memory),
            from: 0,
            len,
            made,
            context,
        };
        self.ranges.insert(at, range);
        Ok(at)
    }
    /// Takes in the program's own memory.
    pub(crate) fn register(&mut self, memory: ProgramMemory, flags: u32, context: u64) -> CUdeviceptr {
        let (at, len) = (memory.address().as_ptr().expose_provenance() as u64, memory.len());
        let made = Made::Registered(flags);
        self.ranges.insert(
            at,
            Range {
                bytes: Bytes::Program(memory),
                from: 0,
                len,
                made,
                context,
            },
        );
        at
    }
    /// Whether a range begins inside `[at, at + len)` or holds `at`.
    pub(crate) fn overlaps(&self, at: CUdeviceptr, len: usize) -> bool {
        self.range(at).is_some() || self.ranges.range(at..at.saturating_add(len as u64)).next().is_some()
    }
    /// Lets go of the range that begins at `at`, if it was made as `is` says.
    pub(crate) fn release(&mut self, at: CUdeviceptr, is: impl Fn(Made) -> bool) -> Option<Range> {
        let range = self.ranges.get(&at).filter(|r| is(r.made))?.clone();
        self.ranges.remove(&at);
        if range.made == Made::Allocated {
            self.used -= range.len as u64;
        }
        Some(range)
    }
    /// The ranges `context` still has, let go.
    pub(crate) fn release_all(&mut self, context: u64) -> Vec<Range> {
        let its: Vec<CUdeviceptr> = self
            .ranges
            .iter()
            .filter(|(_, r)| r.context == context && !matches!(r.made, Made::Mapped { .. }))
            .map(|(at, _)| *at)
            .collect();
        its.into_iter().filter_map(|at| self.release(at, |_| true)).collect()
    }

    /// Takes in an address range, whose pages nobody may touch.
    pub(crate) fn reserve(&mut self, pages: DeviceMemory, len: usize) -> CUdeviceptr {
        let at = (pages.address().as_ptr().expose_provenance() as u64).next_multiple_of(GRANULARITY as u64);
        self.reserved.insert(at, (len, pages));
        at
    }
    /// Gives an address range back: refused while something is mapped there, and in part.
    pub(crate) fn unreserve(&mut self, at: CUdeviceptr, len: usize) -> Result<DeviceMemory, No> {
        let whole = self.reserved.get(&at).is_some_and(|(l, _)| *l == len);
        if !whole || self.overlaps(at, len) {
            return Err(No::Invalid);
        }
        self.reserved.remove(&at).map(|(_, pages)| pages).ok_or(No::Invalid)
    }

    /// Takes in an allocation under the number `id`.
    pub(crate) fn create(&mut self, id: u64, memory: DeviceMemory, len: usize, prop: CUmemAllocationProp) -> Result<(), No> {
        self.take(len)?;
        let allocation = Allocation {
            memory,
            len,
            prop,
            holds: 1,
            owned: true,
            imported: false,
        };
        self.allocations.insert(id, allocation);
        Ok(())
    }
    /// Takes in another process's allocation, or holds this process's own once more; answers its
    /// number.
    pub(crate) fn import(&mut self, id: u64, memory: DeviceMemory, prop: CUmemAllocationProp) -> u64 {
        if let Some((id, own)) = self.allocations.iter_mut().find(|(_, a)| a.memory == memory) {
            own.holds += 1;
            return *id;
        }
        let allocation = Allocation {
            len: memory.len(),
            memory,
            prop,
            holds: 1,
            owned: false,
            imported: true,
        };
        self.allocations.insert(id, allocation);
        id
    }
    pub(crate) fn allocation(&self, id: u64) -> Option<&Allocation> {
        self.allocations.get(&id)
    }
    pub(crate) fn retain(&mut self, id: u64) {
        if let Some(a) = self.allocations.get_mut(&id) {
            a.holds += 1;
        }
    }
    /// Lets go of one hold; `Ok` has the memory when it was the last.
    pub(crate) fn unhold(&mut self, id: u64) -> Option<Last> {
        let a = self.allocations.get_mut(&id)?;
        a.holds -= 1;
        if a.holds > 0 {
            return Some(None);
        }
        let a = self.allocations.remove(&id)?;
        if a.owned {
            self.used -= a.len as u64;
        }
        Some(Some(a.memory))
    }

    /// Maps `len` bytes of an allocation from `offset` at `at`, with no access yet.
    pub(crate) fn map(&mut self, at: CUdeviceptr, len: usize, offset: usize, id: u64) -> Result<(), No> {
        let whole = [at, len as u64, offset as u64].iter().all(|n| n.is_multiple_of(GRANULARITY as u64));
        let inside = self.reserved.iter().any(|(start, (size, _))| at >= *start && at - start + len as u64 <= *size as u64);
        let a = self.allocations.get(&id).ok_or(No::Invalid)?;
        let fits = offset.checked_add(len).is_some_and(|end| end <= a.len);
        if len == 0 || !whole || !inside || !fits || self.overlaps(at, len) {
            return Err(No::Invalid);
        }
        let made = Made::Mapped {
            allocation: id,
            access: CUmemAccess_flags::NONE,
        };
        let bytes = Bytes::Device(a.memory.clone());
        self.ranges.insert(
            at,
            Range {
                bytes,
                from: offset,
                len,
                made,
                context: 0,
            },
        );
        self.retain(id);
        Ok(())
    }
    /// The mappings that fill `[at, at + len)` exactly; `None` where they do not.
    fn mapped(&self, at: CUdeviceptr, len: usize) -> Option<Vec<CUdeviceptr>> {
        let end = at.checked_add(len as u64)?;
        let its: Vec<_> = self.ranges.range(at..end).filter(|(_, r)| matches!(r.made, Made::Mapped { .. })).collect();
        let filled: usize = its.iter().map(|(_, r)| r.len).sum();
        (len > 0 && filled == len).then(|| its.iter().map(|(at, _)| **at).collect())
    }
    /// Says what the GPU may do with what is mapped at `[at, at + len)`.
    pub(crate) fn allow(&mut self, at: CUdeviceptr, len: usize, access: CUmemAccess_flags) -> Result<(), No> {
        for at in self.mapped(at, len).ok_or(No::Invalid)? {
            if let Some(Range {
                made: Made::Mapped { access: is, .. },
                ..
            }) = self.ranges.get_mut(&at)
            {
                *is = access;
            }
        }
        Ok(())
    }
    /// Unmaps `[at, at + len)`, whole mappings only; nothing mapped there is no mistake. Answers
    /// the memory nothing holds any more.
    pub(crate) fn unmap(&mut self, at: CUdeviceptr, len: usize) -> Result<Vec<DeviceMemory>, No> {
        if len == 0 || !self.overlaps(at, len) {
            let reserved = self.reserved.iter().any(|(start, (size, _))| at >= *start && at - start + len as u64 <= *size as u64);
            return if reserved && len > 0 { Ok(Vec::new()) } else { Err(No::Invalid) };
        }
        let its = self.mapped(at, len).ok_or(No::Invalid)?;
        let gone = its.iter().filter_map(|at| match self.ranges.remove(at)?.made {
            Made::Mapped { allocation, .. } => Some(allocation),
            _ => None,
        });
        let gone: Vec<u64> = gone.collect();
        Ok(gone.into_iter().filter_map(|id| self.unhold(id).flatten()).collect())
    }
}
