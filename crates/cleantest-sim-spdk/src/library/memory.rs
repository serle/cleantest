//! Memory a device may be given: the env layer's own, and the program's, registered.

use core::{
    ffi::{c_int, c_void},
    mem,
    num::NonZeroUsize,
    ptr::{self, NonNull},
};
use std::collections::BTreeMap;

use cleantest_sim::{
    device::DeviceMemory,
    provider::{Provider, fake},
};
use cleantest_sim_dpdk::eal;
use devlib_spdk as spdk;
use devlib_spdk::abi::SPDK_VTOPHYS_ERROR;

use super::{BARE, EBUSY, EINVAL, ERANGE, Refused, held};
use crate::drive::Piece;

/// What is registered is whole pages of this size.
const PAGE: usize = 4096;
/// No allocation is aligned to less than a cache line.
const LINE: usize = 64;
/// The most one world is given in huge pages.
const HUGE_PAGES: usize = 4 << 30;
/// One past the last address a program may have.
const ADDRESSES: usize = 1 << 48;

/// The memory the env layer knows.
#[derive(Clone, Debug, Default)]
pub(super) struct Memory {
    /// Its own, by address: the pages each allocation is in, and its length.
    allocated: BTreeMap<usize, (DeviceMemory, usize)>,
    /// The program's, as it was registered: where each range starts, and its length.
    registered: BTreeMap<usize, usize>,
    /// Where they start, in the order they were registered in.
    order: Vec<usize>,
}

impl Memory {
    /// Forgets every registered range.
    pub(super) fn take_registered(&mut self) -> BTreeMap<usize, usize> {
        self.order.clear();
        mem::take(&mut self.registered)
    }
    /// Where the known range that holds `at` ends.
    fn end_of(&self, at: usize) -> Option<usize> {
        let registered = self.registered.range(..=at).next_back().map(|(start, len)| start + len);
        let allocated = self.allocated.range(..=at).next_back().map(|(start, (_, len))| start + len);
        registered.filter(|end| at < *end).or_else(|| allocated.filter(|end| at < *end))
    }
    /// Where the memory known without a gap from `at` ends.
    fn run_from(&self, at: usize) -> Option<usize> {
        let mut end = self.end_of(at)?;
        while let Some(next) = self.end_of(end) {
            end = next;
        }
        Some(end)
    }
    /// Whether a byte of `[at, at + len)` is known.
    fn knows(&self, at: usize, len: usize) -> bool {
        let before = |end: Option<usize>| end.is_some_and(|end| end > at);
        before(self.registered.range(..at + len).next_back().map(|(start, len)| start + len)) || before(self.allocated.range(..at + len).next_back().map(|(start, (pages, _))| start + pages.len()))
    }
    /// What the range at `at` is, to its end: the env layer's own pages, or `None` for a range of
    /// the program's; and how many bytes are left in it.
    fn range_at(&self, at: usize) -> Option<(Option<(DeviceMemory, usize)>, usize)> {
        let own = self.allocated.range(..=at).next_back().filter(|(start, (_, len))| at < *start + len);
        if let Some((start, (pages, len))) = own {
            let offset = at - pages.address().addr().get();
            return Some((Some((pages.clone(), offset)), start + len - at));
        }
        self.registered
            .range(..=at)
            .next_back()
            .map(|(start, len)| start + len)
            .filter(|end| at < *end)
            .map(|end| (None, end - at))
    }
    fn is_start(&self, at: usize) -> bool {
        self.registered.contains_key(&at)
    }
    /// Takes `[at, at + len)` back: whole ranges, each as it was registered.
    fn unregister(&mut self, at: usize, len: usize) -> Result<(), Refused> {
        let inside = |m: &Self, at: usize| m.registered.range(..=at).next_back().is_some_and(|(start, len)| at < start + len);
        if inside(self, at) && !self.is_start(at) {
            return Err(ERANGE);
        }
        let (mut next, end) = (at, at + len);
        while next < end {
            next += self.registered.get(&next).ok_or(EINVAL)?;
        }
        if next != end {
            return Err(ERANGE);
        }
        self.registered.retain(|start, _| *start < at || *start >= end);
        self.order.retain(|start| *start < at || *start >= end);
        Ok(())
    }
}

/// The bytes a drive on the bus is given for `[at, at + len)`: `None` where the driver does not
/// know them all, or they do not start on a double word.
pub(super) fn pieces(e: &Provider<'_>, at: usize, len: usize) -> Option<Vec<Piece>> {
    let (mut next, end) = (at, at.checked_add(len)?);
    if !at.is_multiple_of(4) || held(e, |l| l.layer.no_addresses) {
        return None;
    }
    let mut pieces = Vec::new();
    while next < end {
        let (own, left) = held(e, |l| l.memory.range_at(next))?;
        let here = left.min(end - next);
        pieces.push(match own {
            Some((pages, offset)) => Piece::Own(pages, offset..offset + here),
            None => eal::reach(e, next, here).map_or(Piece::Nowhere(here), |there| Piece::Mapped(there, here)),
        });
        next += here;
    }
    Some(pieces)
}

/// Maps one range for the drives on the bus; whether nobody had mapped it before.
fn map(e: &Provider<'_>, start: usize, len: usize) -> bool {
    let at = NonNull::new(ptr::with_exposed_provenance_mut::<u8>(start));
    let Some((at, len)) = at.zip(NonZeroUsize::new(len)) else { return false };
    // SAFETY: the program registered the range, and promised that it stays until it is
    // unregistered, which unmaps it.
    unsafe { eal::map(e, at, len) }.is_ok()
}

/// The registered ranges, in the order they were registered in.
fn in_order(e: &Provider<'_>) -> Vec<(usize, usize)> {
    held(e, |l| l.memory.order.iter().map(|start| (*start, l.memory.registered[start])).collect())
}

/// Maps every registered range as the first drive comes, in the order they were registered in. It
/// stops at the first that another library had mapped: no drive reaches those behind it, and the
/// drive comes all the same.
pub(super) fn map_registered(e: &Provider<'_>) {
    let _ = in_order(e).into_iter().all(|(start, len)| map(e, start, len));
}

/// Unmaps every registered range as the last drive goes, whoever mapped it.
pub(super) fn unmap_registered(e: &Provider<'_>) {
    for (start, len) in in_order(e) {
        unmap(e, start, len);
    }
}

fn unmap(e: &Provider<'_>, start: usize, len: usize) {
    if let Some(len) = NonZeroUsize::new(len) {
        eal::unmap(e, start, len);
    }
}

/// Allocates zeroed memory: each allocation has pages of its own, gone once it is freed.
#[fake(entry = spdk::spdk_zmalloc)]
pub(super) extern "C" fn spdk_zmalloc(e: &Provider<'_>, size: usize, align: usize, unused: *mut u64, numa_id: c_int, flags: u32) -> Result<*mut c_void, Refused> {
    let _ = numa_id;
    let align = align.max(LINE);
    if flags == 0 || !unused.is_null() || size == 0 || !align.is_power_of_two() || !eal::is_started(e) {
        return Err(BARE);
    }
    // The pages themselves start on a page: more than that is made by leaving some out.
    let spare = if align > PAGE { align } else { 0 };
    let room = size.checked_add(spare).ok_or(BARE)?;
    let (used, most) = held(e, |l| (l.memory.allocated.values().map(|(_, len)| len).sum::<usize>(), l.layer.most.unwrap_or(HUGE_PAGES)));
    if room > most.saturating_sub(used) {
        return Err(BARE);
    }
    let pages = e.memories().map_memory("SPDK's memory", room);
    let first = pages.address().as_ptr();
    let at = first.map_addr(|at| at.next_multiple_of(align));
    held(e, |l| l.memory.allocated.insert(at.addr(), (pages, size)));
    Ok(at.cast())
}

#[fake(entry = spdk::spdk_free, on = buf)]
pub(super) extern "C" fn spdk_free(e: &Provider<'_>, buf: *mut c_void) {
    if buf.is_null() {
        return;
    }
    match held(e, |l| l.memory.allocated.remove(&buf.addr())) {
        Some((pages, _)) => pages.retire(),
        None => e.fail(format!("spdk_free of {buf:p}, which spdk_zmalloc never gave or took back already")),
    }
}

/// A range that may be registered: whole pages, at an address a program may have.
fn pages(at: *mut c_void, len: usize) -> Result<usize, Refused> {
    let start = at.addr();
    let whole = start.is_multiple_of(PAGE) && len.is_multiple_of(PAGE);
    if whole && start.checked_add(len).is_some_and(|end| end <= ADDRESSES) {
        Ok(start)
    } else {
        Err(EINVAL)
    }
}

/// Registers the program's pages: `EBUSY` where some are known already.
#[fake(entry = spdk::spdk_mem_register, on = vaddr)]
pub(super) unsafe extern "C" fn spdk_mem_register(e: &Provider<'_>, vaddr: *mut c_void, len: usize) -> Result<c_int, Refused> {
    let start = pages(vaddr, len)?;
    if len == 0 {
        return Ok(0);
    }
    NonNull::new(vaddr).ok_or(EINVAL)?;
    vaddr.expose_provenance();
    let on_the_bus = held(e, |l| {
        if l.memory.knows(start, len) {
            return Err(EBUSY);
        }
        l.memory.registered.insert(start, len);
        l.memory.order.push(start);
        Ok(l.drives.on_the_bus() > 0)
    })?;
    if on_the_bus {
        // Where another library has mapped it the driver says so in its log, and goes on.
        map(e, start, len);
    }
    Ok(0)
}

#[fake(entry = spdk::spdk_mem_unregister, on = vaddr)]
pub(super) extern "C" fn spdk_mem_unregister(e: &Provider<'_>, vaddr: *mut c_void, len: usize) -> Result<c_int, Refused> {
    let start = pages(vaddr, len)?;
    let on_the_bus = held(e, |l| l.memory.unregister(start, len).map(|()| l.drives.on_the_bus() > 0))?;
    if on_the_bus {
        unmap(e, start, len);
    }
    Ok(0)
}

/// A device is given the program's own addresses; a layer that started without the PCI bus has none
/// to give. One over the program's environment has them, whatever that was started with.
#[fake(entry = spdk::spdk_vtophys, on = buf)]
pub(super) unsafe extern "C" fn spdk_vtophys(e: &Provider<'_>, buf: *const c_void, size: *mut u64) -> Result<u64, Refused> {
    let at = buf.addr();
    let end = held(e, |l| if l.layer.is_up() && !l.layer.no_addresses { l.memory.run_from(at) } else { None });
    let end = end.ok_or(BARE)?;
    // SAFETY: null, or valid for a read and a write, by the caller's promise.
    if let Some(size) = unsafe { size.as_mut() } {
        *size = (*size).min((end - at) as u64);
    }
    let address = buf.expose_provenance() as u64;
    debug_assert_ne!(address, SPDK_VTOPHYS_ERROR, "no known memory is there");
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::{EINVAL, ERANGE, Memory};

    #[test]
    fn ranges_are_taken_back_whole() {
        let mut memory = Memory::default();
        memory.registered.extend([(0x1000, 0x2000), (0x3000, 0x1000), (0x8000, 0x1000)]);
        assert!(memory.knows(0x2000, 0x1000) && !memory.knows(0x4000, 0x4000) && memory.knows(0x4000, 0x4001));
        assert_eq!(memory.run_from(0x2800), Some(0x4000));
        for (at, len, why) in [(0x2000, 0x1000, ERANGE), (0x1000, 0x1000, ERANGE), (0x4000, 0x1000, EINVAL), (0x1000, 0x4000, EINVAL)] {
            assert_eq!(memory.unregister(at, len), Err(why), "{at:#x} + {len:#x}");
        }
        assert_eq!(memory.registered.len(), 3, "a refusal takes nothing");
        assert_eq!(memory.unregister(0x1000, 0x3000), Ok(()));
        assert_eq!(memory.registered.into_iter().collect::<Vec<_>>(), [(0x8000, 0x1000)]);
    }
}
