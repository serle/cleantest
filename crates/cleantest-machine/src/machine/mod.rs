//! The machine: one state built from a declaration, with its boots, limits, NUMA and CPU answers.

mod identity;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use crate::{
    block::Blocks,
    cgroups::Cgroups,
    errno::Errno,
    events::{Events, MergeRefusal},
    kernel::KernelRelease,
    mounts::{MountFacts, Mounts},
    numa::CpuList,
    pids::PidMap,
    pools::{PoolView, Pools},
    rlimits::{CapSet, Rlimits},
    spec::{self, MachineSpec, PageSize, SpecError, ThpSpec},
};

/// A simulated machine: the one state every projection and every answer is computed from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub(crate) spec: MachineSpec,
    pub(crate) release: KernelRelease,
    generation: u64,
    pub(crate) possible: CpuList,
    pub(crate) online: CpuList,
    pub(crate) pools: Pools,
    pub(crate) thp: ThpSpec,
    pub(crate) knobs: BTreeMap<String, String>,
    pub(crate) ksm_run: u8,
    pub(crate) io_uring_disabled: u8,
    pub(crate) rlimits: Rlimits,
    pub(crate) cgroups: Cgroups,
    pub(crate) mounts: Mounts,
    pub(crate) blocks: Blocks,
    pids: PidMap,
    pub(crate) events: Events,
}

impl Machine {
    /// Builds the machine a declaration states, at boot generation 0.
    ///
    /// # Errors
    ///
    /// [`SpecError`] naming the first key the model refuses (a pool's `used` above `nr`, an
    /// unparseable kernel release, an isolated CPU that is not online, …).
    pub fn new(spec: MachineSpec) -> Result<Self, SpecError> {
        spec::validate(&spec)?;
        let release = spec.kernel.release.parse().map_err(|_| SpecError::Unparseable {
            key: "kernel.release".into(),
            value: spec.kernel.release.clone(),
            expected: "a kernel release",
        })?;
        let possible = spec.numa.iter().fold(CpuList::new(), |acc, n| acc.union(&n.cpus));
        let online = spec.cpus.online.clone().unwrap_or_else(|| possible.clone());
        let pools = Pools::new(&spec, PageSize::MIB2);
        let default_size = default_size(&spec.kernel.cmdline, &pools);
        let pools = Pools::new(&spec, default_size);
        let blocks = Blocks::new(&spec.block, u32::try_from(online.len()).unwrap_or(u32::MAX));
        let mounts = Mounts::new(&spec.mounts, default_size, &blocks);
        let mut m = Self {
            release,
            generation: 0,
            possible,
            online,
            pools,
            thp: spec.thp,
            knobs: BTreeMap::new(),
            ksm_run: spec.vm.ksm_run,
            io_uring_disabled: spec.kernel.io_uring_disabled,
            rlimits: starting_limits(&spec),
            cgroups: Cgroups::new(&spec.cgroup),
            mounts,
            blocks,
            pids: PidMap::new(),
            events: Events::default(),
            spec,
        };
        m.restore_runtime();
        Ok(m)
    }

    /// Puts every runtime knob back to the declaration: `/proc/sys`, THP, KSM, cgroups.
    fn restore_runtime(&mut self) {
        self.thp = self.spec.thp;
        self.ksm_run = self.spec.vm.ksm_run;
        self.io_uring_disabled = self.spec.kernel.io_uring_disabled;
        self.knobs = default_knobs(self.spec.numa.len());
        self.knobs.extend(self.spec.vm.knobs.iter().map(|(k, v)| (k.clone(), v.trim().to_owned())));
        self.cgroups.reset();
        self.events = Events::default();
    }

    /// Returns `/proc/sys/kernel/io_uring_disabled` now: 0 lets every process make a ring, 1
    /// only one with `CAP_SYS_ADMIN` (or in the `io_uring` group), 2 none.
    #[must_use]
    pub const fn io_uring_disabled(&self) -> u8 {
        self.io_uring_disabled
    }

    /// Returns the render node `/dev/dri/<name>` a GPU declares: its minor number and its GPU's
    /// index in the inventory, or `None` when no GPU has that node.
    #[must_use]
    pub fn render_node(&self, name: &str) -> Option<(u32, usize)> {
        crate::devices::render_nodes(&self.spec.devices).find(|(n, ..)| n == name).map(|(_, minor, gpu)| (minor, gpu))
    }

    /// Returns the declaration the machine was built from.
    #[must_use]
    pub const fn spec(&self) -> &MachineSpec {
        &self.spec
    }

    /// Returns the boot generation: 0 at build, one more at each crash.
    #[must_use]
    pub const fn boot_generation(&self) -> u64 {
        self.generation
    }

    /// Returns this boot's `boot_id` (`/proc/sys/kernel/random/boot_id`), derived from the seed
    /// and the boot generation.
    #[must_use]
    pub fn boot_id(&self) -> String {
        identity::boot_id(self.spec.seed, self.generation)
    }

    /// Returns the machine id (`/etc/machine-id`), derived from the seed; a crash keeps it.
    #[must_use]
    pub fn machine_id(&self) -> String {
        identity::machine_id(self.spec.seed)
    }

    /// Reboots the machine cleanly: what [`crash`](Self::crash) does to the machine's own
    /// state. What survives in the files is the caller's to decide; the two differ only there.
    pub fn reboot(&mut self) {
        self.crash();
    }

    /// Crashes and reboots the machine: a new boot generation and `boot_id`, the pools back to
    /// their declared state with every accounted object forgotten (RAM-backed state is wiped),
    /// the runtime knobs back to the declaration, and new unique mount ids. The PID map is the
    /// caller's to update as it kills the participants.
    pub fn crash(&mut self) {
        self.generation += 1;
        self.pools.reset();
        self.mounts.remount();
        self.restore_runtime();
    }

    /// Returns the kernel release.
    #[must_use]
    pub const fn release(&self) -> &KernelRelease {
        &self.release
    }

    /// Returns `true` when the kernel is at least `major.minor`.
    #[must_use]
    pub fn at_least(&self, major: u32, minor: u32) -> bool {
        self.release.at_least(major, minor)
    }

    /// Returns the huge page pools and their per-object accounting.
    #[must_use]
    pub const fn pools(&self) -> &Pools {
        &self.pools
    }

    /// Returns the pools for an accounting change (a reservation, a touch, a release).
    pub const fn pools_mut(&mut self) -> &mut Pools {
        &mut self.pools
    }

    /// Returns the counters of the `size` pool on `node` (every node summed for `None`).
    #[must_use]
    pub fn pool(&self, size: PageSize, node: Option<u32>) -> Option<PoolView> {
        self.pools.pool(size, node)
    }

    /// Returns the current THP modes.
    #[must_use]
    pub const fn thp(&self) -> ThpSpec {
        self.thp
    }

    /// Returns the current value of a `/proc/sys/vm` knob.
    #[must_use]
    pub fn knob(&self, name: &str) -> Option<&str> {
        self.knobs.get(name).map(String::as_str)
    }

    /// Returns KSM's current `run` value.
    #[must_use]
    pub const fn ksm_run(&self) -> u8 {
        self.ksm_run
    }

    /// Returns the user's uid.
    #[must_use]
    pub const fn uid(&self) -> u32 {
        self.spec.user.uid
    }

    /// Returns the user's capabilities.
    #[must_use]
    pub const fn caps(&self) -> CapSet {
        self.spec.user.caps
    }

    /// Returns `true` when the user may write `/proc/sys` and `/sys` (uid 0 in the initial user
    /// namespace).
    #[must_use]
    pub const fn is_root(&self) -> bool {
        self.spec.user.uid == 0 && !self.spec.user.userns_root
    }

    /// Returns the limits a process of the machine starts with: one that sets its own holds
    /// them itself.
    #[must_use]
    pub const fn rlimits(&self) -> &Rlimits {
        &self.rlimits
    }

    /// Returns the NUMA node numbers.
    #[must_use]
    pub fn nodes(&self) -> Vec<u32> {
        (0..u32::try_from(self.spec.numa.len()).unwrap_or(u32::MAX)).collect()
    }

    /// Returns `true` when node `n` exists (every declared node is online).
    #[must_use]
    pub fn node_online(&self, n: u32) -> bool {
        usize::try_from(n).is_ok_and(|n| n < self.spec.numa.len())
    }

    /// Checks a node mask for `mbind` and `set_mempolicy`.
    ///
    /// # Errors
    ///
    /// [`Errno::EINVAL`] when the mask is empty or names a node the machine lacks.
    pub fn check_nodemask(&self, nodes: &[u32]) -> Result<(), Errno> {
        if nodes.is_empty() || nodes.iter().any(|&n| !self.node_online(n)) {
            Err(Errno::EINVAL)
        } else {
            Ok(())
        }
    }

    /// Returns the online CPUs.
    #[must_use]
    pub const fn online_cpus(&self) -> &CpuList {
        &self.online
    }

    /// Returns the possible CPUs (every node's).
    #[must_use]
    pub const fn possible_cpus(&self) -> &CpuList {
        &self.possible
    }

    /// Returns the CPUs the SUT's cgroup allows (`cpuset.cpus.effective`).
    #[must_use]
    pub fn allowed_cpus(&self) -> CpuList {
        self.cgroups.own_effective_cpus(&self.online)
    }

    /// Checks a `sched_setaffinity` mask.
    ///
    /// # Errors
    ///
    /// [`Errno::EINVAL`] when no CPU of `cpus` is online and allowed by the SUT's cpuset.
    pub fn check_affinity(&self, cpus: &CpuList) -> Result<(), Errno> {
        if cpus.intersects(&self.allowed_cpus()) { Ok(()) } else { Err(Errno::EINVAL) }
    }

    /// Returns the cgroup tree the SUT sees.
    #[must_use]
    pub const fn cgroups(&self) -> &Cgroups {
        &self.cgroups
    }

    /// Returns the model mounts.
    #[must_use]
    pub const fn mounts(&self) -> &Mounts {
        &self.mounts
    }

    /// Returns what `statfs` and `statx` answer for a file at `path` under a model mount.
    #[must_use]
    pub fn mount_of(&self, path: &str) -> Option<MountFacts> {
        self.mounts.mount_of(path)
    }

    /// Returns the block devices, numbered and stacked.
    #[must_use]
    pub const fn blocks(&self) -> &Blocks {
        &self.blocks
    }

    /// Returns the PID map.
    #[must_use]
    pub const fn pids(&self) -> &PidMap {
        &self.pids
    }

    /// Returns the PID map for a registration, an exit or a reuse.
    pub const fn pids_mut(&mut self) -> &mut PidMap {
        &mut self.pids
    }

    /// Returns the kernel memory event counters.
    #[must_use]
    pub const fn events(&self) -> &Events {
        &self.events
    }

    /// Applies a KSM merge of `pages` pages of a range that is `mergeable`.
    ///
    /// # Errors
    ///
    /// [`MergeRefusal`] when KSM is not running or the range may not merge.
    pub fn merge(&mut self, pages: u64, mergeable: bool) -> Result<(), MergeRefusal> {
        self.events.merge(pages, self.ksm_run, mergeable)
    }

    /// Returns the event counters for a collapse, migration, reclaim or OOM kill.
    pub const fn events_mut(&mut self) -> &mut Events {
        &mut self.events
    }
}

/// Returns the default huge page size: the command line's `default_hugepagesz=`, else 2 MiB
/// when offered, else the smallest size offered.
fn default_size(cmdline: &str, pools: &Pools) -> PageSize {
    let from_cmdline = cmdline.split_whitespace().find_map(|w| w.strip_prefix("default_hugepagesz=")).and_then(|v| v.parse::<PageSize>().ok());
    from_cmdline
        .or_else(|| pools.offers(PageSize::MIB2).then_some(PageSize::MIB2))
        .or_else(|| pools.sizes().next())
        .unwrap_or(PageSize::MIB2)
}

/// Returns the limits a process of the machine `spec` declares starts with: the kernel's defaults
/// for its memory, then the declared ones.
fn starting_limits(spec: &MachineSpec) -> Rlimits {
    let memory = spec.numa.iter().map(|n| n.memory).fold(0u64, u64::saturating_add);
    let mut limits = Rlimits::kernel_defaults(memory);
    for (resource, _, limit) in spec.rlimits.entries() {
        limits.insert(resource, limit);
    }
    limits
}

/// Returns the kernel's `/proc/sys/vm` defaults for a machine of `nodes` nodes.
fn default_knobs(nodes: usize) -> BTreeMap<String, String> {
    let numa_balancing = if nodes > 1 { "1" } else { "0" };
    [
        ("admin_reserve_kbytes", "8192"),
        ("compact_unevictable_allowed", "1"),
        ("compaction_proactiveness", "20"),
        ("dirty_background_bytes", "0"),
        ("dirty_background_ratio", "10"),
        ("dirty_bytes", "0"),
        ("dirty_expire_centisecs", "3000"),
        ("dirty_ratio", "20"),
        ("dirty_writeback_centisecs", "500"),
        ("dirtytime_expire_seconds", "43200"),
        ("extfrag_threshold", "500"),
        ("hugetlb_optimize_vmemmap", "0"),
        ("laptop_mode", "0"),
        ("max_map_count", "65530"),
        ("memfd_noexec", "0"),
        ("min_free_kbytes", "67584"),
        ("mmap_min_addr", "65536"),
        ("numa_balancing", numa_balancing),
        ("numa_stat", "1"),
        ("oom_dump_tasks", "1"),
        ("oom_kill_allocating_task", "0"),
        ("overcommit_kbytes", "0"),
        ("overcommit_memory", "0"),
        ("overcommit_ratio", "50"),
        ("page-cluster", "3"),
        ("panic_on_oom", "0"),
        ("stat_interval", "1"),
        ("swappiness", "60"),
        ("unprivileged_userfaultfd", "0"),
        ("user_reserve_kbytes", "131072"),
        ("vfs_cache_pressure", "100"),
        ("watermark_boost_factor", "15000"),
        ("watermark_scale_factor", "10"),
        ("zone_reclaim_mode", "0"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect()
}
