//! The declaration of the machine's block devices: drives, their partitions and the device-mapper
//! devices stacked over them.

/// The size of a drive that declares none: 1 GiB.
pub(crate) const DEFAULT_BLOCK_SIZE: u64 = 1 << 30;

/// What the kernel believes of a drive's volatile cache (`queue/write_cache`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum WriteCache {
    /// `write back`: a write is acknowledged from the cache, and a FLUSH makes it durable.
    #[default]
    WriteBack,
    /// `write through`: an acknowledged write is on the medium.
    WriteThrough,
}

impl WriteCache {
    /// Returns the text `queue/write_cache` reads.
    #[must_use]
    pub const fn sysfs(self) -> &'static str {
        match self {
            Self::WriteBack => "write back",
            Self::WriteThrough => "write through",
        }
    }
}

/// A device-mapper target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DmTarget {
    /// dm-crypt: `dm/uuid` reads `CRYPT-LUKS2-…`.
    Crypt,
    /// A linear mapping, as an LVM volume is: `dm/uuid` reads `LVM-…`.
    Linear,
}

/// A device-mapper device's stacking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmSpec {
    /// The target.
    pub target: DmTarget,
    /// The devices it sits over, by name: drives, partitions or other device-mapper devices.
    pub over: Vec<String>,
}

/// One partition of a drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionSpec {
    /// The partition's name; `None` is the kernel's (`nvme0n1p1`, `sda1`), by its place.
    pub name: Option<String>,
    /// The partition's size in bytes.
    pub size: u64,
}

/// What an nvme drive's controller shows beyond its model and firmware.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NvmeSpec {
    /// The driver's `poll_queues` parameter.
    pub poll_queues: u32,
    /// The controller's `queue_count`; `None` is one more than the online CPUs.
    pub queue_count: Option<u32>,
    /// The controller's NUMA node; `None` reads `-1`.
    pub numa: Option<u32>,
    /// The metadata bytes per block of the namespace's format in use; 0 for none.
    pub metadata: u16,
    /// Whether the controller completes commands in any order, not the order they were taken.
    pub complete_out_of_order: bool,
}

/// One block device: a drive, or a device-mapper device over others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockSpec {
    /// The kernel's name (`nvme0n1`, `sda`, `dm-0`).
    pub name: String,
    /// The model the drive reports.
    pub model: Option<String>,
    /// The firmware revision the drive reports.
    pub firmware: Option<String>,
    /// The size in bytes; `None` is 1 GiB for a drive and the first device below for a
    /// device-mapper device.
    pub size: Option<u64>,
    /// The kernel's view of the volatile cache.
    pub write_cache: WriteCache,
    /// Whether the drive takes FUA writes.
    pub fua: bool,
    /// The logical block size in bytes.
    pub logical_block: u32,
    /// The physical block size in bytes.
    pub physical_block: u32,
    /// The largest write the drive makes whole across a power loss, in bytes; 0 is none.
    pub atomic_write_max: u32,
    /// The drive's partitions, in order.
    pub partitions: Vec<PartitionSpec>,
    /// The stacking of a device-mapper device; `None` for a drive.
    pub dm: Option<DmSpec>,
    /// An nvme drive's controller facts.
    pub nvme: NvmeSpec,
}

impl BlockSpec {
    /// Returns a drive named `name` with the kernel's usual facts: 512-byte blocks, a write-back
    /// cache, no FUA, no atomic unit.
    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            model: None,
            firmware: None,
            size: None,
            write_cache: WriteCache::WriteBack,
            fua: false,
            logical_block: 512,
            physical_block: 512,
            atomic_write_max: 0,
            partitions: Vec::new(),
            dm: None,
            nvme: NvmeSpec::default(),
        }
    }

    /// Returns the nvme controller the name states (`nvme0` for `nvme0n1`), or `None` for a
    /// device of another transport.
    #[must_use]
    pub fn controller(&self) -> Option<&str> {
        let rest = self.name.strip_prefix("nvme")?;
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let ns = rest[digits..].strip_prefix('n')?;
        (digits > 0 && !ns.is_empty() && ns.bytes().all(|b| b.is_ascii_digit())).then(|| &self.name[.."nvme".len() + digits])
    }

    /// Returns the controller and namespace numbers the name states (`(0, 1)` for `nvme0n1`), or
    /// `None` for a device of another transport.
    #[must_use]
    pub fn nvme_numbers(&self) -> Option<(u32, u32)> {
        let rest = self.name.strip_prefix("nvme")?;
        let (c, ns) = rest.split_once('n')?;
        Some((c.parse().ok()?, ns.parse().ok()?))
    }

    /// Returns the name of partition `i` (from 0): the declared one, else the kernel's.
    #[must_use]
    pub fn partition_name(&self, i: usize) -> String {
        if let Some(n) = self.partitions.get(i).and_then(|p| p.name.clone()) {
            return n;
        }
        let sep = if self.name.ends_with(|c: char| c.is_ascii_digit()) { "p" } else { "" };
        format!("{}{sep}{}", self.name, i + 1)
    }
}
