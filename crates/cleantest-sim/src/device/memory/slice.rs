//! Slices of a device memory: a driver's sub-allocations inside one chunk.
//!
//! ```text
//!  chunk  `cuda chunk 1`  [0 ─────────────────────────── 2 MiB)
//!  slices  `alloc A` [0, 4 KiB)    `alloc B` [4 KiB, 8 KiB)
//!  A's export holds the chunk:  a.chunk()  ── "the registration of `alloc A`"
//!  A freed (a.retire()), C sliced over [0, 4 KiB): a write through A's registration there is
//!  named: "the registration of `alloc A` wrote `alloc C`, another allocation in its chunk"
//! ```

use core::{
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};
use std::{
    string::String,
    sync::{Arc, PoisonError},
};

use super::DeviceMemory;

/// One slice of a region: its name, its range in the region, and whether it has ended.
#[derive(Debug)]
pub(crate) struct Cut {
    pub(crate) name: String,
    range: Range<usize>,
    pub(crate) retired: AtomicBool,
}

impl DeviceMemory {
    /// Returns a slice of this memory, `[offset, offset + len)`, named `name`: a sub-allocation
    /// with an end of its own. Its offsets count from its start.
    ///
    /// # Panics
    ///
    /// On a slice; when the range is empty or past the end; when it overlaps a live slice (two
    /// live allocations never share a byte: the allocator's bug).
    #[must_use]
    #[track_caller]
    pub fn slice(&self, name: &str, offset: usize, len: usize) -> Self {
        assert!(self.cut.is_none() && self.of.is_none(), "`{}`: a slice is cut from the whole memory", self.name());
        let end = offset.checked_add(len).filter(|&e| len > 0 && e <= self.len);
        let Some(end) = end else {
            panic!("`{name}`: a slice of {len} bytes at offset {offset} does not fit `{}` ({} bytes)", self.name(), self.len);
        };
        let mut cuts = self.region.cuts.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(c) = cuts.iter().find(|c| c.range.start < end && offset < c.range.end) {
            panic!("`{name}`: its range overlaps `{}`, a live slice of `{}`", c.name, self.name());
        }
        let cut = Arc::new(Cut {
            name: String::from(name),
            range: offset..end,
            retired: AtomicBool::new(false),
        });
        cuts.push(Arc::clone(&cut));
        drop(cuts);
        Self {
            region: Arc::clone(&self.region),
            base: offset,
            len,
            cut: Some(cut),
            of: None,
        }
    }

    /// Returns, for a slice, a handle on its whole memory held for it: what a dma-buf export of
    /// the slice, or a registration of it, reaches. Its writes into another live slice are
    /// named failures, and land.
    ///
    /// # Panics
    ///
    /// When this handle is no slice.
    #[must_use]
    #[track_caller]
    pub fn chunk(&self) -> Self {
        let Some(cut) = &self.cut else { panic!("`{}`: `chunk` is a slice's", self.name()) };
        let mut whole = Self::whole(Arc::clone(&self.region));
        whole.of = Some(Arc::clone(cut));
        whole
    }

    /// Ends the slice `cut`: its range is free to slice again.
    pub(super) fn retire_slice(&self, cut: &Arc<Cut>) {
        let Some(world) = self.region.world.upgrade() else { return };
        let _seen = world.lock();
        cut.retired.store(true, Ordering::Release);
        self.region.cuts.lock().unwrap_or_else(PoisonError::into_inner).retain(|c| !Arc::ptr_eq(c, cut));
    }

    /// For a handle held for a slice, the live slice other than its own that `range` (of this
    /// handle) writes into. Called under the memory lock.
    pub(super) fn trespass(&self, range: &Range<usize>) -> Option<String> {
        let of = self.of.as_ref()?;
        let (start, end) = (self.base + range.start, self.base + range.end);
        let cuts = self.region.cuts.lock().unwrap_or_else(PoisonError::into_inner);
        cuts.iter().find(|c| !Arc::ptr_eq(c, of) && c.range.start < end && start < c.range.end).map(|c| c.name.clone())
    }
}
