//! What every case works with: [`Bench`], and the checks a case ends early by.

use core::{ffi::c_void, fmt, ptr::NonNull, time::Duration};
use std::alloc::{Layout, alloc_zeroed, dealloc, handle_alloc_error};

use cleantest_conformance::{Armed, Stop};
use devlib_spdk::{Env, abi};

use worldports::{Clock as _, World as _};

use super::tables::Library;

/// Stops the case as failed where `holds` is false.
pub(crate) fn require(holds: bool, why: impl FnOnce() -> String) -> Result<(), Stop> {
    if holds { Ok(()) } else { Err(Stop::Failed(why())) }
}

/// Stops the case where `got` is not what is `wanted` of `what`.
pub(crate) fn same<T: PartialEq + fmt::Debug>(what: &str, got: T, wanted: T) -> Result<(), Stop> {
    require(got == wanted, || format!("{what}: {got:?}, not {wanted:?}"))
}

/// The started env layer and the library, in the suite's world.
pub(crate) struct Bench<'r, A: Armed> {
    pub(crate) armed: &'r A,
    pub(crate) spdk: Library<A::World>,
    pub(crate) env: Env<A::World>,
    /// The layer has addresses for devices.
    pub(crate) translates: bool,
}

impl<A: Armed> Bench<'_, A> {
    pub(crate) fn world(&self) -> &A::World {
        self.armed.world()
    }

    /// Looks until it answers, up to `within`, with a rest between two looks.
    pub(crate) fn poll<T>(&self, within: Duration, mut look: impl FnMut() -> Option<T>) -> Option<T> {
        let clock = self.world().clock();
        let until = clock.now() + within;
        loop {
            // The clock is read first: what came before the deadline is seen.
            let now = clock.now();
            if let Some(found) = look() {
                return Some(found);
            }
            if now >= until {
                return None;
            }
            clock.sleep_by(now + Duration::from_micros(5));
        }
    }

    /// `spdk_zmalloc` with `flags`, as an address; `None` for its null.
    pub(crate) fn allocate(&self, len: usize, align: usize, flags: u32) -> Option<NonNull<c_void>> {
        // SAFETY: the env layer is started, and `unused` is null.
        NonNull::new(unsafe { self.spdk.spdk_zmalloc(len, align, core::ptr::null_mut(), abi::SPDK_ENV_NUMA_ID_ANY, flags) })
    }
    pub(crate) fn free(&self, at: NonNull<c_void>) {
        // SAFETY: the cases free what `allocate` gave, once, with no command that names it.
        unsafe { self.spdk.spdk_free(at.as_ptr()) };
    }

    /// Where a device finds `at`, and how much of `asked` bytes is there without a gap.
    pub(crate) fn translate(&self, at: *const c_void, asked: u64) -> (u64, u64) {
        let mut len = asked;
        // SAFETY: `len` is valid for the read and the write; the address is only looked up.
        let there = unsafe { self.spdk.spdk_vtophys(at, &raw mut len) };
        (there, len)
    }
}

/// Memory of the program's own: zeroed, and aligned to 2 MiB.
pub(crate) struct Pages {
    at: NonNull<u8>,
    layout: Layout,
}

impl Pages {
    /// What a huge page is, and what the memory starts on.
    pub(crate) const WHOLE: usize = 2 << 20;

    pub(crate) fn new(len: usize) -> Self {
        let layout = Layout::from_size_align(len.max(1), Self::WHOLE).expect("invariant: a case asks for a few megabytes");
        // SAFETY: the layout's size is not zero.
        let at = unsafe { alloc_zeroed(layout) };
        let at = NonNull::new(at).unwrap_or_else(|| handle_alloc_error(layout));
        Self { at, layout }
    }
    pub(crate) const fn len(&self) -> usize {
        self.layout.size()
    }
    /// Writes `byte` over `len` bytes from `offset` on, while no command has them.
    pub(crate) fn fill(&self, offset: usize, len: usize, byte: u8) {
        assert!(offset + len <= self.layout.size(), "a case stays inside its memory");
        // SAFETY: inside the allocation.
        unsafe { self.at(offset).cast::<u8>().write_bytes(byte, len) };
    }
    /// The address `offset` bytes in.
    pub(crate) fn at(&self, offset: usize) -> *mut c_void {
        assert!(offset <= self.layout.size(), "a case stays inside its memory");
        self.at.as_ptr().wrapping_add(offset).cast()
    }
    /// `len` bytes from `offset` on, while no command has them.
    pub(crate) fn read(&self, offset: usize, len: usize) -> Vec<u8> {
        assert!(offset + len <= self.layout.size(), "a case stays inside its memory");
        // SAFETY: inside the allocation, which was zeroed.
        (offset..offset + len).map(|at| unsafe { self.at(at).cast::<u8>().read() }).collect()
    }
}

impl Drop for Pages {
    fn drop(&mut self) {
        // SAFETY: allocated with this layout, and freed once.
        unsafe { dealloc(self.at.as_ptr(), self.layout) };
    }
}
