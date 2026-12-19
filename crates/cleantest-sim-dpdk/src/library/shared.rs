//! DPDK's environment as another simulated library uses it: SPDK's env layer starts it, or runs
//! over the one the program started, and shares its VFIO container.
//!
//! The library that calls in here names `librte_eal.so.26` under `needs:`, as its real files do.
//!
//! **One container.** Every device behind VFIO reaches the program's memory through one IOMMU
//! map of the process, which each library adds to by itself and neither asks about. So a range
//! is mapped once: the second library's map of it is refused `EEXIST`, and either one's unmap
//! takes the range from both. A card whose driver registers memory on its own (`mlx5_pci`) is
//! not behind it.

use core::{
    ffi::c_uint,
    num::{NonZeroI32, NonZeroUsize},
    ptr::NonNull,
};

use cleantest_sim::provider::Provider;

use super::{code, eal, external::Mapping, held};
use crate::nic::{Bytes, Place};

/// Starts the environment with DPDK's command-line `options`, without the program's name. The
/// calling thread is its main lcore from here.
///
/// # Errors
///
/// `EALREADY` where it was started before, ended or not; `EINVAL` for an option DPDK does not
/// take.
pub fn start(e: &Provider<'_>, options: &[String]) -> Result<(), NonZeroI32> {
    eal::start(e, options)
}

/// Whether the environment is started, by whoever started it.
#[must_use]
pub fn is_started(e: &Provider<'_>) -> bool {
    held(e, |l| l.environment.is_started())
}

/// Whether the started environment has huge pages: `--no-huge` leaves them out.
#[must_use]
pub fn has_huge_pages(e: &Provider<'_>) -> bool {
    held(e, |l| l.environment.is_started() && !l.environment.no_huge)
}

/// Whether the started environment looks at the PCI bus at all: `--no-pci` leaves it out.
#[must_use]
pub fn has_bus(e: &Provider<'_>) -> bool {
    held(e, |l| l.environment.is_started() && l.environment.devices.has_bus())
}

/// Whether the started environment may use the device at the PCI address `pci`: it is allowed, or
/// not blocked, and `--no-pci` leaves every one out.
#[must_use]
pub fn sees(e: &Provider<'_>, pci: &str) -> bool {
    held(e, |l| l.environment.is_started() && l.environment.devices.allow(pci))
}

/// The calling thread's lcore number; `None` for a thread DPDK does not know.
#[must_use]
pub fn current_lcore(e: &Provider<'_>) -> Option<c_uint> {
    Some(super::lcore(e)).filter(|n| *n != super::LCORE_ID_ANY)
}

/// Maps `len` bytes from `at` in the process's container, each at its own address.
///
/// # Errors
///
/// `EEXIST` where a byte of it is mapped already, by this library or another.
///
/// # Safety
///
/// The range is the program's, mapped in the process, and stays so until it is unmapped here. A
/// device may read and write it until then.
pub unsafe fn map(e: &Provider<'_>, at: NonNull<u8>, len: NonZeroUsize) -> Result<(), NonZeroI32> {
    let (start, len) = (at.addr().get(), len.get());
    if held(e, |l| l.external.is_mapped(start, len)) {
        return Err(code(libc::EEXIST));
    }
    let bytes = match e.memories().memory_at(at) {
        Some((memory, _)) => Bytes::World(memory),
        // SAFETY: the caller's contract.
        None => Bytes::Program(unsafe { e.memories().register_memory(&format!("mapping {start:#x}"), at, len) }),
    };
    held(e, |l| l.external.add(Mapping::shared(start, len, bytes)));
    Ok(())
}

/// Takes every mapping inside `len` bytes from `at` out of the container, whoever made it: how
/// many there were. A device that still uses one reaches nothing.
pub fn unmap(e: &Provider<'_>, at: usize, len: NonZeroUsize) -> usize {
    let gone = held(e, |l| l.external.take_inside(at, len.get()));
    let count = gone.len();
    gone.into_iter().for_each(Mapping::release);
    count
}

/// The bytes a device in the container reaches at the address `at`; `None` where the IOMMU has
/// no mapping for all of them.
#[must_use]
pub fn reach(e: &Provider<'_>, at: usize, len: usize) -> Option<Reached> {
    held(e, |l| l.external.in_container(at, len)).map(Reached)
}

/// Bytes of the program's that a device reaches.
#[derive(Clone, Debug)]
pub struct Reached(Place);

impl Reached {
    /// Whether the bytes are still mapped for the device.
    #[must_use]
    pub fn is_mapped(&self) -> bool {
        self.0.is_live()
    }
    /// Copies the bytes out, onto the end of `into`.
    pub fn read(&self, into: &mut Vec<u8>) {
        self.0.read(into);
    }
    /// Copies `bytes` in, `at` bytes from the start; what does not fit is left out.
    pub fn write(&self, at: usize, bytes: &[u8]) {
        self.0.write(at, bytes);
    }
}
