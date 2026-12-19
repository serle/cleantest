//! Registered memory: which bytes a key reaches, for whom, and how ([`RdmaNic::reach`]).

use std::collections::BTreeMap;

use cleantest_sim::device::{Agent, DeviceMemory, Outbox, ProgramMemory};
use devlib_ibverbs::abi::{ibv_access_flags as Access, ibv_mr, ibv_mw, ibv_mw_type};

use super::{Errno, RdmaNic};
use crate::object::Object;

/// The bytes a registration is of.
#[derive(Clone, Debug)]
pub(crate) enum Bytes {
    /// The program's own.
    Program(ProgramMemory),
    /// A device's, named by a dma-buf, from this offset.
    Device(DeviceMemory, usize),
}

impl Bytes {
    fn read(&self, offset: usize, into: &mut [u8]) {
        match self {
            Self::Program(memory) => memory.read_bytes(offset, into),
            Self::Device(memory, from) => memory.by(Agent::Card).read_bytes(from + offset, into),
        }
    }
    fn write(&self, offset: usize, from: &[u8]) {
        match self {
            Self::Program(memory) => memory.write_bytes(offset, from),
            Self::Device(memory, at) => memory.by(Agent::Card).write_bytes(at + offset, from),
        }
    }
}

impl Bytes {
    fn word(&self, offset: usize) -> u64 {
        match self {
            Self::Program(memory) => memory.read_u64(offset),
            Self::Device(memory, from) => memory.read_u64(from + offset),
        }
    }
    fn exchange(&self, offset: usize, was: u64, new: u64) -> Result<u64, u64> {
        match self {
            Self::Program(memory) => memory.compare_exchange_u64(offset, was, new),
            Self::Device(memory, from) => memory.compare_exchange_u64(from + offset, was, new),
        }
    }
}

/// A registration.
#[derive(Debug)]
pub(crate) struct Region {
    object: Object<ibv_mr>,
    domain: usize,
    bytes: Bytes,
    iova: u64,
    len: u64,
    access: Access,
    key: u32,
}

impl Region {
    pub(super) const fn domain(&self) -> usize {
        self.domain
    }
}

/// A type 2 memory window.
#[derive(Debug)]
pub(crate) struct Window {
    _object: Object<ibv_mw>,
    domain: usize,
    /// The key it last had: its upper 24 bits are the window's, the low byte the program's tag.
    key: u32,
    bound: Option<Binding>,
}

impl Window {
    pub(super) const fn domain(&self) -> usize {
        self.domain
    }
}

#[derive(Debug)]
struct Binding {
    /// `None` once the registration was let go.
    region: Option<usize>,
    /// The pair it was bound through, which alone it serves.
    pair: u32,
    iova: u64,
    len: u64,
    access: Access,
}

/// A registration asked for.
#[derive(Debug)]
pub(crate) struct Wanted {
    pub(crate) domain: usize,
    pub(crate) bytes: Bytes,
    /// The program's address of the first byte; 0 for a dma-buf.
    pub(crate) address: usize,
    pub(crate) iova: u64,
    pub(crate) len: usize,
    pub(crate) access: Access,
}

/// Bytes a key was found to reach.
#[derive(Clone, Debug)]
pub(crate) struct Reach {
    bytes: Bytes,
    offset: usize,
    len: usize,
}

impl Reach {
    /// Copies the bytes out.
    pub(crate) fn read(&self) -> Vec<u8> {
        let mut bytes = vec![0; self.len];
        self.bytes.read(self.offset, &mut bytes);
        bytes
    }
    /// Copies `from` in, at the start.
    pub(crate) fn write(&self, from: &[u8]) {
        self.bytes.write(self.offset, &from[..from.len().min(self.len)]);
    }
    /// The 8 bytes at the start, read in one go.
    pub(super) fn word(&self) -> u64 {
        self.bytes.word(self.offset)
    }
    /// Stores the 8 bytes at the start in one go, whatever they are by now.
    pub(super) fn set_word(&self, new: u64) {
        let mut was = self.word();
        while let Err(now) = self.bytes.exchange(self.offset, was, new) {
            was = now;
        }
    }
    pub(crate) const fn len(&self) -> usize {
        self.len
    }
}

/// `[addr, addr + len)` inside `[start, start + whole)`: its offset.
fn inside(start: u64, whole: u64, addr: u64, len: u64) -> Option<u64> {
    let offset = addr.checked_sub(start)?;
    (offset.checked_add(len)? <= whole).then_some(offset)
}

/// How far `addr` lies into the registration that `key` names or whose window it does, counted from
/// the multiple of 8 its start is at or after: the same wherever an allocator put the memory, and
/// no line counted from it ends inside an aligned word. 0 for a key that names nothing.
pub(super) fn into_registration(regions: &BTreeMap<usize, Region>, windows: &BTreeMap<usize, Window>, key: u32, addr: u64) -> u64 {
    let bound = || windows.values().find(|w| w.key == key)?.bound.as_ref()?.region;
    let region = regions.values().find(|r| r.key == key).or_else(|| regions.get(&bound()?));
    region.map_or(0, |r| addr.wrapping_sub(r.iova).wrapping_add(r.iova % 8))
}

impl RdmaNic {
    /// Registers memory. `EINVAL` for a domain the library does not have, for remote writes
    /// without `LOCAL_WRITE`, and for an address the card is to know it by that is not as far
    /// into a page.
    pub(crate) fn register(&mut self, wanted: Wanted, out: &mut Outbox<'_, Self>) -> Result<*mut ibv_mr, Errno> {
        self.alive()?;
        let Wanted {
            domain,
            bytes,
            address,
            iova,
            len,
            access,
        } = wanted;
        let remote_writes = Access::REMOTE_WRITE | Access::REMOTE_ATOMIC;
        let writable = access.bits() & Access::LOCAL_WRITE.bits() != 0;
        if access.bits() & remote_writes.bits() != 0 && !writable {
            return Err(libc::EINVAL);
        }
        if matches!(bytes, Bytes::Program(_)) && iova & 0xfff != address as u64 & 0xfff {
            return Err(libc::EINVAL);
        }
        self.domain(domain)?.users += 1;
        let key = self.new_key(out);
        let handle = self.handle();
        let (context, pd) = self.domain_ptrs(domain);
        let object = Object::new(ibv_mr {
            context,
            pd,
            addr: core::ptr::with_exposed_provenance_mut(address),
            length: len,
            handle,
            lkey: key,
            rkey: key,
        });
        let at = object.as_ptr();
        let region = Region {
            domain,
            bytes,
            iova,
            len: len as u64,
            access,
            key,
            object,
        };
        self.regions.insert(region.object.at(), region);
        Ok(at)
    }

    /// Lets a registration go. A window bound to it stays bound, and reaches nothing.
    pub(crate) fn deregister(&mut self, region: usize) -> Result<Bytes, Errno> {
        let gone = self.regions.remove(&region).ok_or(libc::EINVAL)?;
        for bound in self.windows.values_mut().filter_map(|w| w.bound.as_mut()).filter(|b| b.region == Some(region)) {
            bound.region = None;
        }
        self.domain(gone.domain)?.users -= 1;
        self.spare_key(gone.key);
        Ok(gone.bytes)
    }

    /// Makes a window. `EOPNOTSUPP` where the model has none of type 2, and for type 1.
    pub(crate) fn allocate_window(&mut self, domain: usize, kind: ibv_mw_type, out: &mut Outbox<'_, Self>) -> Result<*mut ibv_mw, Errno> {
        self.alive()?;
        if !self.model.windows || kind != ibv_mw_type::TYPE_2 {
            return Err(libc::EOPNOTSUPP);
        }
        self.domain(domain)?.users += 1;
        let key = self.new_key(out);
        let handle = self.handle();
        let (context, pd) = self.domain_ptrs(domain);
        let object = Object::new(ibv_mw {
            context,
            pd,
            rkey: key,
            handle,
            r#type: kind,
        });
        let at = object.as_ptr();
        self.windows.insert(
            object.at(),
            Window {
                _object: object,
                domain,
                key,
                bound: None,
            },
        );
        Ok(at)
    }

    /// Frees a window, bound or not.
    pub(crate) fn free_window(&mut self, window: usize) -> Result<(), Errno> {
        let gone = self.windows.remove(&window).ok_or(libc::EINVAL)?;
        self.domain(gone.domain)?.users -= 1;
        Ok(())
    }

    /// Binds `window` to `[iova, iova + len)` of `region` under `key`; whether the card did.
    #[expect(clippy::too_many_arguments, reason = "each is a field of the one request")]
    pub(super) fn bind(&mut self, pair: u32, domain: usize, window: usize, region: usize, key: u32, (iova, len): (u64, u64), access: Access) -> bool {
        let may = self.regions.get(&region).is_some_and(|r| {
            let writes = access.bits() & (Access::REMOTE_WRITE | Access::REMOTE_ATOMIC).bits() == 0 || r.access.bits() & Access::LOCAL_WRITE.bits() != 0;
            r.domain == domain && r.access.bits() & Access::MW_BIND.bits() != 0 && writes && inside(r.iova, r.len, iova, len).is_some()
        });
        let Some(w) = self.windows.get_mut(&window).filter(|w| w.domain == domain) else { return false };
        // A bound window is invalidated before it is bound again, and keeps its index.
        if !may || w.bound.is_some() || w.key >> 8 != key >> 8 {
            return false;
        }
        w.key = key;
        w.bound = Some(Binding {
            region: Some(region),
            pair,
            iova,
            len,
            access,
        });
        true
    }

    /// Takes the reach of every window bound through `pair` away.
    pub(super) fn unbind(&mut self, pair: u32) {
        for w in self.windows.values_mut() {
            w.bound.take_if(|b| b.pair == pair);
        }
    }

    /// Takes a window's reach away by its key; whether a window was bound under it.
    pub(super) fn invalidate(&mut self, domain: usize, key: u32) -> bool {
        let found = self.windows.values_mut().find(|w| w.domain == domain && w.key == key && w.bound.is_some());
        found.is_some_and(|w| w.bound.take().is_some())
    }

    /// The `len` bytes at `addr` that `key` reaches in `domain` for all of `need`; `None` where it
    /// does not. A window serves the pair it was bound through, and a local key is never one.
    pub(super) fn reach(&self, pair: u32, domain: usize, key: u32, (addr, len): (u64, u64), need: Access) -> Option<Reach> {
        let grants = |has: Access| has.bits() & need.bits() == need.bits();
        let found = |region: &Region| {
            let offset = inside(region.iova, region.len, addr, len)?;
            Some(Reach {
                bytes: region.bytes.clone(),
                offset: usize::try_from(offset).ok()?,
                len: usize::try_from(len).ok()?,
            })
        };
        if let Some(region) = self.regions.values().find(|r| r.key == key) {
            return if region.domain == domain && grants(region.access) { found(region) } else { None };
        }
        let window = self.windows.values().find(|w| w.key == key && w.domain == domain)?;
        let bound = window.bound.as_ref().filter(|b| b.pair == pair && grants(b.access))?;
        inside(bound.iova, bound.len, addr, len)?;
        found(self.regions.get(&bound.region?)?)
    }

    fn domain_ptrs(&self, domain: usize) -> (*mut devlib_ibverbs::abi::ibv_context, *mut devlib_ibverbs::abi::ibv_pd) {
        let Some(d) = self.domains.get(&domain) else {
            return (core::ptr::null_mut(), core::ptr::null_mut());
        };
        let pd = d.object.as_ptr();
        // SAFETY: the card owns the structure, which is live.
        (unsafe { (*pd).context }, pd)
    }
}
