//! DPDK's side of memory that both libraries map: [`Sharing`].

use core::{ffi::c_void, ptr};

use cleantest_conformance::Stop;
use devlib_dpdk::{Bound, abi, codes};
use worldports::World;

use super::{
    bench::{Pages, same},
    tables::Eals,
};

/// DPDK with a port behind VFIO, which shares the one IOMMU map of the process with the drive.
pub(crate) struct Sharing<'d, W: World> {
    dpdk: &'d Bound<W, &'static Eals>,
    device: *mut abi::rte_device,
}

impl<'d, W: World> Sharing<'d, W> {
    pub(crate) fn new(dpdk: &'d Bound<W, &'static Eals>) -> Result<Self, Stop> {
        let mut info = abi::rte_eth_dev_info::default();
        // SAFETY: a place for what the port says of itself; DPDK is started.
        let code = unsafe { dpdk.rte_eth_dev_info_get(0, &raw mut info) };
        if code != 0 {
            return Err(Stop::Environment(format!("DPDK has no port: {code}")));
        }
        Ok(Self { dpdk, device: info.device })
    }
    /// What a call that leaves its reason in `rte_errno` answered: the errno, or 0.
    fn answer(&self, code: i32) -> i32 {
        if code == 0 { 0 } else { codes::errno(self.dpdk.world()).unwrap_or(-1) }
    }
    /// Tells DPDK of `pages`, which maps nothing yet.
    pub(crate) fn register(&self, pages: &Pages) -> Result<(), Stop> {
        // SAFETY: whole pages of the case's, which stay until they are unregistered.
        let code = unsafe { self.dpdk.rte_extmem_register(pages.at(0), pages.len(), ptr::null_mut(), 0, 4096) };
        same("DPDK's registration", self.answer(code), 0)
    }
    pub(crate) fn unregister(&self, pages: &Pages) -> Result<(), Stop> {
        // SAFETY: registered by the case, and used by no port.
        let code = unsafe { self.dpdk.rte_extmem_unregister(pages.at(0), pages.len()) };
        same("the end of DPDK's registration", self.answer(code), 0)
    }
    pub(crate) fn map(&self, at: *mut c_void, len: usize) -> i32 {
        // SAFETY: the device is a live port's, and the range is registered with DPDK.
        self.answer(unsafe { self.dpdk.rte_dev_dma_map(self.device, at, at.addr() as u64, len) })
    }
    pub(crate) fn unmap(&self, at: *mut c_void, len: usize) -> i32 {
        // SAFETY: as in `map`; the port uses none of the range.
        self.answer(unsafe { self.dpdk.rte_dev_dma_unmap(self.device, at, at.addr() as u64, len) })
    }
}
