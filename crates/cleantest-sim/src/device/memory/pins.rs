//! The process's pin ledger: pages a device registration holds in place, counted in
//! `VmPin` (`memory_pins()`), refused past `RLIMIT_MEMLOCK` without `CAP_IPC_LOCK`, and refused
//! for memory whose kind no registration takes.
//!
//! ```text
//!  pin(address, len)   the pages under it, charged         VmPin rises
//!                      past the memlock limit              ENOMEM (ib_umem's ENOMEM)
//!                      secret memory                       EFAULT
//!                      a dma-buf's mapping, PFNs           EFAULT
//!  the PinnedPages drops       the pages given back                VmPin falls
//! ```
//!
//! A pin is the device's hold on the pages, not the program's mapping: it outlives a `munmap`
//! (a Vulkan host-pointer import) until the holder drops it.

use core::ptr::NonNull;
use std::{
    io,
    sync::{Arc, Weak},
};

use super::page_size;
use crate::{Process, os::MappingBacking};

/// Pages held in place for a device, given back when it drops.
#[derive(Debug)]
#[must_use = "the pages are unpinned when the pin drops"]
pub struct PinnedPages {
    process: Weak<Process>,
    bytes: u64,
}

impl PinnedPages {
    /// Returns how many bytes it holds: whole pages.
    #[must_use]
    pub const fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Drop for PinnedPages {
    fn drop(&mut self) {
        if let Some(p) = self.process.upgrade() {
            p.state().unpin_bytes(self.bytes);
        }
    }
}

impl Process {
    /// Pins the pages under `[address, address + len)`, charged to this process.
    pub(crate) fn pin(self: &Arc<Self>, address: NonNull<u8>, len: usize) -> io::Result<PinnedPages> {
        if len == 0 {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let page = page_size();
        let start = address.as_ptr().addr();
        let end = start.checked_add(len).and_then(|e| e.checked_next_multiple_of(page));
        let Some(end) = end else { return Err(io::Error::from_raw_os_error(libc::EINVAL)) };
        let first = start / page * page;
        let maps = self.maps.list();
        let refused = maps.iter().filter(|m| m.addr < end && first < m.addr + m.len).find_map(|m| match &m.backing {
            MappingBacking::File { name, .. } if name.starts_with("/secretmem") || name.starts_with("/dmabuf") => Some(name.clone()),
            _ => None,
        });
        if refused.is_some() {
            return Err(io::Error::from_raw_os_error(libc::EFAULT));
        }
        let bytes = (end - first) as u64;
        self.pin_bytes(bytes)
    }
    /// Holds `bytes` pinned for this process; `ENOMEM` or `EPERM` past its `RLIMIT_MEMLOCK`.
    pub(crate) fn pin_bytes(self: &Arc<Self>, bytes: u64) -> io::Result<PinnedPages> {
        self.model().pin_bytes(bytes)?;
        Ok(PinnedPages { process: Arc::downgrade(self), bytes })
    }
}
