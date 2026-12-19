//! What a controller and its namespace say of themselves.

use std::sync::Arc;

use cleantest_sim::provider::{Provider, fake};
use devlib_spdk as spdk;
use devlib_spdk::abi::{spdk_nvme_ctrlr, spdk_nvme_ctrlr_data, spdk_nvme_ns, spdk_nvme_ns_data, spdk_nvme_ns_flags as flags};

use super::{
    BARE, Refused,
    drives::{controller, namespace, namespace_of},
};
use crate::drive::Facts;

/// The one namespace there is.
const ONLY: u32 = 1;

/// Writes `text` into a field of plain letters, with blanks after it.
fn letters<const N: usize>(text: &str) -> [i8; N] {
    let mut field = [b' '.cast_signed(); N];
    for (to, from) in field.iter_mut().zip(text.bytes()) {
        *to = from.cast_signed();
    }
    field
}

/// The controller's answer to an identify command.
pub(super) fn identify(facts: &Facts, nqn: &str) -> spdk_nvme_ctrlr_data {
    let mut data = spdk_nvme_ctrlr_data::default();
    (data.vid, data.ssvid) = (facts.vendor, facts.vendor);
    (data.sn, data.mn, data.fr) = (letters(&facts.serial), letters(&facts.model), *b"1.0     ");
    // In pages of 4 KiB, as a power of two.
    data.mdts = u8::try_from((facts.transfer / 4096).ilog2()).expect("invariant: below 32");
    (data.cntlid, data.ver, data.nn) = (1, 0x0001_0400, ONLY);
    data.vwc = u8::from(facts.cache);
    let mut name = [0; 256];
    for (to, from) in name.iter_mut().zip(nqn.bytes()) {
        *to = from;
    }
    data.subnqn = name;
    data
}

/// The namespace's, with one format.
pub(super) fn identify_namespace(facts: &Facts) -> spdk_nvme_ns_data {
    let mut data = spdk_nvme_ns_data::default();
    (data.nsze, data.ncap, data.nuse) = (facts.blocks, facts.blocks, facts.blocks);
    data.lbaf[0] = facts.block_size.ilog2() << 16;
    data
}

#[fake(entry = spdk::spdk_nvme_ctrlr_get_data, on = ctrlr)]
pub(super) extern "C" fn spdk_nvme_ctrlr_get_data(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) -> *const spdk_nvme_ctrlr_data {
    controller(e, ctrlr, |c| Arc::as_ptr(&c.data)).unwrap_or_default()
}

#[fake(entry = spdk::spdk_nvme_ctrlr_get_first_active_ns, on = ctrlr)]
pub(super) extern "C" fn spdk_nvme_ctrlr_get_first_active_ns(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) -> u32 {
    controller(e, ctrlr, |_| ONLY).unwrap_or_default()
}

#[fake(entry = spdk::spdk_nvme_ctrlr_get_next_active_ns, on = ctrlr)]
pub(super) extern "C" fn spdk_nvme_ctrlr_get_next_active_ns(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr, prev_nsid: u32) -> u32 {
    let _ = prev_nsid;
    controller(e, ctrlr, |_| 0).unwrap_or_default()
}

#[fake(entry = spdk::spdk_nvme_ctrlr_get_ns, on = ctrlr)]
pub(super) extern "C" fn spdk_nvme_ctrlr_get_ns(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr, ns_id: u32) -> Result<*mut spdk_nvme_ns, Refused> {
    controller(e, ctrlr, |_| ()).ok_or(BARE)?;
    if ns_id == ONLY { Ok(namespace_of(ctrlr.addr())) } else { Err(BARE) }
}

/// One fact of the namespace's.
fn fact<R: Default>(e: &Provider<'_>, ns: *mut spdk_nvme_ns, f: impl FnOnce(&Facts) -> R) -> R {
    namespace(e, ns, |_, c| f(&c.facts)).unwrap_or_default()
}

#[fake(entry = spdk::spdk_nvme_ns_get_id, on = ns)]
pub(super) extern "C" fn spdk_nvme_ns_get_id(e: &Provider<'_>, ns: *mut spdk_nvme_ns) -> u32 {
    fact(e, ns, |_| ONLY)
}

#[fake(entry = spdk::spdk_nvme_ns_get_sector_size, on = ns)]
pub(super) extern "C" fn spdk_nvme_ns_get_sector_size(e: &Provider<'_>, ns: *mut spdk_nvme_ns) -> u32 {
    fact(e, ns, |f| f.block_size)
}

#[fake(entry = spdk::spdk_nvme_ns_get_num_sectors, on = ns)]
pub(super) extern "C" fn spdk_nvme_ns_get_num_sectors(e: &Provider<'_>, ns: *mut spdk_nvme_ns) -> u64 {
    fact(e, ns, |f| f.blocks)
}

#[fake(entry = spdk::spdk_nvme_ns_get_max_io_xfer_size, on = ns)]
pub(super) extern "C" fn spdk_nvme_ns_get_max_io_xfer_size(e: &Provider<'_>, ns: *mut spdk_nvme_ns) -> u32 {
    fact(e, ns, |f| f.transfer)
}

#[fake(entry = spdk::spdk_nvme_ns_get_flags, on = ns)]
pub(super) extern "C" fn spdk_nvme_ns_get_flags(e: &Provider<'_>, ns: *mut spdk_nvme_ns) -> u32 {
    fact(e, ns, |f| if f.cache { flags::FLUSH_SUPPORTED.0 } else { 0 })
}

#[fake(entry = spdk::spdk_nvme_ns_get_data, on = ns)]
pub(super) extern "C" fn spdk_nvme_ns_get_data(e: &Provider<'_>, ns: *mut spdk_nvme_ns) -> *const spdk_nvme_ns_data {
    namespace(e, ns, |_, c| Arc::as_ptr(&c.namespace)).unwrap_or_default()
}
