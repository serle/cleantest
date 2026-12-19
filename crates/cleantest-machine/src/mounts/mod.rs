//! Model mounts: tmpfs, hugetlbfs and the filesystems on declared block devices, what `statfs`
//! and `statx` say of each, and their two ids.

#[cfg(test)]
mod tests;

use crate::{
    block::Blocks,
    spec::{MountKind, MountSpec, PageSize},
};

/// `TMPFS_MAGIC`, tmpfs's `f_type`.
pub const TMPFS_MAGIC: u64 = 0x0102_1994;
/// `HUGETLBFS_MAGIC`, hugetlbfs's `f_type`.
pub const HUGETLBFS_MAGIC: u64 = 0x9584_58f6;
/// `EXT4_SUPER_MAGIC`, ext4's `f_type`.
pub const EXT4_MAGIC: u64 = 0xef53;
/// `XFS_SUPER_MAGIC`, xfs's `f_type`.
pub const XFS_MAGIC: u64 = 0x5846_5342;
/// `BTRFS_SUPER_MAGIC`, btrfs's `f_type`.
pub const BTRFS_MAGIC: u64 = 0x9123_683e;
/// `MNT_UNIQUE_ID_OFFSET`: every unique mount id is at least this.
pub(crate) const MNT_UNIQUE_ID_OFFSET: u64 = 1 << 31;

const TMPFS_BLOCK: u64 = 4096;
const TMPFS_DEFAULT_BLOCKS: u64 = 65_536;
const FIRST_MNT_ID: u64 = 36;
const FIRST_MINOR: u32 = 30;
const FIRST_UNIQUE: u64 = 39;
/// The block size an on-disk filesystem reports.
const DISK_BLOCK: u64 = 4096;
/// The options of an on-disk mount that declares none.
const DEFAULT_OPTIONS: &str = "rw,relatime";
/// The options the kernel shows per mount; every other one is the superblock's.
const PER_MOUNT: [&str; 9] = ["ro", "rw", "nosuid", "nodev", "noexec", "noatime", "nodiratime", "relatime", "nosymfollow"];

/// What `statfs` and `statx` answer for a file under a model mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MountFacts {
    /// The filesystem.
    pub kind: MountKind,
    /// `f_type`: the filesystem's magic number.
    pub f_type: u64,
    /// `f_bsize`: 4096 for tmpfs and an on-disk filesystem, the page size for hugetlbfs.
    pub bsize: u64,
    /// `f_blocks`.
    pub blocks: u64,
    /// `f_bfree` (and `f_bavail`).
    pub bfree: u64,
    /// `st_dev` as `(major, minor)`: the block device's for ext4 and xfs, an anonymous device
    /// for the others (btrfs gives each subvolume one).
    pub dev: (u32, u32),
    /// What a direct read or write of a file here must be a multiple of, in bytes; 0 where the
    /// filesystem states none (a RAM-backed one).
    pub dio_align: u32,
    /// The reusable mount id (`STATX_MNT_ID`, `mountinfo`'s first field).
    pub mnt_id: u64,
    /// The unique mount id (`STATX_MNT_ID_UNIQUE`), at least 2³¹, new after a crash.
    pub unique_id: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Mount {
    spec: MountSpec,
    pagesize: PageSize,
    mnt_id: u64,
    unique_id: u64,
    dev: (u32, u32),
    /// The size of the device under an on-disk filesystem, and its logical block.
    device: Option<(u64, u32)>,
}

/// The machine's model mounts, in mount order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mounts {
    mounts: Vec<Mount>,
    next_unique: u64,
}

impl Mounts {
    /// Mounts tmpfs at `/dev/shm` (unless declared) and then each declared mount, giving
    /// hugetlbfs without a page size `default_size` and an on-disk filesystem the number and
    /// size of its device in `blocks`.
    pub(crate) fn new(declared: &[MountSpec], default_size: PageSize, blocks: &Blocks) -> Self {
        let mut specs = Vec::new();
        if !declared.iter().any(|m| m.path.trim_end_matches('/') == "/dev/shm") {
            specs.push(MountSpec::at("/dev/shm", MountKind::Tmpfs));
        }
        specs.extend(declared.iter().cloned());
        let mut ids = (FIRST_MNT_ID..).zip(FIRST_MINOR..);
        let mounts = specs
            .into_iter()
            .map(|mut spec| {
                let (mnt_id, minor) = ids.next().unwrap_or((FIRST_MNT_ID, FIRST_MINOR));
                if spec.path.len() > 1 {
                    spec.path = spec.path.trim_end_matches('/').to_owned();
                }
                let pagesize = spec.pagesize.unwrap_or(default_size);
                let under = spec.device.as_deref().and_then(|d| blocks.facts(d));
                // btrfs answers an anonymous device number, never its block device's.
                let dev = match under {
                    Some(b) if spec.kind != MountKind::Btrfs => b.dev,
                    _ => (0, minor),
                };
                Mount {
                    spec,
                    pagesize,
                    mnt_id,
                    unique_id: 0,
                    dev,
                    device: under.map(|b| (b.size, b.logical_block)),
                }
            })
            .collect();
        let mut m = Self {
            mounts,
            next_unique: MNT_UNIQUE_ID_OFFSET + FIRST_UNIQUE,
        };
        m.remount();
        m
    }

    /// Gives every mount a new unique id, as a reboot does; reusable ids stay.
    pub(crate) fn remount(&mut self) {
        for m in &mut self.mounts {
            m.unique_id = self.next_unique;
            self.next_unique += 1;
        }
    }

    /// Returns the facts of the model mount holding `path` (the longest mount point that is
    /// `path` or a directory above it).
    #[must_use]
    pub fn mount_of(&self, path: &str) -> Option<MountFacts> {
        self.find(path).map(Mount::facts)
    }

    /// Returns every model mount point, in declaration order (`/dev/shm` among them).
    pub fn points(&self) -> impl Iterator<Item = &str> {
        self.mounts.iter().map(|m| m.spec.path.as_str())
    }
    /// Returns every model mount as declared, in mount order (`/dev/shm` among them).
    pub fn specs(&self) -> impl Iterator<Item = &MountSpec> {
        self.mounts.iter().map(|m| &m.spec)
    }
    /// Returns the declaration of the model mount holding `path`.
    #[must_use]
    pub fn spec_of(&self, path: &str) -> Option<&MountSpec> {
        self.find(path).map(|m| &m.spec)
    }

    /// Returns the mount point of the model mount holding `path`.
    #[must_use]
    pub fn mount_point_of(&self, path: &str) -> Option<&str> {
        self.find(path).map(|m| m.spec.path.as_str())
    }

    fn find(&self, path: &str) -> Option<&Mount> {
        self.mounts
            .iter()
            .filter(|m| {
                let point = m.spec.path.as_str();
                path == point || path.strip_prefix(point).is_some_and(|rest| rest.starts_with('/') || point == "/")
            })
            .max_by_key(|m| m.spec.path.len())
    }

    /// Returns the `/proc/self/mounts` lines of the model mounts.
    #[must_use]
    pub fn mounts_lines(&self) -> String {
        let mut out = String::new();
        for m in &self.mounts {
            match m.spec.kind {
                MountKind::Tmpfs => {
                    let size = m.spec.size.map(|s| format!(",size={}k", s >> 10)).unwrap_or_default();
                    out.push_str(&format!("tmpfs {} tmpfs rw,nosuid,nodev{size},inode64 0 0\n", m.spec.path));
                }
                MountKind::Hugetlbfs => {
                    let size = m.spec.size.map(|s| format!(",size={s}")).unwrap_or_default();
                    out.push_str(&format!(
                        "hugetlbfs {} hugetlbfs rw,nosuid,nodev,relatime,pagesize={}{size} 0 0\n",
                        m.spec.path,
                        m.pagesize.mount_option()
                    ));
                }
                kind => out.push_str(&format!("{} {} {} {} 0 0\n", m.source(), m.spec.path, kind.name(), m.options())),
            }
        }
        out
    }

    /// Returns the `/proc/self/mountinfo` lines of the model mounts (parent id 30).
    #[must_use]
    pub fn mountinfo_lines(&self) -> String {
        let mut out = String::new();
        for m in &self.mounts {
            let (major, minor) = m.dev;
            let (fs, opts) = match m.spec.kind {
                MountKind::Tmpfs => ("tmpfs", "rw,inode64".to_owned()),
                MountKind::Hugetlbfs => ("hugetlbfs", format!("rw,pagesize={}", m.pagesize.mount_option())),
                kind => {
                    let (per_mount, superblock) = m.split_options();
                    out.push_str(&format!(
                        "{} 30 {major}:{minor} / {} {per_mount} - {} {} {superblock}\n",
                        m.mnt_id,
                        m.spec.path,
                        kind.name(),
                        m.source()
                    ));
                    continue;
                }
            };
            out.push_str(&format!("{} 30 {major}:{minor} / {} rw,nosuid,nodev - {fs} {fs} {opts}\n", m.mnt_id, m.spec.path));
        }
        out
    }
}

impl Mount {
    /// The mount's source, as the mount table names it: the device's node.
    fn source(&self) -> String {
        self.spec.device.as_ref().map_or_else(|| self.spec.kind.name().to_owned(), |d| format!("/dev/{d}"))
    }
    /// The options, as declared.
    fn options(&self) -> &str {
        self.spec.options.as_deref().unwrap_or(DEFAULT_OPTIONS)
    }
    /// The options as `mountinfo` splits them: the mount's own, then the superblock's, each
    /// starting with `ro` or `rw`.
    fn split_options(&self) -> (String, String) {
        let all: Vec<&str> = self.options().split(',').map(str::trim).filter(|o| !o.is_empty()).collect();
        let access = if all.contains(&"ro") { "ro" } else { "rw" };
        let mut per_mount = vec![access];
        let mut superblock = vec![access];
        for o in all.into_iter().filter(|o| !matches!(*o, "ro" | "rw")) {
            if PER_MOUNT.contains(&o) { per_mount.push(o) } else { superblock.push(o) }
        }
        (per_mount.join(","), superblock.join(","))
    }
    fn facts(&self) -> MountFacts {
        let on_disk = |magic| {
            let size = self.spec.size.or(self.device.map(|d| d.0)).unwrap_or(0);
            (magic, DISK_BLOCK, size / DISK_BLOCK)
        };
        let (f_type, bsize, blocks) = match self.spec.kind {
            MountKind::Tmpfs => (TMPFS_MAGIC, TMPFS_BLOCK, self.spec.size.map_or(TMPFS_DEFAULT_BLOCKS, |s| s / TMPFS_BLOCK)),
            MountKind::Hugetlbfs => (HUGETLBFS_MAGIC, self.pagesize.bytes(), self.spec.size.map_or(0, |s| s / self.pagesize.bytes())),
            MountKind::Ext4 => on_disk(EXT4_MAGIC),
            MountKind::Xfs => on_disk(XFS_MAGIC),
            MountKind::Btrfs => on_disk(BTRFS_MAGIC),
        };
        MountFacts {
            kind: self.spec.kind,
            f_type,
            bsize,
            blocks,
            bfree: blocks,
            dev: self.dev,
            dio_align: self.device.map_or(0, |d| d.1),
            mnt_id: self.mnt_id,
            unique_id: self.unique_id,
        }
    }
}
