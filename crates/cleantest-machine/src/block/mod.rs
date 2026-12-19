//! The block devices as the kernel numbers and stacks them: each drive, partition and
//! device-mapper device with its device number, its size, the queue facts it shows (a stacked
//! device's are its leaves'), what holds it and the FLUSH domains under it.

mod sysfs;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;

pub(crate) use self::sysfs::{project_block, project_class_block, project_dev_block, project_module_nvme, project_nvme};
use crate::spec::{BlockSpec, DEFAULT_BLOCK_SIZE, DmTarget, WriteCache};

/// The major number of an nvme namespace and of its partitions (the extended block major).
const BLKEXT_MAJOR: u32 = 259;
/// The major number of a device-mapper device.
const DM_MAJOR: u32 = 253;
/// The major number of a SCSI disk; each disk owns sixteen minors.
const SD_MAJOR: u32 = 8;

/// What a block device shows of itself, with a stacked device's facts taken from its leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockFacts {
    /// The kernel's name (`nvme0n1`, `nvme0n1p1`, `dm-0`).
    pub name: String,
    /// The device number, `(major, minor)`.
    pub dev: (u32, u32),
    /// The size in bytes.
    pub size: u64,
    /// The logical block size in bytes: what a direct read or write must be a multiple of.
    pub logical_block: u32,
    /// The physical block size in bytes.
    pub physical_block: u32,
    /// The largest write made whole across a power loss, in bytes; 0 is none.
    pub atomic_write_max: u32,
    /// The kernel's view of the volatile cache.
    pub write_cache: WriteCache,
    /// Whether FUA writes are taken.
    pub fua: bool,
    /// Whether the device has poll queues, so its completions can be polled for (`io_poll`).
    pub polled: bool,
}

/// What a node of the table is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    /// A whole drive, with the nvme controller its name states.
    Disk { controller: Option<String> },
    /// A partition of the drive at `disk`, the `number`th from 1, starting at byte `start`.
    Partition { disk: usize, number: u32, start: u64 },
    /// A device-mapper device over the nodes `over`.
    Dm { target: DmTarget, over: Vec<usize> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    facts: BlockFacts,
    node: Node,
    /// The index of the declaration the node comes from.
    spec: usize,
}

/// The machine's block devices, numbered and stacked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Blocks {
    specs: Vec<BlockSpec>,
    entries: Vec<Entry>,
    /// The online CPUs' count, for a controller's `queue_count`.
    cpus: u32,
}

impl Blocks {
    /// Numbers and stacks the declared devices. The declaration is valid: every device a
    /// device-mapper device names is declared before it.
    pub(crate) fn new(specs: &[BlockSpec], cpus: u32) -> Self {
        let mut entries: Vec<Entry> = Vec::new();
        let (mut ext_minor, mut sd_disks, mut dm_minor) = (0u32, 0u32, 0u32);
        for (i, s) in specs.iter().enumerate() {
            let own = |dev, size| BlockFacts {
                name: s.name.clone(),
                dev,
                size,
                logical_block: s.logical_block,
                physical_block: s.physical_block,
                atomic_write_max: s.atomic_write_max,
                write_cache: s.write_cache,
                fua: s.fua,
                polled: s.nvme.poll_queues > 0,
            };
            if let Some(dm) = &s.dm {
                let over: Vec<usize> = dm.over.iter().filter_map(|n| entries.iter().position(|e| e.facts.name == *n)).collect();
                let minor = s.name.strip_prefix("dm-").and_then(|n| n.parse().ok()).unwrap_or(dm_minor);
                dm_minor = dm_minor.max(minor + 1);
                let below: Vec<&BlockFacts> = over.iter().map(|&o| &entries[o].facts).collect();
                let size = s.size.or_else(|| below.first().map(|b| b.size)).unwrap_or(DEFAULT_BLOCK_SIZE);
                let facts = BlockFacts {
                    logical_block: below.iter().map(|b| b.logical_block).max().unwrap_or(s.logical_block),
                    physical_block: below.iter().map(|b| b.physical_block).max().unwrap_or(s.physical_block),
                    atomic_write_max: below.iter().map(|b| b.atomic_write_max).min().unwrap_or(0),
                    write_cache: if below.iter().any(|b| b.write_cache == WriteCache::WriteBack) {
                        WriteCache::WriteBack
                    } else {
                        WriteCache::WriteThrough
                    },
                    fua: !below.is_empty() && below.iter().all(|b| b.fua),
                    polled: !below.is_empty() && below.iter().all(|b| b.polled),
                    ..own((DM_MAJOR, minor), size)
                };
                let node = Node::Dm { target: dm.target, over };
                entries.push(Entry { facts, node, spec: i });
                continue;
            }
            let controller = s.controller().map(str::to_owned);
            let size = s.size.unwrap_or(DEFAULT_BLOCK_SIZE);
            let dev = if controller.is_some() {
                ext_minor += 1;
                (BLKEXT_MAJOR, ext_minor - 1)
            } else {
                sd_disks += 1;
                (SD_MAJOR, (sd_disks - 1) * 16)
            };
            let disk = entries.len();
            entries.push(Entry {
                facts: own(dev, size),
                node: Node::Disk { controller },
                spec: i,
            });
            let mut start = 0u64;
            for (p, part) in s.partitions.iter().enumerate() {
                let number = u32::try_from(p + 1).unwrap_or(u32::MAX);
                let dev = if dev.0 == BLKEXT_MAJOR {
                    ext_minor += 1;
                    (BLKEXT_MAJOR, ext_minor - 1)
                } else {
                    (SD_MAJOR, dev.1 + number)
                };
                let facts = BlockFacts {
                    name: s.partition_name(p),
                    ..own(dev, part.size)
                };
                let node = Node::Partition { disk, number, start };
                entries.push(Entry { facts, node, spec: i });
                start += part.size;
            }
        }
        Self { specs: specs.to_vec(), entries, cpus }
    }

    fn index(&self, name: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.facts.name == name)
    }

    /// Returns the facts of the device named `name`: a drive, a partition or a stacked device.
    #[must_use]
    pub fn facts(&self, name: &str) -> Option<&BlockFacts> {
        self.index(name).map(|i| &self.entries[i].facts)
    }

    /// Returns every device's name, drives first as declared, each followed by its partitions.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| e.facts.name.as_str())
    }

    /// Returns `true` when no block device is declared.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the FLUSH domains under the device `name`: for each drive at the bottom of its
    /// stack, the nvme controller (whose volatile cache every namespace shares) or the drive
    /// itself. A FLUSH that fails on one device may have dropped the cached writes of every
    /// device that shares a domain with it.
    #[must_use]
    pub fn flush_domains(&self, name: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut todo: Vec<usize> = self.index(name).into_iter().collect();
        while let Some(i) = todo.pop() {
            match &self.entries[i].node {
                Node::Disk { controller } => {
                    out.insert(controller.clone().unwrap_or_else(|| self.entries[i].facts.name.clone()));
                }
                Node::Partition { disk, .. } => todo.push(*disk),
                Node::Dm { over, .. } => todo.extend(over),
            }
        }
        out
    }

    /// Returns the device `name` and every device under it, down to its drives and their nvme
    /// controllers: the names a fault on any layer of its stack may give.
    #[must_use]
    pub fn stack(&self, name: &str) -> BTreeSet<String> {
        let mut out = self.flush_domains(name);
        let mut todo: Vec<usize> = self.index(name).into_iter().collect();
        while let Some(i) = todo.pop() {
            out.insert(self.entries[i].facts.name.clone());
            match &self.entries[i].node {
                Node::Disk { .. } => {}
                Node::Partition { disk, .. } => todo.push(*disk),
                Node::Dm { over, .. } => todo.extend(over),
            }
        }
        out
    }

    /// Returns `true` when the devices `a` and `b` share a FLUSH domain.
    #[must_use]
    pub fn shares_flush_domain(&self, a: &str, b: &str) -> bool {
        !self.flush_domains(a).is_disjoint(&self.flush_domains(b))
    }

    /// The names of the device-mapper devices directly over node `i`.
    fn holders(&self, i: usize) -> Vec<&str> {
        self.entries
            .iter()
            .filter(|e| matches!(&e.node, Node::Dm { over, .. } if over.contains(&i)))
            .map(|e| e.facts.name.as_str())
            .collect()
    }
}
