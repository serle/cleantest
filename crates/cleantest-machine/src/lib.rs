//! The simulated machine as data and answers: kernel, NUMA, pools, THP, rlimits, cgroups, mounts,
//! devices, PIDs and memory events. Sans-IO: the caller feeds it and asks it. Internal: no semver promise.

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest builds on Linux only");

mod block;
mod capture;
mod cgroups;
mod conformance;
mod devices;
mod errno;
mod events;
mod kernel;
mod machine;
mod mounts;
mod numa;
mod pids;
mod pools;
mod projections;
mod rlimits;
mod spec;
#[cfg(test)]
mod tests;
mod thp;

pub use block::{BlockFacts, Blocks};
pub use capture::spec_from_host;
pub use cgroups::{CgroupDir, Cgroups};
pub use conformance::{Mismatch, check, check_values};
pub use errno::Errno;
pub use events::{Events, MergeRefusal};
pub use kernel::{KernelRelease, ParseReleaseError};
pub use machine::Machine;
pub use mounts::{BTRFS_MAGIC, EXT4_MAGIC, HUGETLBFS_MAGIC, MountFacts, Mounts, TMPFS_MAGIC, XFS_MAGIC};
pub use numa::{CpuList, ParseCpuListError};
pub use pids::PidMap;
pub use pools::{ObjectKey, ObjectView, PoolView, Pools, Slot};
pub use projections::{ProcessView, Projection, VmArea};
pub use rlimits::{Cap, CapSet, Credentials, Limit, ParseCapError, Resource, Rlimit, Rlimits, SchedPolicy};
pub use spec::{
    BlockSpec, CgroupLimits, CgroupSpec, CpusSpec, CrashSpec, DeviceKind, DeviceSpec, DmSpec, DmTarget, HugetlbLimit, KernelSpec, MachineSpec, MountKind, MountSpec, NodeSpec, NvmeSpec, PageSize,
    ParsePageSizeError, PartitionSpec, PoolSpec, RlimitSpec, SpecError, ThpSpec, UdmabufSpec, UserSpec, VmSpec, WriteCache,
};
pub use thp::{ParseThpModeError, ThpMode};
