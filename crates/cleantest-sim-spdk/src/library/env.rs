//! The env layer's one start: with DPDK's environment under it, or over the one the program
//! started.

use core::{
    ffi::{CStr, c_char, c_int},
    mem::{self, offset_of},
    slice,
};

use cleantest_sim::provider::{Provider, fake};
use cleantest_sim_dpdk::eal;
use devlib_spdk as spdk;
use devlib_spdk::abi::{spdk_env_opts, spdk_pci_addr};

use super::{BARE, EINVAL, Refused, held};

/// The env layer of one world.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Layer {
    up: bool,
    /// It started DPDK's environment itself.
    owns: bool,
    /// It was told to leave the PCI bus alone, so it has no address for a device.
    pub(super) no_addresses: bool,
    /// The most memory it gives out, in bytes; `None` where huge pages are there for the asking.
    pub(super) most: Option<usize>,
}

impl Layer {
    pub(super) const fn is_up(self) -> bool {
        self.up
    }
}

/// # Safety
///
/// `text` is null or a C string.
unsafe fn word(text: *const c_char) -> Option<String> {
    // SAFETY: by the contract.
    (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned())
}

/// Fills the options with their defaults, whole, and keeps the size it finds.
#[fake(entry = spdk::spdk_env_opts_init)]
pub(super) unsafe extern "C" fn spdk_env_opts_init(_: &Provider<'_>, opts: *mut spdk_env_opts) {
    if opts.is_null() {
        return;
    }
    // SAFETY: valid for a read of its size field, by the caller's promise.
    let opts_size = unsafe { (*opts).opts_size };
    let defaults = spdk_env_opts {
        name: c"spdk".as_ptr(),
        core_mask: c"0x1".as_ptr(),
        shm_id: -1,
        mem_channel: -1,
        main_core: -1,
        mem_size: -1,
        base_virtaddr: 0x2000_0000_0000,
        opts_size,
        ..spdk_env_opts::default()
    };
    // SAFETY: valid for a write of the whole structure, whatever its size field says.
    unsafe { opts.write(defaults) };
}

/// The options, as DPDK's arguments: `None` for options that contradict each other.
///
/// # Safety
///
/// Every string and array `opts` points at is valid.
unsafe fn arguments(opts: &spdk_env_opts) -> Option<Vec<String>> {
    let huge = [opts.hugepage_single_segments, opts.unlink_hugepage, !opts.hugedir.is_null()];
    // SAFETY: each of its strings is null or a C string, by the contract.
    let word = |text| unsafe { word(text) };
    let (mask, map) = (word(opts.core_mask), word(opts.lcore_map));
    let (iova, context) = (word(opts.iova_mode), word(opts.env_context.cast::<c_char>().cast_const()));
    let mut args = match (mask, map) {
        (None, Some(map)) => vec![format!("--lcores={map}")],
        (Some(mask), None) if mask.starts_with('-') => vec![mask],
        (Some(mask), None) => match mask.strip_prefix('[') {
            Some(list) => vec![format!("-l {}", list.trim_end_matches(']'))],
            None => vec![format!("-c {mask}")],
        },
        _ => return None,
    };
    if opts.mem_size >= 0 {
        args.push(format!("-m {}", opts.mem_size));
    }
    if opts.main_core > 0 {
        args.push(format!("--main-lcore={}", opts.main_core));
    }
    if opts.no_pci {
        args.push("--no-pci".to_owned());
    }
    if opts.no_huge {
        if huge.contains(&true) || opts.mem_size < 0 || iova.as_deref() == Some("pa") {
            return None;
        }
        args.extend(["--no-huge", "--legacy-mem"].map(str::to_owned));
    } else if opts.hugepage_single_segments {
        args.push("--single-file-segments".to_owned());
    }
    if !opts.no_huge && (opts.unlink_hugepage || opts.shm_id < 0 && !opts.hugepage_single_segments) {
        args.push("--huge-unlink".to_owned());
    }
    args.extend(iova.map(|mode| format!("--iova-mode={mode}")));
    let (key, devices) = if opts.pci_blocked.is_null() { ("-a", opts.pci_allowed) } else { ("-b", opts.pci_blocked) };
    if opts.num_pci_addr != 0 && !devices.is_null() {
        // SAFETY: an array of `num_pci_addr` addresses, by the contract.
        let devices = unsafe { slice::from_raw_parts(devices, opts.num_pci_addr) };
        args.extend(devices.iter().map(|device| format!("{key} {}", address(device))));
    }
    args.extend(context.iter().flat_map(|words| words.split_ascii_whitespace()).map(str::to_owned));
    Some(args)
}

/// A PCI address as it is written.
pub(super) fn address(of: &spdk_pci_addr) -> String {
    format!("{:04x}:{:02x}:{:02x}.{:x}", of.domain, of.bus, of.dev, of.func)
}

/// Starts DPDK's environment and the env layer over it. The environment stays started where the
/// second half fails.
#[fake(entry = spdk::spdk_env_init)]
pub(super) unsafe extern "C" fn spdk_env_init(e: &Provider<'_>, opts: *const spdk_env_opts) -> Result<c_int, Refused> {
    if held(e, |l| l.layer.owns) {
        // After its own start it takes no options, and without them looks at the bus again.
        return if opts.is_null() { Ok(0) } else { Err(EINVAL) };
    }
    // SAFETY: null, or options the caller promises are whole.
    let mut opts = unsafe { opts.as_ref() }.copied().ok_or(EINVAL)?;
    if opts.opts_size <= offset_of!(spdk_env_opts, enforce_numa) {
        opts.enforce_numa = false;
    }
    // SAFETY: its strings are valid for the call, by the caller's promise.
    let args = unsafe { arguments(&opts) }.ok_or(EINVAL)?;
    eal::start(e, &args)?;
    start(e)?;
    let megabytes = usize::try_from(opts.mem_size).ok();
    held(e, |l| {
        l.layer.owns = true;
        l.layer.no_addresses = opts.no_pci;
        l.layer.most = megabytes.filter(|_| opts.no_huge).map(|n| n << 20);
    });
    Ok(0)
}

/// The second half of a start, over a started environment.
fn start(e: &Provider<'_>) -> Result<(), Refused> {
    let was = held(e, |l| mem::replace(&mut l.layer.up, true));
    if was {
        e.fail("SPDK's env layer is started already: what it knew of memory is lost here, and a command may go wrong");
        return Err(EINVAL);
    }
    Ok(())
}

/// Starts the env layer over the program's own environment.
#[fake(entry = spdk::spdk_env_dpdk_post_init)]
pub(super) extern "C" fn spdk_env_dpdk_post_init(e: &Provider<'_>, legacy_mem: bool) -> Result<c_int, Refused> {
    let _ = legacy_mem;
    if !eal::is_started(e) {
        e.fail("spdk_env_dpdk_post_init over no environment: rte_eal_init comes first");
        return Err(BARE);
    }
    // It asks for huge pages' facts of an environment that has none.
    if !eal::has_huge_pages(e) {
        return Err(BARE);
    }
    start(e)?;
    Ok(0)
}

/// Ends the layer; DPDK's environment stays.
fn end(e: &Provider<'_>, entry: &str) {
    let ended = held(e, |l| mem::take(&mut l.layer.up).then(|| l.memory.take_registered()));
    if ended.is_none() {
        e.fail(format!("{entry} of an env layer that is not started"));
    }
}

#[fake(entry = spdk::spdk_env_fini)]
pub(super) extern "C" fn spdk_env_fini(e: &Provider<'_>) {
    end(e, "spdk_env_fini");
}

#[fake(entry = spdk::spdk_env_dpdk_post_fini)]
pub(super) extern "C" fn spdk_env_dpdk_post_fini(e: &Provider<'_>) {
    end(e, "spdk_env_dpdk_post_fini");
}

/// Whether the environment is another's: so it is said before any start, too.
#[fake(entry = spdk::spdk_env_dpdk_external_init)]
pub(super) extern "C" fn spdk_env_dpdk_external_init(e: &Provider<'_>) -> bool {
    !held(e, |l| l.layer.owns)
}

/// Whether devices reach memory through an IOMMU: here they do, once the layer is up.
#[fake(entry = spdk::spdk_iommu_is_enabled)]
pub(super) extern "C" fn spdk_iommu_is_enabled(e: &Provider<'_>) -> bool {
    held(e, |l| l.layer.is_up())
}
