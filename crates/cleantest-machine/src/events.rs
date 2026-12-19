//! Kernel-initiated memory events: the machine-wide counters they move.

use thiserror::Error;

/// The counters kernel memory events move, as the machine's files show them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Events {
    /// `/sys/kernel/mm/ksm/pages_sharing`.
    pub ksm_pages_sharing: u64,
    /// `/sys/kernel/mm/ksm/pages_shared`.
    pub ksm_pages_shared: u64,
    /// Merges applied.
    pub merges: u64,
    /// Collapses applied.
    pub collapses: u64,
    /// Migrations applied.
    pub migrations: u64,
    /// The SUT cgroup's `memory.events` `high`.
    pub memory_high: u64,
    /// The SUT cgroup's `memory.events` `max`.
    pub memory_max: u64,
    /// The SUT cgroup's `memory.events` `oom`.
    pub oom: u64,
    /// The SUT cgroup's `memory.events` `oom_kill`.
    pub oom_kill: u64,
}

/// Why a `merge` was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum MergeRefusal {
    /// KSM's `run` is not 1.
    #[error("KSM is not running (`/sys/kernel/mm/ksm/run` is {run})")]
    KsmStopped {
        /// The `run` value.
        run: u8,
    },
    /// The range is not `MADV_MERGEABLE` and the participant's merge-any flag is clear.
    #[error("the range is not MADV_MERGEABLE and the participant's merge-any flag is clear")]
    NotMergeable,
}

impl Events {
    /// Applies a KSM merge of `pages` pages into one shared page.
    ///
    /// # Errors
    ///
    /// [`MergeRefusal`] unless `ksm_run` is 1 and the range may merge.
    pub fn merge(&mut self, pages: u64, ksm_run: u8, mergeable: bool) -> Result<(), MergeRefusal> {
        if ksm_run != 1 {
            return Err(MergeRefusal::KsmStopped { run: ksm_run });
        }
        if !mergeable {
            return Err(MergeRefusal::NotMergeable);
        }
        if pages > 0 {
            self.ksm_pages_shared += 1;
            self.ksm_pages_sharing = self.ksm_pages_sharing.saturating_add(pages - 1);
        }
        self.merges += 1;
        Ok(())
    }

    /// Records a THP collapse.
    pub fn collapse(&mut self) {
        self.collapses += 1;
    }

    /// Records a NUMA migration.
    pub fn migrate(&mut self) {
        self.migrations += 1;
    }

    /// Records a reclaim forced by crossing `memory.high`.
    pub fn reclaim(&mut self) {
        self.memory_high += 1;
    }

    /// Records an OOM kill (`memory.max` crossed, or an `MPOL_BIND` node run dry).
    pub fn oom_kill(&mut self) {
        self.memory_max += 1;
        self.oom += 1;
        self.oom_kill += 1;
    }
}
