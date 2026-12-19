//! The machine's declaration: plain data, whose `Default` is the empty host.

mod block;
mod size;
#[cfg(test)]
mod tests;
mod validate;

pub(crate) use block::DEFAULT_BLOCK_SIZE;
pub use block::{BlockSpec, DmSpec, DmTarget, NvmeSpec, PartitionSpec, WriteCache};
pub use size::{PageSize, ParsePageSizeError};
pub use validate::SpecError;
pub(crate) use validate::validate;

use std::collections::BTreeMap;

use crate::{
    numa::CpuList,
    rlimits::{CapSet, Limit, Resource, Rlimit, Rlimits},
    thp::ThpMode,
};

/// The memory of the default machine's one node: 16 GiB.
pub(crate) const DEFAULT_NODE_MEMORY: u64 = 16 << 30;

/// The SUT's cgroup when the declaration names none.
pub(crate) const DEFAULT_CGROUP_PATH: &str = "/test.slice/cleantest";

/// A whole machine's declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineSpec {
    /// The kernel: version, options, command line.
    pub kernel: KernelSpec,
    /// The NUMA nodes, node 0 first.
    pub numa: Vec<NodeSpec>,
    /// Online and isolated CPUs, and the TSC.
    pub cpus: CpusSpec,
    /// Transparent huge page modes.
    pub thp: ThpSpec,
    /// `/proc/sys/vm` knobs and KSM.
    pub vm: VmSpec,
    /// The user the SUT runs as.
    pub user: UserSpec,
    /// The SUT's starting resource limits.
    pub rlimits: RlimitSpec,
    /// The SUT's cgroup and its ancestors.
    pub cgroup: CgroupSpec,
    /// Model mounts; tmpfs at `/dev/shm` is added unless declared here.
    pub mounts: Vec<MountSpec>,
    /// The device inventory.
    pub devices: Vec<DeviceSpec>,
    /// The block devices: drives, and the device-mapper devices over them.
    pub block: Vec<BlockSpec>,
    /// What a crash leaves of unsynced writes.
    pub crash: CrashSpec,
    /// The `udmabuf` driver: its device node and module parameters, or `None` for a kernel
    /// built without it.
    pub udmabuf: Option<UdmabufSpec>,
    /// Whether huge pages are accounted. A declared pool makes the machine accounted whatever
    /// this says; an undeclared machine's pools are unlimited and unaccounted.
    pub accounted: bool,
    /// The seed `boot_id` and the machine id derive from.
    pub seed: u64,
}

impl Default for MachineSpec {
    /// Returns the default host: kernel 7.0.0, root, one node with CPUs 0–3, no pools.
    fn default() -> Self {
        Self {
            kernel: KernelSpec::default(),
            numa: vec![NodeSpec::default()],
            cpus: CpusSpec::default(),
            thp: ThpSpec::default(),
            vm: VmSpec::default(),
            user: UserSpec::default(),
            rlimits: RlimitSpec::default(),
            cgroup: CgroupSpec::default(),
            mounts: Vec::new(),
            devices: Vec::new(),
            block: Vec::new(),
            crash: CrashSpec::default(),
            udmabuf: Some(UdmabufSpec::default()),
            accounted: false,
            seed: 0,
        }
    }
}

impl MachineSpec {
    /// Returns `true` when huge pages are accounted: `accounted` is set or a pool is declared.
    #[must_use]
    pub fn is_accounted(&self) -> bool {
        self.accounted || self.numa.iter().any(|n| !n.hugepages.is_empty())
    }
}

/// The kernel's declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KernelSpec {
    /// The release, as `uname -r` shows it (`7.0.0`).
    pub release: String,
    /// `/proc/version_signature`'s text; absent when `None`, as on a non-Ubuntu kernel.
    pub version_signature: Option<String>,
    /// The boot command line.
    pub cmdline: String,
    /// Whether `memfd_secret` is available (`CONFIG_SECRETMEM` and `secretmem.enable`).
    pub secretmem: bool,
    /// `kernel.io_uring_disabled`, 0 to 2.
    pub io_uring_disabled: u8,
    /// Kernel config options (`CONFIG_…` → `y`, `m` or `n`); an option not listed is on.
    pub config: BTreeMap<String, char>,
}

impl Default for KernelSpec {
    fn default() -> Self {
        Self {
            release: "7.0.0".to_owned(),
            version_signature: None,
            cmdline: String::new(),
            secretmem: true,
            io_uring_disabled: 0,
            config: BTreeMap::new(),
        }
    }
}

/// One NUMA node's declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeSpec {
    /// The node's CPUs.
    pub cpus: CpuList,
    /// The node's memory in bytes.
    pub memory: u64,
    /// The distance to each node, this one included (`10` to itself); empty gives `10` to itself
    /// and `20` to the others.
    pub distances: Vec<u32>,
    /// The node's huge page pools, by page size.
    pub hugepages: BTreeMap<PageSize, PoolSpec>,
}

impl Default for NodeSpec {
    fn default() -> Self {
        Self {
            cpus: CpuList::range(0, 3),
            memory: DEFAULT_NODE_MEMORY,
            distances: Vec::new(),
            hugepages: BTreeMap::new(),
        }
    }
}

/// One huge page pool's declaration (per node and page size).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PoolSpec {
    /// `nr_hugepages`: the pages in the pool.
    pub nr: u64,
    /// The most pages a `nr_hugepages` write can reach (a fragmented machine's ceiling);
    /// `None` is the node's memory.
    pub allocatable: Option<u64>,
    /// Starting state: pages held by a tenant outside the test, counted as touched and never
    /// released, so `free_hugepages` starts at `nr − used`.
    pub used: u64,
}

/// The CPUs' declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpusSpec {
    /// Isolated CPUs (`isolcpus=`).
    pub isolated: CpuList,
    /// Online CPUs; `None` is every node's CPUs.
    pub online: Option<CpuList>,
    /// The TSC frequency in kHz.
    pub tsc_freq_khz: u64,
}

impl Default for CpusSpec {
    fn default() -> Self {
        Self {
            isolated: CpuList::new(),
            online: None,
            tsc_freq_khz: 3_000_000,
        }
    }
}

/// Transparent huge page modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThpSpec {
    /// `transparent_hugepage/enabled`.
    pub enabled: ThpMode,
    /// `transparent_hugepage/defrag`.
    pub defrag: ThpMode,
    /// `transparent_hugepage/shmem_enabled`.
    pub shmem_enabled: ThpMode,
}

impl Default for ThpSpec {
    fn default() -> Self {
        Self {
            enabled: ThpMode::Madvise,
            defrag: ThpMode::Madvise,
            shmem_enabled: ThpMode::Never,
        }
    }
}

/// `/proc/sys/vm` knobs and KSM.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VmSpec {
    /// Knobs by their `/proc/sys/vm` name, overriding the kernel's defaults.
    pub knobs: BTreeMap<String, String>,
    /// `/sys/kernel/mm/ksm/run`: 0 stopped, 1 running, 2 unmerge.
    pub ksm_run: u8,
    /// Every participant's starting `PR_GET_MEMORY_MERGE`.
    pub ksm_merge_any: bool,
}

/// The user the SUT runs as.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UserSpec {
    /// The uid; 0 is root.
    pub uid: u32,
    /// The effective, permitted and bounding capabilities.
    pub caps: CapSet,
    /// The SUT is uid 0 with every capability inside its own user namespace, and nobody outside.
    pub userns_root: bool,
}

/// The SUT's starting resource limits; the ones not listed are the kernel's defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RlimitSpec {
    /// `RLIMIT_MEMLOCK`, bytes.
    pub memlock: Rlimit,
    /// `RLIMIT_RTPRIO`.
    pub rtprio: Rlimit,
    /// `RLIMIT_NICE`.
    pub nice: Rlimit,
    /// `RLIMIT_STACK`, bytes.
    pub stack: Rlimit,
    /// `RLIMIT_NOFILE`.
    pub nofile: Rlimit,
}

impl RlimitSpec {
    /// Returns each declared limit with its resource and its key under `rlimits`.
    pub(crate) const fn entries(&self) -> [(Resource, &'static str, Rlimit); 5] {
        [
            (Resource::Memlock, "memlock", self.memlock),
            (Resource::Rtprio, "rtprio", self.rtprio),
            (Resource::Nice, "nice", self.nice),
            (Resource::Stack, "stack", self.stack),
            (Resource::Nofile, "nofile", self.nofile),
        ]
    }
}

impl Default for RlimitSpec {
    /// Returns the kernel's defaults, as [`Rlimits::kernel_defaults`] holds them (none of these
    /// five scales with memory).
    fn default() -> Self {
        let kernel = Rlimits::kernel_defaults(0);
        Self {
            memlock: kernel.get(Resource::Memlock),
            rtprio: kernel.get(Resource::Rtprio),
            nice: kernel.get(Resource::Nice),
            stack: kernel.get(Resource::Stack),
            nofile: kernel.get(Resource::Nofile),
        }
    }
}

/// One cgroup's hugetlb controller files for one page size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HugetlbLimit {
    /// `hugetlb.<size>.max`, bytes.
    pub max: Limit,
    /// Starting state of `hugetlb.<size>.current`, bytes.
    pub current: u64,
    /// `hugetlb.<size>.rsvd.max`, bytes.
    pub rsvd_max: Limit,
    /// Starting state of `hugetlb.<size>.rsvd.current`, bytes.
    pub rsvd_current: u64,
}

impl Default for HugetlbLimit {
    fn default() -> Self {
        Self {
            max: Limit::Infinity,
            current: 0,
            rsvd_max: Limit::Infinity,
            rsvd_current: 0,
        }
    }
}

/// The limits of one cgroup (an ancestor of the SUT's, or the SUT's own).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CgroupLimits {
    /// `cpuset.cpus`; `None` inherits the parent's.
    pub cpuset: Option<CpuList>,
    /// `memory.max`, bytes.
    pub memory_max: Limit,
    /// `memory.high`, bytes.
    pub memory_high: Limit,
    /// The hugetlb controller's files, by page size.
    pub hugetlb: BTreeMap<PageSize, HugetlbLimit>,
}

impl Default for CgroupLimits {
    fn default() -> Self {
        Self {
            cpuset: None,
            memory_max: Limit::Infinity,
            memory_high: Limit::Infinity,
            hugetlb: BTreeMap::new(),
        }
    }
}

/// The SUT's cgroup and its ancestors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CgroupSpec {
    /// The SUT's cgroup path; `None` is [`DEFAULT_CGROUP_PATH`].
    pub path: Option<String>,
    /// `/proc/self/cgroup` reads `0::/`, as at a delegated cgroup namespace's root.
    pub namespace_root: bool,
    /// `cpuset.cpus` of the SUT's cgroup.
    pub cpuset: Option<CpuList>,
    /// `memory.max` of the SUT's cgroup.
    pub memory_max: Limit,
    /// `memory.high` of the SUT's cgroup.
    pub memory_high: Limit,
    /// The hugetlb files of the SUT's cgroup.
    pub hugetlb: BTreeMap<PageSize, HugetlbLimit>,
    /// The limits of slices above the SUT's cgroup, by path.
    pub ancestors: BTreeMap<String, CgroupLimits>,
}

impl Default for CgroupSpec {
    fn default() -> Self {
        Self {
            path: None,
            namespace_root: false,
            cpuset: None,
            memory_max: Limit::Infinity,
            memory_high: Limit::Infinity,
            hugetlb: BTreeMap::new(),
            ancestors: BTreeMap::new(),
        }
    }
}

impl CgroupSpec {
    /// Returns the SUT's cgroup path.
    #[must_use]
    pub fn path(&self) -> &str {
        self.path.as_deref().unwrap_or(DEFAULT_CGROUP_PATH)
    }

    /// Returns the SUT's own cgroup limits.
    #[must_use]
    pub fn limits(&self) -> CgroupLimits {
        CgroupLimits {
            cpuset: self.cpuset.clone(),
            memory_max: self.memory_max,
            memory_high: self.memory_high,
            hugetlb: self.hugetlb.clone(),
        }
    }
}

/// A model mount's filesystem type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MountKind {
    /// `tmpfs`.
    Tmpfs,
    /// `hugetlbfs`.
    Hugetlbfs,
    /// `ext4`, on a declared block device.
    Ext4,
    /// `xfs`, on a declared block device.
    Xfs,
    /// `btrfs`, on a declared block device.
    Btrfs,
}

impl MountKind {
    /// Returns `true` for a filesystem that lives on a block device, whose files survive a
    /// reboot; `false` for the RAM-backed ones.
    #[must_use]
    pub const fn is_on_disk(self) -> bool {
        matches!(self, Self::Ext4 | Self::Xfs | Self::Btrfs)
    }

    /// Returns the filesystem's name, as `/proc/self/mounts` writes it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Tmpfs => "tmpfs",
            Self::Hugetlbfs => "hugetlbfs",
            Self::Ext4 => "ext4",
            Self::Xfs => "xfs",
            Self::Btrfs => "btrfs",
        }
    }
}

/// One model mount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountSpec {
    /// The mount point.
    pub path: String,
    /// The filesystem type.
    pub kind: MountKind,
    /// A hugetlbfs mount's page size; `None` is the default huge page size.
    pub pagesize: Option<PageSize>,
    /// The size in bytes: the `size=` option of a tmpfs or hugetlbfs (`None` is unlimited for
    /// hugetlbfs and 256 MiB for tmpfs), or what `statfs` counts on a block device's filesystem
    /// (`None` is the device's size).
    pub size: Option<u64>,
    /// The block device an on-disk filesystem is on, by name; `None` for a RAM-backed one.
    pub device: Option<String>,
    /// The mount options, as `mount -o` takes them; `None` is `rw,relatime`.
    pub options: Option<String>,
    /// Directories under the mount point that exist from the start, relative to it.
    pub dirs: Vec<String>,
}

impl MountSpec {
    /// Returns a RAM-backed mount of `kind` at `path`, with no page size, size or directories.
    #[must_use]
    pub fn at(path: impl Into<String>, kind: MountKind) -> Self {
        Self {
            path: path.into(),
            kind,
            pagesize: None,
            size: None,
            device: None,
            options: None,
            dirs: Vec::new(),
        }
    }
}

/// A device's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    /// A GPU.
    Gpu,
    /// A network interface card.
    Nic,
    /// An FPGA card.
    Fpga,
    /// A data processing unit.
    Dpu,
    /// An NVMe controller that a program drives itself, without the kernel's block layer.
    Nvme,
}

/// The `udmabuf` driver's module parameters (`/sys/module/udmabuf/parameters`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UdmabufSpec {
    /// `size_limit_mb`: the largest dma-buf, in MiB.
    pub size_limit_mb: u64,
    /// `list_limit`: the most ranges one `UDMABUF_CREATE_LIST` takes.
    pub list_limit: u32,
}

impl Default for UdmabufSpec {
    /// Returns the module's defaults on Linux 7.0: 64 MiB and 1024 ranges.
    fn default() -> Self {
        Self { size_limit_mb: 64, list_limit: 1024 }
    }
}

/// One device of the inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSpec {
    /// The kind.
    pub kind: DeviceKind,
    /// The PCI address (`0000:01:00.0`).
    pub pci: String,
    /// The PCI vendor id.
    pub vendor: u16,
    /// The PCI device id.
    pub device: u16,
    /// The NUMA node; `None` reads `-1`.
    pub numa: Option<u32>,
    /// The bound driver's name.
    pub driver: Option<String>,
    /// The network interfaces it carries (`eth0`).
    pub interfaces: Vec<String>,
    /// A GPU's render node, its name under `/dev/dri`, as the inventory declares it; `None`,
    /// no node. Its minor number is the name's trailing digits.
    pub render_node: Option<String>,
    /// A GPU's UUID, which an import compares; `None` takes one made from its PCI address.
    pub uuid: Option<String>,
}

impl DeviceSpec {
    /// Returns the GPU's UUID: the declared one, or one made from its PCI address
    /// (`GPU-00000000-0000-0000-0000-000000100000` for `0000:10:00.0`), the same in every run.
    #[must_use]
    pub fn gpu_uuid(&self) -> String {
        self.uuid.clone().unwrap_or_else(|| {
            let hex: String = self.pci.chars().filter(char::is_ascii_hexdigit).collect();
            format!("GPU-00000000-0000-0000-0000-{hex:0>12}")
        })
    }
}

/// What a crash leaves of the last unsynced write.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CrashSpec {
    /// The last unsynced write of each file survives as a prefix.
    pub torn: bool,
    /// The prefix's length in bytes; `None` lets the machine's seed draw it.
    pub torn_prefix: Option<u64>,
}

impl CrashSpec {
    /// Returns how many bytes of an unsynced write of `len` bytes at file offset `at` survive a
    /// crash, the `nth` such write this boot torn: the declared prefix, or one the machine's
    /// `seed` and the boot `generation` draw, cut back to a whole number of `unit`-byte blocks
    /// of the file when the device under it writes `unit` bytes whole (`0`: no such unit). `0`
    /// when the declaration tears nothing.
    #[must_use]
    pub fn torn_len(&self, seed: u64, generation: u64, nth: u64, at: u64, len: u64, unit: u64) -> u64 {
        if !self.torn || len == 0 {
            return 0;
        }
        let kept = match self.torn_prefix {
            Some(n) => n.min(len),
            None => draw(seed, generation, nth) % (len + 1),
        };
        if unit == 0 {
            return kept;
        }
        // A tear falls between two units of the device, never inside one.
        let end = (at + kept) / unit * unit;
        end.saturating_sub(at)
    }
}

/// A value the seed, the boot and a counter fix (splitmix64's finaliser over the three).
fn draw(seed: u64, generation: u64, nth: u64) -> u64 {
    let mut z = seed ^ generation.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ nth.wrapping_mul(0xD1B5_4A32_D192_ED03);
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
