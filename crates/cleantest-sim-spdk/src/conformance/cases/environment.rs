//! The env layer's one start and its end.

use core::ptr;
use std::ffi::CString;

use cleantest_conformance::{Armed, Stop};
use devlib::LoadError;
use devlib_spdk::{Env, abi};
use worldports::{LoadFlags, Loader as _, World};

use crate::{
    conformance::{
        bench::{Bench, require, same},
        tables::{Eals, Library},
    },
    exports::EXPORTS,
};

/// The options as the library fills them, whole, whatever size it is told.
pub(super) fn options<W: World>(spdk: &Library<W>) -> Result<(), Stop> {
    for size in [size_of::<abi::spdk_env_opts>(), 8] {
        let mut opts = abi::spdk_env_opts::sized();
        (opts.opts_size, opts.shm_id, opts.mem_size, opts.no_huge) = (size, 77, 77, true);
        // SAFETY: the structure is whole, whatever its size field says.
        unsafe { spdk.spdk_env_opts_init(&raw mut opts) };
        same("the size", opts.opts_size, size)?;
        same("the numbers", (opts.shm_id, opts.mem_channel, opts.main_core, opts.mem_size), (-1, -1, -1, -1))?;
        same("the switches", (opts.no_pci, opts.no_huge, opts.enforce_numa), (false, false, false))?;
        same("the addresses", (opts.base_virtaddr, opts.num_pci_addr), (0x2000_0000_0000, 0))?;
        require(!opts.name.is_null() && !opts.core_mask.is_null() && opts.lcore_map.is_null(), || {
            "the name, the mask and the map".into()
        })?;
    }
    Ok(())
}

/// Before any start there is no memory, and the environment is said to be another's.
pub(super) fn before_start<W: World>(spdk: &Library<W>) -> Result<(), Stop> {
    // SAFETY: it reads the library's state.
    same("another's environment", unsafe { spdk.spdk_env_dpdk_external_init() }, true)?;
    // SAFETY: it reads the library's state.
    same("an IOMMU", unsafe { spdk.spdk_iommu_is_enabled() }, false)?;
    // SAFETY: the failure looked for: no env layer is started.
    let memory = unsafe { spdk.spdk_zmalloc(4096, 4096, ptr::null_mut(), -1, abi::SPDK_MALLOC_DMA) };
    require(memory.is_null(), || "memory before the start".into())?;
    // Options that contradict each other start nothing.
    for wrong in [0, 1] {
        let mut opts = abi::spdk_env_opts::sized();
        // SAFETY: the structure is zeros with its size set.
        unsafe { spdk.spdk_env_opts_init(&raw mut opts) };
        match wrong {
            0 => opts.core_mask = ptr::null(),
            _ => opts.lcore_map = c"0".as_ptr(),
        }
        // SAFETY: the options are whole; the library refuses them before it starts anything.
        same("a start with no cores, or twice said", unsafe { spdk.spdk_env_init(&raw const opts) }, -libc::EINVAL)?;
    }
    Ok(())
}

/// Each function the suite's library offers is found by name in its file.
pub(super) fn symbols<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let loader = bench.world().loader();
    let mut wrong = Vec::new();
    for &(file, name) in EXPORTS {
        let path = CString::new(file).expect("invariant: a file's name has no zero byte");
        // SAFETY: the suite has the library open already, so nothing is run, and no symbol is
        // called.
        let library = unsafe { loader.open(&path, LoadFlags::standard()) }.map_err(|e| Stop::Environment(format!("{file} does not open: {e}")))?;
        if loader.symbol(library, name).is_none() {
            wrong.push(format!("{name:?} in {file}"));
        }
    }
    require(wrong.is_empty(), || format!("not there: {}", wrong.join(", ")))
}

/// It starts once: the owner refuses a second start, and so does the library.
pub(super) fn one_start<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let spdk = &bench.spdk;
    let over = bench.env.is_over_eal();
    // SAFETY: it reads the library's state.
    same("another's environment", unsafe { spdk.spdk_env_dpdk_external_init() }, over)?;
    let mut opts = abi::spdk_env_opts::sized();
    // SAFETY: the structure is zeros with its size set.
    unsafe { spdk.spdk_env_opts_init(&raw mut opts) };
    // SAFETY: the options are the library's own; the start is refused before any call.
    let again = unsafe { Env::init(spdk, &opts) };
    same("the owner's second start", again.err().and_then(|e| e.error().raw_os_error()), Some(libc::EALREADY))?;
    // SAFETY: as above; the library refuses the start before it starts anything.
    let again = unsafe { spdk.spdk_env_init(&raw const opts) };
    same("the library's second start", again, if over { -libc::EALREADY } else { -libc::EINVAL })
}

/// SPDK's start loads files of DPDK's: a program that had bound DPDK goes on with it, and one
/// that binds it only now is refused, since the files are not all of its own opening.
pub(super) fn dpdk_after_start<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let bound = Eals::resolve(bench.world());
    if bench.env.is_over_eal() {
        return require(bound.is_ok(), || format!("DPDK, bound before: {:?}", bound.err()));
    }
    let refused = matches!(bound, Err(LoadError::Mismatch { .. }));
    require(refused, || format!("DPDK, bound after the start: {:?}", bound.err()))
}

/// The layer ends once nothing of it is held, and does not start again.
pub(crate) fn end<A: Armed>(bench: Bench<'_, A>) -> Result<(), Stop> {
    let Bench { spdk, env, .. } = bench;
    let held = env.clone();
    let env = match env.fini() {
        Ok(()) => return Err(Stop::Failed("it ended while a count of it was held".into())),
        Err(e) => e.into_owner(),
    };
    drop(held);
    env.fini().map_err(|e| Stop::Failed(format!("the end: {}", e.error())))?;
    let mut opts = abi::spdk_env_opts::sized();
    // SAFETY: the structure is zeros with its size set.
    unsafe { spdk.spdk_env_opts_init(&raw mut opts) };
    // SAFETY: the options are the library's own; the start is refused before any call.
    let again = unsafe { Env::init(&spdk, &opts) };
    same("a start after the end", again.err().and_then(|e| e.error().raw_os_error()), Some(libc::EALREADY))
}
