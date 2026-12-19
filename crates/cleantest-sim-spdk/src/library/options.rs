//! The options of a controller and of a queue pair: their defaults, and structures of other sizes.

use core::{ffi::c_char, mem::size_of, ptr};

use cleantest_sim::provider::{Provider, fake};
use devlib_spdk as spdk;
use devlib_spdk::abi::{spdk_nvme_cc_css, spdk_nvme_ctrlr, spdk_nvme_ctrlr_opts, spdk_nvme_io_qpair_opts};

use super::drives::controller;

/// The options a program is given to start from. The host they name is the program's machine.
pub(super) fn defaults(e: &Provider<'_>) -> spdk_nvme_ctrlr_opts {
    let id = e.machine_id();
    let host = u128::from_str_radix(&id, 16).unwrap_or_default();
    let mut hostnqn: [c_char; 224] = [0; 224];
    let [a, b, c, d, f] = [0..8, 8..12, 12..16, 16..20, 20..32].map(|part| &id[part]);
    let name = format!("nqn.2014-08.org.nvmexpress:uuid:{a}-{b}-{c}-{d}-{f}");
    for (to, from) in hostnqn.iter_mut().zip(name.bytes()) {
        *to = from.cast_signed();
    }
    spdk_nvme_ctrlr_opts {
        num_io_queues: 1024,
        keep_alive_timeout_ms: 10_000,
        transport_retry_count: 4,
        io_queue_size: 256,
        hostnqn,
        io_queue_requests: 512,
        extended_host_id: host.to_be_bytes(),
        // Whatever the controller has: one past the last of the sets.
        command_set: spdk_nvme_cc_css(8),
        admin_timeout_ms: 30_000,
        admin_queue_size: 32,
        opts_size: size_of::<spdk_nvme_ctrlr_opts>(),
        fabrics_connect_timeout_us: 500_000,
        dhchap_digests: 0b1110,
        dhchap_dhgroups: 0b11_1111,
        ..spdk_nvme_ctrlr_opts::default()
    }
}

/// Copies what fits in `size` bytes of `from`.
///
/// # Safety
///
/// `into` is valid for a write, and `from` for a read, of the smaller of `size` bytes and a `T`.
unsafe fn copy_front<T>(from: *const T, into: *mut T, size: usize) {
    let len = size.min(size_of::<T>());
    // SAFETY: by the contract; both are plain C structures.
    unsafe { ptr::copy_nonoverlapping(from.cast::<u8>(), into.cast::<u8>(), len) };
}

/// The program's options over the defaults: a shorter structure leaves the rest as it is.
///
/// # Safety
///
/// `opts` is null or valid for a read of `size` bytes.
pub(super) unsafe fn over_defaults<T>(opts: *const T, size: usize, mut defaults: T) -> T {
    if !opts.is_null() {
        // SAFETY: by the contract; `defaults` is whole.
        unsafe { copy_front(opts, &raw mut defaults, size) };
    }
    defaults
}

#[fake(entry = spdk::spdk_nvme_ctrlr_get_default_ctrlr_opts)]
pub(super) unsafe extern "C" fn spdk_nvme_ctrlr_get_default_ctrlr_opts(e: &Provider<'_>, opts: *mut spdk_nvme_ctrlr_opts, opts_size: usize) {
    let ours = spdk_nvme_ctrlr_opts { opts_size, ..defaults(e) };
    // SAFETY: valid for a write of the size the caller says.
    unsafe { copy_front(&raw const ours, opts, opts_size) };
}

/// A queue pair's defaults are its controller's.
pub(super) fn pair_defaults(entries: u32, requests: u32, opts_size: usize) -> spdk_nvme_io_qpair_opts {
    spdk_nvme_io_qpair_opts {
        io_queue_size: entries,
        io_queue_requests: requests,
        opts_size,
        ..spdk_nvme_io_qpair_opts::default()
    }
}

#[fake(entry = spdk::spdk_nvme_ctrlr_get_default_io_qpair_opts, on = ctrlr)]
pub(super) unsafe extern "C" fn spdk_nvme_ctrlr_get_default_io_qpair_opts(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr, opts: *mut spdk_nvme_io_qpair_opts, opts_size: usize) {
    let Some((entries, requests)) = controller(e, ctrlr, |c| (c.entries, c.requests)) else { return };
    let ours = pair_defaults(entries, requests, opts_size);
    // SAFETY: valid for a write of the size the caller says.
    unsafe { copy_front(&raw const ours, opts, opts_size) };
}
