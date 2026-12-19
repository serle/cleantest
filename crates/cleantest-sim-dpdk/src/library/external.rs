//! Memory of the program's own: registered with the EAL, and mapped for a port's device, which
//! reaches it from then until it is unmapped.

use core::{
    ffi::{c_int, c_uint, c_void},
    ptr::NonNull,
};

use cleantest_sim::provider::{Provider, fake};
use devlib_dpdk as dpdk;
use devlib_dpdk::abi::{phys_addr_t, rte_device, rte_iova_t};

use super::{EINVAL, Library, Port, Refused, code, held, records::Records, rte_errno};
use crate::nic::{Bytes, Place};

/// A range mapped for a device.
#[derive(Clone, Debug)]
pub(super) struct Mapping {
    /// The device it is for; `None` where the driver's devices share one container.
    device: Option<usize>,
    start: usize,
    iova: u64,
    len: usize,
    bytes: Bytes,
}

impl Mapping {
    /// A mapping of the process's container, each byte at its own address.
    pub(super) const fn shared(start: usize, len: usize, bytes: Bytes) -> Self {
        Self {
            device: None,
            start,
            iova: start as u64,
            len,
            bytes,
        }
    }
    /// The world forgets the program's bytes; another library's memory is its own.
    pub(super) fn release(self) {
        if let Bytes::Program(memory) = self.bytes {
            memory.release();
        }
    }
    fn place(&self, iova: usize, len: usize) -> Option<Place> {
        let offset = iova.checked_sub(usize::try_from(self.iova).ok()?)?;
        let inside = offset.checked_add(len)? <= self.len;
        if inside { self.bytes.place(self.start + offset, len) } else { None }
    }
}

/// The program's memory, as the library knows it.
#[derive(Clone, Debug, Default)]
pub(super) struct External {
    /// Each registered range: where it starts, and its length.
    registered: Vec<(usize, usize)>,
    /// What devices reach.
    mappings: Vec<Mapping>,
    /// What DPDK believes it mapped in the container.
    records: Records,
}

impl External {
    pub(super) fn add(&mut self, mapping: Mapping) {
        self.mappings.push(mapping);
    }
    /// Whether the container maps a byte of `[at, at + len)`.
    pub(super) fn is_mapped(&self, at: usize, len: usize) -> bool {
        self.container().any(|m| at < m.start + m.len && m.start < at.saturating_add(len))
    }
    /// Takes the container's mappings inside `[at, at + len)` out.
    pub(super) fn take_inside(&mut self, at: usize, len: usize) -> Vec<Mapping> {
        let inside = |m: &mut Mapping| m.device.is_none() && m.start >= at && m.start + m.len <= at.saturating_add(len);
        self.mappings.extract_if(.., inside).collect()
    }
    /// Maps a range in the container for DPDK itself: whether devices do not reach it yet.
    fn record(&mut self, range: (usize, u64, usize), most: usize) -> Result<bool, Refused> {
        self.records.add(range, most)?;
        Ok(!self.is_mapped(range.0, range.2))
    }
    /// Takes a range that DPDK mapped out of the container: what was there, and whether that was
    /// all of it. If not, the record stays.
    fn take_recorded(&mut self, range: (usize, u64, usize)) -> Result<(Vec<Mapping>, bool), Refused> {
        let left = self.records.without(range)?;
        let gone = self.take_inside(range.0, range.2);
        let whole = gone.iter().map(|m| m.len).sum::<usize>() == range.2;
        if whole {
            self.records = left;
        }
        Ok((gone, whole))
    }
    fn container(&self) -> impl Iterator<Item = &Mapping> {
        self.mappings.iter().filter(|m| m.device.is_none())
    }
    /// The bytes a device in the container reaches at the address `iova`.
    pub(super) fn in_container(&self, iova: usize, len: usize) -> Option<Place> {
        self.container().find_map(|m| m.place(iova, len))
    }
    fn holds(&self, at: usize, len: usize) -> bool {
        self.registered.iter().any(|(start, whole)| at >= *start && at.saturating_add(len) <= start + whole)
    }
    /// The bytes `port`'s device reaches at the address `iova`.
    pub(super) fn place(&self, port: &Port, iova: usize, len: usize) -> Option<Place> {
        let mut mine = self.mappings.iter().filter(|m| m.device.is_none_or(|d| d == port.device()));
        mine.find_map(|m| m.place(iova, len))
    }
}

/// Registers the program's pages: `EINVAL` where they are not whole pages, `EEXIST` where some
/// are registered already.
#[fake(entry = dpdk::rte_extmem_register, on = va_addr, convention = rte_errno)]
pub(super) extern "C" fn rte_extmem_register(e: &Provider<'_>, va_addr: *mut c_void, len: usize, iova_addrs: *mut rte_iova_t, n_pages: c_uint, page_sz: usize) -> Result<c_int, Refused> {
    let start = va_addr.addr();
    let whole = start != 0 && len != 0 && page_sz.is_power_of_two() && start.is_multiple_of(page_sz) && len.is_multiple_of(page_sz);
    if !whole || !iova_addrs.is_null() && n_pages as usize != len / page_sz {
        return Err(EINVAL);
    }
    let end = start.checked_add(len).ok_or(EINVAL)?;
    held(e, |l| {
        if !l.environment.is_started() {
            return Err(EINVAL);
        }
        if l.external.registered.iter().any(|(s, n)| start < s + n && *s < end) {
            return Err(code(libc::EEXIST));
        }
        l.external.registered.push((start, len));
        Ok(0)
    })
}

#[fake(entry = dpdk::rte_extmem_unregister, on = va_addr, convention = rte_errno)]
pub(super) extern "C" fn rte_extmem_unregister(e: &Provider<'_>, va_addr: *mut c_void, len: usize) -> Result<c_int, Refused> {
    let range = named(va_addr, len)?;
    held(e, |l| {
        let at = l.external.registered.iter().position(|r| *r == range).ok_or(code(libc::ENOENT))?;
        l.external.registered.remove(at);
        Ok(0)
    })
}

/// `EINVAL` for a range that can be none.
fn named(start: *mut c_void, len: usize) -> Result<(usize, usize), Refused> {
    if start.is_null() || len == 0 { Err(EINVAL) } else { Ok((start.addr(), len)) }
}

/// A range is attached by a secondary process: the one that registered it has it already.
#[fake(entry = dpdk::rte_extmem_attach, on = va_addr, convention = rte_errno)]
pub(super) extern "C" fn rte_extmem_attach(e: &Provider<'_>, va_addr: *mut c_void, len: usize) -> Result<c_int, Refused> {
    let range = named(va_addr, len)?;
    let known = held(e, |l| l.external.registered.contains(&range));
    Err(code(if known { libc::EEXIST } else { libc::ENOENT }))
}

#[fake(entry = dpdk::rte_extmem_detach, on = va_addr, convention = rte_errno)]
pub(super) extern "C" fn rte_extmem_detach(e: &Provider<'_>, va_addr: *mut c_void, len: usize) -> Result<c_int, Refused> {
    let range = named(va_addr, len)?;
    if held(e, |l| l.external.registered.contains(&range)) {
        e.fail("rte_extmem_detach of a range this process registered: it is let go with rte_extmem_unregister");
    }
    Err(code(libc::ENOENT))
}

/// The port of a device: `EINVAL` for another's, and for a range that is not registered.
fn device(l: &Library, dev: *mut rte_device, start: usize, len: usize) -> Result<&Port, Refused> {
    let port = l.ports.iter().flatten().find(|p| p.device() == dev.addr()).ok_or(EINVAL)?;
    if l.external.holds(start, len) { Ok(port) } else { Err(EINVAL) }
}

/// Maps registered memory for a port's device. A card that maps for itself makes a mapping each
/// time it is asked; in the container a range that is mapped already stays as it is.
#[fake(entry = dpdk::rte_dev_dma_map, on = dev, convention = rte_errno)]
pub(super) unsafe extern "C" fn rte_dev_dma_map(e: &Provider<'_>, dev: *mut rte_device, addr: *mut c_void, iova: u64, len: usize) -> Result<c_int, Refused> {
    let (start, _) = named(addr, len)?;
    let at = NonNull::new(addr.cast::<u8>()).ok_or(EINVAL)?;
    let owner = held(e, |l| -> Result<_, Refused> {
        let port = device(l, dev, start, len)?;
        let (owner, most) = (port.mappings_owner(), port.model().mappings);
        let new = match owner {
            Some(_) => true,
            None => l.external.record((start, iova, len), most)?,
        };
        Ok(new.then_some(owner))
    })?;
    let Some(device) = owner else { return Ok(0) };
    let bytes = match e.memories().memory_at(at) {
        // Another simulated library's memory is the world's already.
        Some((memory, _)) => Bytes::World(memory),
        // SAFETY: the caller's promise: the range is its own, and mapped until it is unmapped here.
        None => Bytes::Program(unsafe { e.memories().register_memory(&format!("mapping {start:#x}"), at, len) }),
    };
    let mapping = Mapping { device, start, iova, len, bytes };
    held(e, |l| l.external.mappings.push(mapping));
    Ok(0)
}

#[fake(entry = dpdk::rte_dev_dma_unmap, on = dev, convention = rte_errno)]
pub(super) extern "C" fn rte_dev_dma_unmap(e: &Provider<'_>, dev: *mut rte_device, addr: *mut c_void, iova: u64, len: usize) -> Result<c_int, Refused> {
    let (start, _) = named(addr, len)?;
    let (gone, whole) = held(e, |l| {
        let port = device(l, dev, start, len)?;
        let Some(owner) = port.mappings_owner() else {
            return l.external.take_recorded((start, iova, len));
        };
        // A card that maps for itself goes by the address alone, and takes the newest mapping there.
        let there = |m: &Mapping| m.device == Some(owner) && (m.start..m.start + m.len).contains(&start);
        let newest = l.external.mappings.iter().rposition(there).ok_or(EINVAL)?;
        Ok((vec![l.external.mappings.remove(newest)], true))
    })?;
    gone.into_iter().for_each(Mapping::release);
    if whole { Ok(0) } else { Err(code(libc::EIO)) }
}

/// Physical addresses are for a privileged process, which a simulated program is not.
#[fake(entry = dpdk::rte_mem_virt2phy, on = virt)]
pub(super) extern "C" fn rte_mem_virt2phy(_: &Provider<'_>, virt: *const c_void) -> phys_addr_t {
    let _ = virt;
    u64::MAX
}

/// A device is given the program's own addresses.
#[fake(entry = dpdk::rte_mem_virt2iova, on = virt)]
pub(super) extern "C" fn rte_mem_virt2iova(_: &Provider<'_>, virt: *const c_void) -> rte_iova_t {
    virt.expose_provenance() as u64
}
