//! Huge page pools and their accounting per backing object `(dev, ino)`: reserve at `mmap`,
//! charge at touch, release on the last holder; `HugePages_Free` and `HugePages_Rsvd`; `used` is
//! starting state; an unaccounted machine's pools.

mod invariants;
#[cfg(test)]
mod props;
mod record;
mod resize;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use record::Record;

use crate::{
    errno::Errno,
    spec::{MachineSpec, PageSize},
};

/// The pages an unaccounted pool shows as `nr_hugepages` and `free_hugepages`: a pool
/// too large to run dry, whose byte size still fits a `u64` for any page size up to 1 GiB.
pub(crate) const UNACCOUNTED_PAGES: u64 = 4_294_967_295;

/// A backing object's identity: the `(st_dev, st_ino)` of the file that holds its pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectKey {
    /// `st_dev`.
    pub dev: u64,
    /// `st_ino`.
    pub ino: u64,
}

/// A participant's slot: the holder id an object's holder set records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Slot(pub u8);

/// A pool's counters as the kernel shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolView {
    /// `nr_hugepages`, `HugePages_Total`.
    pub nr: u64,
    /// `free_hugepages`, `HugePages_Free`: `nr − touched`.
    pub free: u64,
    /// `resv_hugepages`, `HugePages_Rsvd`: reserved pages not yet touched.
    pub rsvd: u64,
    /// `surplus_hugepages`, `HugePages_Surp` (overcommit is not modelled: always 0).
    pub surplus: u64,
}

/// One backing object's accounting record, as a view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectView {
    /// The object's page size.
    pub page_size: PageSize,
    /// The node whose pool it draws from, once it has drawn.
    pub node: Option<u32>,
    /// The pages reserved at `mmap`.
    pub reserved: u64,
    /// The pages granted to `MAP_NORESERVE` mappings.
    pub granted: u64,
    /// The pages that hold data (touched or `fallocate`d windows).
    pub touched: u64,
    /// The slots that map it or hold a descriptor of it.
    pub holders: usize,
    /// Whether a name (a hugetlbfs link) keeps it alive.
    pub named: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pool {
    nr: u64,
    used: u64,
    cap: u64,
    overcommit: u64,
}

/// Every huge page pool of a machine and the accounting record of every backing object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pools {
    accounted: bool,
    nodes: u32,
    default_size: PageSize,
    declared: BTreeMap<(PageSize, u32), Pool>,
    pools: BTreeMap<(PageSize, u32), Pool>,
    objects: BTreeMap<ObjectKey, Record>,
}

impl Pools {
    /// Builds the pools a validated declaration states, with `default_size` as the size
    /// `/proc/meminfo` and `/proc/sys/vm/nr_hugepages` speak of.
    pub(crate) fn new(spec: &MachineSpec, default_size: PageSize) -> Self {
        let accounted = spec.is_accounted();
        let nodes = u32::try_from(spec.numa.len()).unwrap_or(u32::MAX);
        let sizes: BTreeSet<PageSize> = if accounted {
            spec.numa.iter().flat_map(|n| n.hugepages.keys().copied()).collect()
        } else {
            [PageSize::MIB2, PageSize::GIB1].into()
        };
        let mut declared = BTreeMap::new();
        for (i, node) in (0..nodes).zip(&spec.numa) {
            for &size in &sizes {
                let pool = if accounted {
                    let p = node.hugepages.get(&size).copied().unwrap_or_default();
                    Pool {
                        nr: p.nr,
                        used: p.used,
                        cap: p.allocatable.unwrap_or(node.memory / size.bytes()),
                        overcommit: 0,
                    }
                } else {
                    Pool {
                        nr: UNACCOUNTED_PAGES,
                        used: 0,
                        cap: UNACCOUNTED_PAGES,
                        overcommit: 0,
                    }
                };
                declared.insert((size, i), pool);
            }
        }
        Self {
            accounted,
            nodes,
            default_size,
            pools: declared.clone(),
            declared,
            objects: BTreeMap::new(),
        }
    }

    /// Restores the pools to their declared state and forgets every object (a reboot).
    pub(crate) fn reset(&mut self) {
        self.pools = self.declared.clone();
        self.objects.clear();
        self.check();
    }

    /// Returns `true` when the machine accounts huge pages (a pool was declared).
    #[must_use]
    pub const fn is_accounted(&self) -> bool {
        self.accounted
    }

    /// Returns the page sizes the machine offers, smallest first.
    pub fn sizes(&self) -> impl Iterator<Item = PageSize> + '_ {
        self.pools.keys().filter(|(_, n)| *n == 0).map(|&(s, _)| s)
    }

    /// Returns `true` when the machine offers `size`.
    #[must_use]
    pub fn offers(&self, size: PageSize) -> bool {
        self.pools.contains_key(&(size, 0))
    }

    /// Returns the default huge page size (`Hugepagesize`).
    #[must_use]
    pub const fn default_size(&self) -> PageSize {
        self.default_size
    }

    /// Returns the counters of the `size` pool on `node`, or of every node summed for `None`.
    #[must_use]
    pub fn pool(&self, size: PageSize, node: Option<u32>) -> Option<PoolView> {
        if !self.offers(size) {
            return None;
        }
        let mut view = PoolView { nr: 0, free: 0, rsvd: 0, surplus: 0 };
        for n in self.node_range(node) {
            let p = self.pools.get(&(size, n))?;
            let (touched, rsvd) = self
                .records_on(size, n)
                .fold((0u64, 0u64), |(t, r), rec| (t.saturating_add(rec.touched()), r.saturating_add(rec.reserved_unused())));
            view.nr = view.nr.saturating_add(p.nr);
            view.free = view.free.saturating_add(p.nr.saturating_sub(p.used).saturating_sub(touched));
            view.rsvd = view.rsvd.saturating_add(rsvd);
        }
        Some(view)
    }

    /// Returns `nr_overcommit_hugepages` of `size`.
    #[must_use]
    pub fn overcommit(&self, size: PageSize) -> Option<u64> {
        self.pools.get(&(size, 0)).map(|p| p.overcommit)
    }

    /// Returns what the next reservation or grant of `size` on `node` (every node for `None`)
    /// may draw: `nr − used − reserved_unused − granted_untouched − touched`.
    #[must_use]
    pub fn available(&self, size: PageSize, node: Option<u32>) -> Option<u64> {
        if !self.offers(size) {
            return None;
        }
        Some(self.node_range(node).map(|n| self.available_on(size, n)).fold(0u64, u64::saturating_add))
    }

    /// Returns the accounting record of `key`.
    #[must_use]
    pub fn object(&self, key: ObjectKey) -> Option<ObjectView> {
        self.objects.get(&key).map(|r| r.view())
    }

    /// Returns the keys of every live object.
    pub fn objects(&self) -> impl Iterator<Item = ObjectKey> + '_ {
        self.objects.keys().copied()
    }

    /// Records a new backing object of `page_size`, bound to `node` or placed at its first draw.
    ///
    /// # Errors
    ///
    /// [`Errno::EINVAL`] for a page size the machine does not offer or an absent node;
    /// [`Errno::EEXIST`] when `key` is already recorded.
    pub fn create_object(&mut self, key: ObjectKey, page_size: PageSize, node: Option<u32>, named: bool) -> Result<(), Errno> {
        if !self.accounted {
            return Ok(());
        }
        if !self.offers(page_size) || node.is_some_and(|n| n >= self.nodes) {
            return Err(Errno::EINVAL);
        }
        if self.objects.contains_key(&key) {
            return Err(Errno::EEXIST);
        }
        self.objects.insert(key, Record::new(page_size, node, named));
        self.check();
        Ok(())
    }

    /// Reserves the first `pages` pages of `key` at a reserving `mmap`, returning the pages newly
    /// reserved: a second mapper of the same range reserves nothing.
    ///
    /// # Errors
    ///
    /// [`Errno::ENOMEM`] when the pool cannot reserve them; [`Errno::ENOENT`] for an unknown object.
    pub fn reserve(&mut self, key: ObjectKey, pages: u64) -> Result<u64, Errno> {
        if !self.accounted {
            return Ok(pages);
        }
        let avail = self.place(key)?;
        let r = self.objects.get_mut(&key).ok_or(Errno::ENOENT)?;
        let old = r.reserved;
        let new = old.max(pages);
        if Record::charge_with(new, r.granted, r.touched()).saturating_sub(r.charge()) > avail {
            return Err(Errno::ENOMEM);
        }
        r.reserved = new;
        Ok(self.verified(new - old))
    }

    /// Grants up to `pages` pages to a `MAP_NORESERVE` mapping of `key` from what is available
    /// now, returning the grant (possibly 0).
    ///
    /// # Errors
    ///
    /// [`Errno::ENOENT`] for an unknown object.
    pub fn grant_noreserve(&mut self, key: ObjectKey, pages: u64) -> Result<u64, Errno> {
        if !self.accounted {
            return Ok(pages);
        }
        let avail = self.place(key)?;
        let r = self.objects.get_mut(&key).ok_or(Errno::ENOENT)?;
        let slack = r.touched().saturating_sub(r.reserved.saturating_add(r.granted));
        let grant = pages.min(avail.saturating_add(slack));
        r.granted = r.granted.saturating_add(grant);
        Ok(self.verified(grant))
    }

    /// Sets the windows of `key` that hold data (each page-size window `lseek(SEEK_DATA)` finds),
    /// returning the pages touched; `fallocate`d windows stay counted. A touch takes reserved
    /// pages first, then granted ones, then what is available.
    ///
    /// # Errors
    ///
    /// [`Errno::EFAULT`] when the new pages cannot be drawn (the touch would be a `SIGBUS`); the
    /// record is unchanged. [`Errno::ENOENT`] for an unknown object.
    pub fn touch(&mut self, key: ObjectKey, windows: impl IntoIterator<Item = u64>) -> Result<u64, Errno> {
        if !self.accounted {
            return Ok(0);
        }
        let data: BTreeSet<u64> = windows.into_iter().collect();
        let avail = self.place(key)?;
        let r = self.objects.get_mut(&key).ok_or(Errno::ENOENT)?;
        let old_t = r.touched();
        let new_t = Record::union_len(&data, &r.allocated);
        if Record::charge_with(r.reserved, r.granted, new_t).saturating_sub(r.charge()) > avail {
            return Err(Errno::EFAULT);
        }
        r.data = data;
        r.shrink_cover(old_t, new_t);
        Ok(self.verified(new_t))
    }

    /// Allocates the windows `first_page..first_page + pages` of `key` outright, as `fallocate`
    /// does on hugetlbfs: no reservation, each new page taken from the pool. Returns the pages
    /// newly taken.
    ///
    /// # Errors
    ///
    /// [`Errno::ENOSPC`] when the pool cannot give them (nothing is taken);
    /// [`Errno::ENOENT`] for an unknown object.
    pub fn fallocate(&mut self, key: ObjectKey, first_page: u64, pages: u64) -> Result<u64, Errno> {
        if !self.accounted {
            return Ok(pages);
        }
        let end = first_page.checked_add(pages).ok_or(Errno::EINVAL)?;
        let avail = self.place(key)?;
        let r = self.objects.get_mut(&key).ok_or(Errno::ENOENT)?;
        let held = r.held_in(first_page, end);
        let new = pages - held;
        let old_t = r.touched();
        if Record::charge_with(r.reserved, r.granted, old_t.saturating_add(new)).saturating_sub(r.charge()) > avail {
            return Err(Errno::ENOSPC);
        }
        r.allocated.extend((first_page..end).filter(|w| !r.data.contains(w)));
        Ok(self.verified(new))
    }

    /// Punches the windows `first_page..first_page + pages` out of `key`: their pages return to
    /// the pool, and the reservation covering them ends. Returns the pages returned.
    ///
    /// # Errors
    ///
    /// [`Errno::ENOENT`] for an unknown object; [`Errno::EINVAL`] for a range past `u64`.
    pub fn punch(&mut self, key: ObjectKey, first_page: u64, pages: u64) -> Result<u64, Errno> {
        if !self.accounted {
            return Ok(0);
        }
        let end = first_page.checked_add(pages).ok_or(Errno::EINVAL)?;
        let r = self.objects.get_mut(&key).ok_or(Errno::ENOENT)?;
        let old_t = r.touched();
        r.remove_range(first_page, end);
        let new_t = r.touched();
        r.shrink_cover(old_t, new_t);
        Ok(self.verified(old_t - new_t))
    }

    /// Adds `slot` to the holders of `key` (it maps the object or holds a descriptor of it).
    ///
    /// # Errors
    ///
    /// [`Errno::ENOENT`] for an unknown object.
    pub fn hold(&mut self, key: ObjectKey, slot: Slot) -> Result<(), Errno> {
        if !self.accounted {
            return Ok(());
        }
        self.objects.get_mut(&key).ok_or(Errno::ENOENT)?.holders.insert(slot);
        self.check();
        Ok(())
    }

    /// Removes `slot` from the holders of `key` (its last unmap and close), freeing the object
    /// when no holder and no name remain. Returns `true` when the object was freed.
    ///
    /// # Errors
    ///
    /// [`Errno::ENOENT`] for an unknown object.
    pub fn release(&mut self, key: ObjectKey, slot: Slot) -> Result<bool, Errno> {
        if !self.accounted {
            return Ok(false);
        }
        self.objects.get_mut(&key).ok_or(Errno::ENOENT)?.holders.remove(&slot);
        let freed = self.free_if_unheld(key);
        Ok(self.verified(freed))
    }

    /// Removes the name of `key` (its unlink), freeing the object when no holder remains.
    /// Returns `true` when the object was freed.
    ///
    /// # Errors
    ///
    /// [`Errno::ENOENT`] for an unknown object.
    pub fn unname(&mut self, key: ObjectKey) -> Result<bool, Errno> {
        if !self.accounted {
            return Ok(false);
        }
        self.objects.get_mut(&key).ok_or(Errno::ENOENT)?.named = false;
        let freed = self.free_if_unheld(key);
        Ok(self.verified(freed))
    }

    /// Removes a dead participant's `slot` from every object's holders, freeing each object left
    /// with no holder and no name; returns the freed objects.
    pub fn release_slot(&mut self, slot: Slot) -> Vec<ObjectKey> {
        let keys: Vec<ObjectKey> = self.objects.iter_mut().filter_map(|(k, r)| r.holders.remove(&slot).then_some(*k)).collect();
        let freed = keys.into_iter().filter(|&k| self.free_if_unheld(k)).collect();
        self.verified(freed)
    }

    fn free_if_unheld(&mut self, key: ObjectKey) -> bool {
        let unheld = self.objects.get(&key).is_some_and(|r| r.holders.is_empty() && !r.named);
        if unheld {
            self.objects.remove(&key);
        }
        unheld
    }

    fn node_range(&self, node: Option<u32>) -> Range<u32> {
        match node {
            Some(n) => n..n.saturating_add(1),
            None => 0..self.nodes,
        }
    }

    fn records_on(&self, size: PageSize, node: u32) -> impl Iterator<Item = &Record> {
        self.objects.values().filter(move |r| r.page_size == size && r.node == Some(node))
    }

    fn available_on(&self, size: PageSize, node: u32) -> u64 {
        let Some(p) = self.pools.get(&(size, node)) else { return 0 };
        let charges = self.records_on(size, node).map(Record::charge).fold(0u64, u64::saturating_add);
        p.nr.saturating_sub(p.used).saturating_sub(charges)
    }

    /// Places `key` on a node if it has none yet (the node with the most available pages), and
    /// returns what that node's pool has available.
    fn place(&mut self, key: ObjectKey) -> Result<u64, Errno> {
        let r = self.objects.get(&key).ok_or(Errno::ENOENT)?;
        let size = r.page_size;
        let node = match r.node {
            Some(n) => n,
            None => {
                let best = (0..self.nodes)
                    .map(|n| (self.available_on(size, n), n))
                    .max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)))
                    .map_or(0, |(_, n)| n);
                if let Some(r) = self.objects.get_mut(&key) {
                    r.node = Some(best);
                }
                best
            }
        };
        Ok(self.available_on(size, node))
    }
}
