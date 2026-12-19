//! `nr_hugepages` writes: a command that succeeds partially, as on a fragmented machine.
//! A pool grows only to its `allocatable` ceiling.

use super::Pools;
use crate::spec::PageSize;

impl Pools {
    /// Sets `nr_hugepages` of `size` on `node`, or across every node for `None` (spread
    /// round-robin, as the kernel interleaves), and returns the resulting `nr`. A pool grows
    /// only to its `allocatable` ceiling and shrinks only to the pages in use; the write itself
    /// still succeeds. An unaccounted pool stays unlimited.
    pub(crate) fn set_nr(&mut self, size: PageSize, node: Option<u32>, requested: u64) -> Option<u64> {
        if !self.offers(size) {
            return None;
        }
        if !self.accounted {
            return self.pool(size, node).map(|v| v.nr);
        }
        let nodes: Vec<u32> = self.node_range(node).collect();
        let bounds: Vec<(u64, u64, u64)> = nodes
            .iter()
            .map(|&n| {
                let p = self.pools.get(&(size, n)).copied();
                let in_use = p.map_or(0, |p| p.nr - self.available_on(size, n).min(p.nr));
                p.map_or((0, 0, 0), |p| (p.nr, in_use, p.cap.max(p.nr)))
            })
            .collect();
        let targets = spread(&bounds, requested);
        for (&n, nr) in nodes.iter().zip(targets) {
            if let Some(p) = self.pools.get_mut(&(size, n)) {
                p.nr = nr;
            }
        }
        self.verified(self.pool(size, node).map(|v| v.nr))
    }

    /// Sets `nr_overcommit_hugepages` of `size` (recorded; surplus pages are not modelled).
    pub(crate) fn set_overcommit(&mut self, size: PageSize, pages: u64) -> bool {
        let mut found = false;
        for ((s, _), p) in &mut self.pools {
            if *s == size {
                p.overcommit = pages;
                found = true;
            }
        }
        found
    }
}

/// Returns each node's new `nr` given `(nr, floor, ceiling)` per node and the total wanted,
/// moving one page per node per round, as the kernel's round-robin allocation does.
fn spread(bounds: &[(u64, u64, u64)], requested: u64) -> Vec<u64> {
    let mut nr: Vec<u64> = bounds.iter().map(|b| b.0).collect();
    let total: u64 = nr.iter().fold(0, |a, &b| a.saturating_add(b));
    if requested >= total {
        let mut left = requested - total;
        while left > 0 {
            let open: Vec<usize> = (0..nr.len()).filter(|&i| nr[i] < bounds[i].2).collect();
            if open.is_empty() {
                break;
            }
            let share = (left / u64::try_from(open.len()).unwrap_or(1)).max(1);
            for i in open {
                let step = share.min(bounds[i].2 - nr[i]).min(left);
                nr[i] += step;
                left -= step;
            }
        }
    } else {
        let mut left = total - requested;
        while left > 0 {
            let open: Vec<usize> = (0..nr.len()).filter(|&i| nr[i] > bounds[i].1).collect();
            if open.is_empty() {
                break;
            }
            let share = (left / u64::try_from(open.len()).unwrap_or(1)).max(1);
            for i in open {
                let step = share.min(nr[i] - bounds[i].1).min(left);
                nr[i] -= step;
                left -= step;
            }
        }
    }
    nr
}
