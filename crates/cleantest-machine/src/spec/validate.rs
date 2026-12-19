//! The checks a declaration passes before a machine is built, each refusal naming its key.

use std::{collections::BTreeSet, iter, ops::Range};

use thiserror::Error;

use super::{BlockSpec, MachineSpec, MountKind};
use crate::{kernel::KernelRelease, numa::CpuList, thp::ThpFile};

/// A declaration the model refuses, naming the key at fault.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum SpecError {
    /// A value that does not parse (`kernel.release: seven`).
    #[error("{key}: `{value}` is not {expected}")]
    Unparseable {
        /// The key.
        key: String,
        /// The value given.
        value: String,
        /// What was expected.
        expected: &'static str,
    },
    /// A value past the limit another key or the kernel sets (`used` above `nr`).
    #[error("{key}: {value} exceeds {bound} ({limit})")]
    Exceeds {
        /// The key.
        key: String,
        /// The value given.
        value: u64,
        /// What bounds it (`numa[0].hugepages.2MiB.nr`).
        bound: String,
        /// The bound's value.
        limit: u64,
    },
    /// A CPU list naming CPUs outside the one it must sit in (`cpus.isolated` outside the online CPUs).
    #[error("{key}: CPUs {outside} are not {within}")]
    NotWithin {
        /// The key.
        key: String,
        /// The CPUs outside.
        outside: CpuList,
        /// What it must sit in.
        within: &'static str,
    },
    /// A reference to something the declaration lacks (a device on node 3 of a 2-node machine).
    #[error("{key}: {missing} is not declared")]
    Absent {
        /// The key.
        key: String,
        /// What is missing.
        missing: String,
    },
    /// A second declaration of one thing (a CPU in two nodes, a mount point twice).
    #[error("{key}: {what} is declared twice")]
    Duplicate {
        /// The key.
        key: String,
        /// What is declared twice.
        what: String,
    },
}

impl SpecError {
    /// Returns the key at fault.
    #[must_use]
    pub fn key(&self) -> &str {
        match self {
            Self::Unparseable { key, .. } | Self::Exceeds { key, .. } | Self::NotWithin { key, .. } | Self::Absent { key, .. } | Self::Duplicate { key, .. } => key,
        }
    }
}

fn exceeds(key: String, value: u64, bound: String, limit: u64) -> SpecError {
    SpecError::Exceeds { key, value, bound, limit }
}

/// Checks a declaration, returning the first refusal.
///
/// # Errors
///
/// Returns the first [`SpecError`] the declaration breaks: a value that does not parse, a value
/// past its bound, CPUs outside the set they must sit in, or a reference to something undeclared.
pub(crate) fn validate(spec: &MachineSpec) -> Result<(), SpecError> {
    validate_kernel(spec)?;
    validate_numa(spec)?;
    validate_cpus(spec)?;
    validate_modes(spec)?;
    validate_limits(spec)?;
    validate_block(&spec.block)?;
    validate_places(spec)
}

fn validate_kernel(spec: &MachineSpec) -> Result<(), SpecError> {
    let k = &spec.kernel;
    if k.release.parse::<KernelRelease>().is_err() {
        return Err(SpecError::Unparseable {
            key: "kernel.release".into(),
            value: k.release.clone(),
            expected: "a kernel release (`7.0.0`)",
        });
    }
    if k.io_uring_disabled > 2 {
        return Err(exceeds("kernel.options.io_uring_disabled".into(), k.io_uring_disabled.into(), "the kernel's largest value".into(), 2));
    }
    for (option, value) in &k.config {
        if !matches!(value, 'y' | 'm' | 'n') {
            return Err(SpecError::Unparseable {
                key: format!("kernel.config.{option}"),
                value: value.to_string(),
                expected: "`y`, `m` or `n`",
            });
        }
    }
    Ok(())
}

fn validate_numa(spec: &MachineSpec) -> Result<(), SpecError> {
    if spec.numa.is_empty() {
        return Err(SpecError::Absent {
            key: "numa".into(),
            missing: "a node".into(),
        });
    }
    let count = spec.numa.len();
    let mut seen = CpuList::new();
    for (i, node) in spec.numa.iter().enumerate() {
        let shared = node.cpus.intersection(&seen);
        if !shared.is_empty() {
            return Err(SpecError::Duplicate {
                key: format!("numa[{i}].cpus"),
                what: format!("CPUs {shared}"),
            });
        }
        seen = seen.union(&node.cpus);
        if !node.distances.is_empty() && node.distances.len() != count {
            return Err(SpecError::Absent {
                key: format!("numa[{i}].distances"),
                missing: format!("a distance to each of the {count} nodes"),
            });
        }
        let mut pages_bytes = 0u64;
        for (size, pool) in &node.hugepages {
            let key = format!("numa[{i}].hugepages.{size}");
            if pool.used > pool.nr {
                return Err(exceeds(format!("{key}.used"), pool.used, format!("{key}.nr"), pool.nr));
            }
            if let Some(a) = pool.allocatable
                && pool.nr > a
            {
                return Err(exceeds(format!("{key}.nr"), pool.nr, format!("{key}.allocatable"), a));
            }
            pages_bytes = pages_bytes.saturating_add(pool.nr.saturating_mul(size.bytes()));
        }
        if pages_bytes > node.memory {
            return Err(exceeds(format!("numa[{i}].hugepages"), pages_bytes, format!("numa[{i}].memory"), node.memory));
        }
    }
    Ok(())
}

fn validate_cpus(spec: &MachineSpec) -> Result<(), SpecError> {
    let possible: CpuList = spec.numa.iter().fold(CpuList::new(), |acc, n| acc.union(&n.cpus));
    let online = spec.cpus.online.clone().unwrap_or_else(|| possible.clone());
    let outside = |list: &CpuList, of: &CpuList| list.iter().filter(|c| !of.contains(*c)).collect::<CpuList>();
    let o = outside(&online, &possible);
    if !o.is_empty() {
        return Err(SpecError::NotWithin {
            key: "cpus.online".into(),
            outside: o,
            within: "in any node",
        });
    }
    let o = outside(&spec.cpus.isolated, &online);
    if !o.is_empty() {
        return Err(SpecError::NotWithin {
            key: "cpus.isolated".into(),
            outside: o,
            within: "online",
        });
    }
    let cpusets = iter::once(("cgroup.cpuset".to_owned(), spec.cgroup.cpuset.as_ref())).chain(spec.cgroup.ancestors.iter().map(|(p, l)| (format!("cgroup.ancestors.{p}.cpuset"), l.cpuset.as_ref())));
    for (key, cpuset) in cpusets {
        if let Some(c) = cpuset {
            let o = outside(c, &possible);
            if !o.is_empty() {
                return Err(SpecError::NotWithin {
                    key,
                    outside: o,
                    within: "in any node",
                });
            }
        }
    }
    Ok(())
}

fn validate_modes(spec: &MachineSpec) -> Result<(), SpecError> {
    for (file, mode) in [
        (ThpFile::Enabled, spec.thp.enabled),
        (ThpFile::Defrag, spec.thp.defrag),
        (ThpFile::ShmemEnabled, spec.thp.shmem_enabled),
    ] {
        if !file.offers(mode) {
            return Err(SpecError::Unparseable {
                key: format!("thp.{}", file.name()),
                value: mode.to_string(),
                expected: "one of the file's modes",
            });
        }
    }
    if spec.vm.ksm_run > 2 {
        return Err(exceeds("vm.ksm.run".into(), spec.vm.ksm_run.into(), "the kernel's largest value".into(), 2));
    }
    for (knob, value) in &spec.vm.knobs {
        if value.split_whitespace().next().is_none() || value.split_whitespace().any(|t| t.parse::<i64>().is_err()) {
            return Err(SpecError::Unparseable {
                key: format!("vm.{knob}"),
                value: value.clone(),
                expected: "an integer (or integers)",
            });
        }
    }
    Ok(())
}

fn validate_limits(spec: &MachineSpec) -> Result<(), SpecError> {
    for (_, name, l) in spec.rlimits.entries() {
        if l.soft > l.hard {
            return Err(exceeds(
                format!("rlimits.{name}"),
                l.soft.value().unwrap_or(u64::MAX),
                format!("rlimits.{name}'s hard limit"),
                l.hard.value().unwrap_or(u64::MAX),
            ));
        }
    }
    Ok(())
}

fn validate_places(spec: &MachineSpec) -> Result<(), SpecError> {
    let path = spec.cgroup.path();
    if !path.starts_with('/') {
        return Err(SpecError::Unparseable {
            key: "cgroup.path".into(),
            value: path.to_owned(),
            expected: "an absolute path",
        });
    }
    for ancestor in spec.cgroup.ancestors.keys() {
        let is_ancestor = ancestor != "/" && path.strip_prefix(ancestor.as_str()).is_some_and(|rest| rest.starts_with('/'));
        if !is_ancestor {
            return Err(SpecError::Absent {
                key: format!("cgroup.ancestors.{ancestor}"),
                missing: format!("an ancestor `{ancestor}` of `{path}`"),
            });
        }
    }
    let mut points = BTreeSet::new();
    let mut mounted = BTreeSet::new();
    let sizes: BTreeSet<_> = spec.numa.iter().flat_map(|n| n.hugepages.keys().copied()).collect();
    for (i, m) in spec.mounts.iter().enumerate() {
        if !m.path.starts_with('/') {
            return Err(SpecError::Unparseable {
                key: format!("mounts[{i}].path"),
                value: m.path.clone(),
                expected: "an absolute path",
            });
        }
        if !points.insert(m.path.trim_end_matches('/')) {
            return Err(SpecError::Duplicate {
                key: format!("mounts[{i}].path"),
                what: m.path.clone(),
            });
        }
        validate_mount_device(spec, i, &mut mounted)?;
        if m.kind == MountKind::Hugetlbfs
            && let Some(ps) = m.pagesize
            && spec.is_accounted()
            && !sizes.contains(&ps)
        {
            return Err(SpecError::Absent {
                key: format!("mounts[{i}].pagesize"),
                missing: format!("a {ps} pool"),
            });
        }
    }
    for (i, d) in spec.devices.iter().enumerate() {
        if let Some(n) = d.numa
            && usize::try_from(n).map_or(true, |n| n >= spec.numa.len())
        {
            return Err(SpecError::Absent {
                key: format!("devices[{i}].numa"),
                missing: format!("node {n}"),
            });
        }
        if !is_bdf(&d.pci) {
            return Err(SpecError::Unparseable {
                key: format!("devices[{i}].pci"),
                value: d.pci.clone(),
                expected: "a PCI address (`0000:01:00.0`)",
            });
        }
    }
    Ok(())
}

/// Returns `true` for a PCI address in the `dddd:bb:dd.f` form.
fn is_bdf(s: &str) -> bool {
    let b = s.as_bytes();
    let hex = |r: Range<usize>| b.get(r).is_some_and(|x| x.iter().all(u8::is_ascii_hexdigit));
    b.len() == 12 && hex(0..4) && b[4] == b':' && hex(5..7) && b[7] == b':' && hex(8..10) && b[10] == b'.' && hex(11..12)
}

/// Every name the block declarations give: each device's, then its partitions'.
fn block_names(block: &[BlockSpec]) -> impl Iterator<Item = String> + '_ {
    block.iter().flat_map(|b| iter::once(b.name.clone()).chain((0..b.partitions.len()).map(|p| b.partition_name(p))))
}

fn validate_block(block: &[BlockSpec]) -> Result<(), SpecError> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (i, b) in block.iter().enumerate() {
        let key = |k: &str| format!("block[{i}].{k}");
        if b.name.is_empty() || b.name.contains('/') {
            return Err(SpecError::Unparseable {
                key: key("name"),
                value: b.name.clone(),
                expected: "a device name (`nvme0n1`, `sda`, `dm-0`)",
            });
        }
        for (k, v) in [("logical_block", b.logical_block), ("physical_block", b.physical_block)] {
            if v < 512 || !v.is_power_of_two() {
                return Err(SpecError::Unparseable {
                    key: key(k),
                    value: v.to_string(),
                    expected: "a power of two of at least 512 bytes",
                });
            }
        }
        if b.physical_block < b.logical_block {
            return Err(exceeds(key("logical_block"), b.logical_block.into(), key("physical_block"), b.physical_block.into()));
        }
        if !b.atomic_write_max.is_multiple_of(b.logical_block) {
            return Err(SpecError::Unparseable {
                key: key("atomic_write_max"),
                value: b.atomic_write_max.to_string(),
                expected: "a whole number of logical blocks",
            });
        }
        let parts = b.partitions.iter().map(|p| p.size).fold(0u64, u64::saturating_add);
        let size = b.size.unwrap_or(super::DEFAULT_BLOCK_SIZE);
        if parts > size {
            return Err(exceeds(key("partitions"), parts, key("size"), size));
        }
        if let Some(dm) = &b.dm {
            if !b.partitions.is_empty() {
                return Err(SpecError::Unparseable {
                    key: key("partitions"),
                    value: b.name.clone(),
                    expected: "a drive: a device-mapper device has no partitions here",
                });
            }
            // A device below is declared earlier, so no stack loops back on itself.
            let missing = if dm.over.is_empty() {
                Some("a device under it (`over`)".to_owned())
            } else {
                dm.over.iter().find(|o| !seen.contains(*o)).map(|o| format!("the block device `{o}`, before this entry,"))
            };
            if let Some(missing) = missing {
                return Err(SpecError::Absent { key: key("dm.over"), missing });
            }
        }
        for name in block_names(&block[i..=i]) {
            if !seen.insert(name.clone()) {
                return Err(SpecError::Duplicate { key: key("name"), what: name });
            }
        }
    }
    Ok(())
}

/// Checks mount `i`'s device: an on-disk filesystem names a declared block device no other
/// mount is on, and a RAM-backed one names none.
fn validate_mount_device<'a>(spec: &'a MachineSpec, i: usize, mounted: &mut BTreeSet<&'a str>) -> Result<(), SpecError> {
    let m = &spec.mounts[i];
    let key = format!("mounts[{i}].device");
    match (&m.device, m.kind.is_on_disk()) {
        (None, false) => Ok(()),
        (None, true) => Err(SpecError::Absent {
            key,
            missing: format!("the block device {} is on (`device`)", m.kind.name()),
        }),
        (Some(d), false) => Err(SpecError::Unparseable {
            key,
            value: d.clone(),
            expected: "absent: a tmpfs or hugetlbfs is on no block device",
        }),
        (Some(d), true) => {
            if !block_names(&spec.block).any(|n| n == *d) {
                return Err(SpecError::Absent {
                    key,
                    missing: format!("the block device `{d}`"),
                });
            }
            if !mounted.insert(d.as_str()) {
                return Err(SpecError::Duplicate {
                    key,
                    what: format!("a mount of `{d}`"),
                });
            }
            Ok(())
        }
    }
}
