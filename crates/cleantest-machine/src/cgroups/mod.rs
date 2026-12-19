//! The cgroup v2 tree from the root to the SUT's cgroup: each level's limits and effective cpuset.
//! The SUT's cgroup is a real place in it.

#[cfg(test)]
mod tests;

use crate::{
    numa::CpuList,
    rlimits::Limit,
    spec::{CgroupLimits, CgroupSpec},
};

/// A memory limit file of the SUT's cgroup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MemoryFile {
    /// `memory.max`: the hard limit.
    Max,
    /// `memory.high`: the throttling limit.
    High,
}

/// One directory of the visible cgroup tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CgroupDir {
    /// The path under `/sys/fs/cgroup` (`""` for the root, `/test.slice`, …).
    pub visible: String,
    /// The limits; `None` for the root, which has no limit files.
    pub limits: Option<CgroupLimits>,
    /// Whether this is the SUT's own cgroup.
    pub own: bool,
}

/// The cgroup tree the SUT sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cgroups {
    declared: CgroupSpec,
    own: CgroupLimits,
}

impl Cgroups {
    pub(crate) fn new(spec: &CgroupSpec) -> Self {
        Self {
            own: spec.limits(),
            declared: spec.clone(),
        }
    }

    /// Restores the SUT's limits to their declaration (a reboot).
    pub(crate) fn reset(&mut self) {
        self.own = self.declared.limits();
    }

    /// Returns the SUT's cgroup path, as `/proc/self/cgroup` names it (`/` at a namespace root).
    #[must_use]
    pub fn self_path(&self) -> &str {
        if self.declared.namespace_root { "/" } else { self.declared.path() }
    }

    /// Returns the SUT's own limits, as written so far.
    #[must_use]
    pub const fn own(&self) -> &CgroupLimits {
        &self.own
    }

    /// Sets the SUT cgroup's `file`, `memory.max` or `memory.high`.
    pub(crate) const fn set_memory(&mut self, file: MemoryFile, limit: Limit) {
        match file {
            MemoryFile::Max => self.own.memory_max = limit,
            MemoryFile::High => self.own.memory_high = limit,
        }
    }

    /// Returns every visible directory, the root first and the SUT's own last. At a namespace
    /// root the SUT's cgroup is the visible root, and keeps its limit files.
    #[must_use]
    pub fn dirs(&self) -> Vec<CgroupDir> {
        if self.declared.namespace_root {
            return vec![CgroupDir {
                visible: String::new(),
                limits: Some(self.own.clone()),
                own: true,
            }];
        }
        let path = self.declared.path().trim_end_matches('/');
        let mut dirs = vec![CgroupDir {
            visible: String::new(),
            limits: None,
            own: path.is_empty(),
        }];
        let mut prefix = String::new();
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        for (i, part) in parts.iter().enumerate() {
            prefix.push('/');
            prefix.push_str(part);
            let own = i + 1 == parts.len();
            let limits = if own {
                self.own.clone()
            } else {
                self.declared.ancestors.get(&prefix).cloned().unwrap_or_default()
            };
            dirs.push(CgroupDir {
                visible: prefix.clone(),
                limits: Some(limits),
                own,
            });
        }
        dirs
    }

    /// Returns `cpuset.cpus.effective` of the visible directory `visible`: the online CPUs
    /// narrowed by each declared `cpuset` from the root down to it.
    #[must_use]
    pub fn effective_cpus(&self, visible: &str, online: &CpuList) -> Option<CpuList> {
        let dirs = self.dirs();
        let end = dirs.iter().position(|d| d.visible == visible)?;
        let mut eff = online.clone();
        for d in &dirs[..=end] {
            if let Some(c) = d.limits.as_ref().and_then(|l| l.cpuset.as_ref()) {
                let narrowed = eff.intersection(c);
                // The kernel falls back to the parent's CPUs when a cpuset leaves none online.
                if !narrowed.is_empty() {
                    eff = narrowed;
                }
            }
        }
        Some(eff)
    }

    /// Returns the SUT's effective CPUs.
    #[must_use]
    pub fn own_effective_cpus(&self, online: &CpuList) -> CpuList {
        let dirs = self.dirs();
        let visible = dirs.last().map(|d| d.visible.clone()).unwrap_or_default();
        self.effective_cpus(&visible, online).unwrap_or_else(|| online.clone())
    }
}
