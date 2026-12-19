//! One backing object's accounting record and the arithmetic over it.
//!
//! A record holds a reservation `R`, a `MAP_NORESERVE` grant `G` and its touched pages `T`.
//! Touches consume the reservation first, then the grant, so the record draws
//! `max(R + G, T)` pages from its pool: `reserved_unused + granted_untouched + touched`.

use std::collections::BTreeSet;

use super::{ObjectView, Slot};
use crate::spec::PageSize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Record {
    pub(super) page_size: PageSize,
    pub(super) node: Option<u32>,
    pub(super) named: bool,
    pub(super) holders: BTreeSet<Slot>,
    pub(super) reserved: u64,
    pub(super) granted: u64,
    /// Windows that hold data, as the holder last read them.
    pub(super) data: BTreeSet<u64>,
    /// Windows `fallocate` took, which a tmpfs stand-in may report as holes.
    pub(super) allocated: BTreeSet<u64>,
}

impl Record {
    pub(super) const fn new(page_size: PageSize, node: Option<u32>, named: bool) -> Self {
        Self {
            page_size,
            node,
            named,
            holders: BTreeSet::new(),
            reserved: 0,
            granted: 0,
            data: BTreeSet::new(),
            allocated: BTreeSet::new(),
        }
    }

    pub(super) fn union_len(a: &BTreeSet<u64>, b: &BTreeSet<u64>) -> u64 {
        let extra = b.iter().filter(|w| !a.contains(w)).count();
        u64::try_from(a.len().saturating_add(extra)).unwrap_or(u64::MAX)
    }

    pub(super) fn touched(&self) -> u64 {
        Self::union_len(&self.data, &self.allocated)
    }

    pub(super) fn reserved_unused(&self) -> u64 {
        self.reserved - self.touched().min(self.reserved)
    }

    pub(super) fn charge(&self) -> u64 {
        Self::charge_with(self.reserved, self.granted, self.touched())
    }

    pub(super) fn charge_with(reserved: u64, granted: u64, touched: u64) -> u64 {
        reserved.saturating_add(granted).max(touched)
    }

    /// Ends the reservation and grant that covered pages which left the object (`old_t` to
    /// `new_t` touched), so their pages return to the pool instead of to the reservation.
    pub(super) fn shrink_cover(&mut self, old_t: u64, new_t: u64) {
        if new_t >= old_t {
            return;
        }
        let (r, g) = (self.reserved, self.granted);
        let cover_r = |t: u64| t.min(r);
        let cover_g = |t: u64| (t - t.min(r)).min(g);
        self.reserved = r - (cover_r(old_t) - cover_r(new_t));
        self.granted = g - (cover_g(old_t) - cover_g(new_t));
    }

    /// Returns the windows in `first..end` that hold pages.
    pub(super) fn held_in(&self, first: u64, end: u64) -> u64 {
        let data = self.data.range(first..end).count();
        let alloc = self.allocated.range(first..end).filter(|w| !self.data.contains(w)).count();
        u64::try_from(data.saturating_add(alloc)).unwrap_or(u64::MAX)
    }

    /// Removes the windows `first..end` from the object.
    pub(super) fn remove_range(&mut self, first: u64, end: u64) {
        for set in [&mut self.data, &mut self.allocated] {
            let mut tail = set.split_off(&first);
            let rest = tail.split_off(&end);
            set.extend(rest);
        }
    }

    pub(super) fn view(&self) -> ObjectView {
        ObjectView {
            page_size: self.page_size,
            node: self.node,
            reserved: self.reserved,
            granted: self.granted,
            touched: self.touched(),
            holders: self.holders.len(),
            named: self.named,
        }
    }
}
