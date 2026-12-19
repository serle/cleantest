//! What a file of the world is on: the filesystem of a declared `world.host.mounts` entry on a
//! block device, a block device's own node (`/dev/<name>`, a file of the device's size), or the
//! machine's root filesystem. A volume says which device a durability point reaches, what a
//! direct read or write must be a multiple of, and which device number its files carry.

use std::{
    borrow::ToOwned,
    format,
    fs::{self, OpenOptions},
    io,
    os::fd::BorrowedFd,
    path::{Path, PathBuf},
    string::String,
    vec,
    vec::Vec,
};

use cleantest_machine::{BlockFacts, Blocks, Machine, MountFacts, MountKind, MountSpec};
use cleantest_process::kernel::fd_path;
use worldports::{FileId, Metadata, Statx, StatxMask};

use super::{MODEL_DEV, MODEL_MNT_ID, MODEL_MNT_ID_UNIQUE, Shared};

/// What a volume is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VolumeKind {
    /// The machine's root filesystem, which declares no type: it answers as ext4 does.
    Root,
    /// A declared filesystem on a block device.
    Mounted(MountKind),
    /// A block device's own node, read and written raw.
    Device,
}

/// The filesystem or device under a file of the world.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Volume {
    /// Its name among the crash model's records (`root`, `mnt-38`, `dev-nvme0n1`).
    pub(super) id: String,
    pub(super) kind: VolumeKind,
    /// The block device under it, as declared; `None` for the root filesystem.
    pub(super) device: Option<String>,
    /// The real directory holding its files (for a device, the node itself).
    pub(super) at: PathBuf,
    /// What a direct read or write here must be a multiple of, in bytes; 0 where none is stated.
    pub(super) dio_align: u32,
    /// The largest write the device makes whole across a power loss, in bytes; 0 is none.
    pub(super) atomic_unit: u32,
    /// `st_dev` of its files, where the model states one.
    pub(super) dev: Option<(u32, u32)>,
    /// A device node's size in bytes.
    pub(super) device_len: Option<u64>,
    /// The mount's ids, reusable and unique.
    mnt: Option<(u64, u64)>,
}

impl Volume {
    /// The machine's root filesystem, under the world's `root`.
    fn root(root: &Path) -> Self {
        Self {
            id: "root".to_owned(),
            kind: VolumeKind::Root,
            device: None,
            at: root.to_path_buf(),
            dio_align: 0,
            atomic_unit: 0,
            dev: None,
            device_len: None,
            mnt: None,
        }
    }
    /// The node of the block device `b`.
    fn node(root: &Path, b: &BlockFacts) -> Self {
        Self {
            id: format!("dev-{}", b.name),
            kind: VolumeKind::Device,
            at: root.join("dev").join(&b.name),
            dio_align: b.logical_block,
            atomic_unit: b.atomic_write_max,
            dev: None,
            device_len: Some(b.size),
            device: Some(b.name.clone()),
            mnt: None,
        }
    }
    /// An NVMe namespace's generic character device, `/dev/ng<c>n<ns>`: an image of its own
    /// beside the block node's, which the simulated ring's NVMe commands reach.
    fn generic(root: &Path, b: &BlockFacts, name: String) -> Self {
        Self {
            id: format!("dev-{name}"),
            at: root.join("dev").join(&name),
            ..Self::node(root, b)
        }
    }
    /// The filesystem the mount `spec` declares on a block device, with the mount's `facts`.
    fn mounted(root: &Path, spec: &MountSpec, facts: &MountFacts, blocks: &Blocks) -> Self {
        Self {
            id: format!("mnt-{}", facts.mnt_id),
            kind: VolumeKind::Mounted(spec.kind),
            device: spec.device.clone(),
            at: root.join(spec.path.trim_start_matches('/')),
            dio_align: facts.dio_align,
            atomic_unit: spec.device.as_deref().and_then(|d| blocks.facts(d)).map_or(0, |b| b.atomic_write_max),
            dev: Some(facts.dev),
            device_len: None,
            mnt: Some((facts.mnt_id, facts.unique_id)),
        }
    }

    /// The filesystem whose answers this volume gives once it has aborted.
    pub(super) const fn filesystem(&self) -> MountKind {
        match self.kind {
            VolumeKind::Mounted(k) => k,
            VolumeKind::Root | VolumeKind::Device => MountKind::Ext4,
        }
    }
}

impl Shared {
    /// The block device whose node the model path `model` names (`/dev/nvme0n1`, or its
    /// namespace's generic device `/dev/ng0n1`).
    pub(super) fn device_node(&self, model: &str) -> Option<BlockFacts> {
        let name = model.strip_prefix("/dev/")?;
        let host = self.process.machine.host.lock();
        let blocks = host.machine.blocks();
        // An NVMe namespace's generic character device (`ng0n1`) stands for its namespace.
        let namespace = name.strip_prefix("ng").map(|rest| std::format!("nvme{rest}")).filter(|n| generic_name(n).is_some());
        blocks.facts(namespace.as_deref().unwrap_or(name)).cloned()
    }

    /// Whether the model path `model` is a real file of the world though it is under `/dev`: a
    /// block device's node, or `/dev` itself on a machine that declares one (so it lists them).
    pub(super) fn is_device_path(&self, model: &str) -> bool {
        match model.strip_prefix("/dev") {
            Some("") => !self.process.machine.host.lock().machine.blocks().is_empty(),
            Some(_) => self.device_node(model).is_some(),
            None => false,
        }
    }

    /// The volume holding the model path `model`; `None` for a RAM-backed mount (`/dev/shm`, a
    /// declared tmpfs or hugetlbfs), whose files no device holds.
    pub(super) fn volume_at(&self, model: &str) -> Option<Volume> {
        let root = self.files().root.get()?;
        let host = self.process.machine.host.lock();
        let blocks = host.machine.blocks();
        if let Some(b) = model.strip_prefix("/dev/").and_then(|name| blocks.facts(name)) {
            return Some(Volume::node(root, b));
        }
        let mounts = host.machine.mounts();
        let Some(spec) = mounts.spec_of(model) else { return Some(Volume::root(root)) };
        if !spec.kind.is_on_disk() {
            return None;
        }
        Some(Volume::mounted(root, spec, &mounts.mount_of(model)?, blocks))
    }

    /// The volume holding the real file `real` of the world.
    pub(super) fn volume_of(&self, real: &Path) -> Option<Volume> {
        let rest = real.strip_prefix(self.files().root.get()?).ok()?;
        self.volume_at(&format!("/{}", rest.display()))
    }

    /// The volume holding descriptor `fd`'s file, by the name the kernel gives it (a file with
    /// no name left still reads under its directory).
    pub(super) fn volume_of_fd(&self, fd: BorrowedFd<'_>) -> Option<Volume> {
        self.volume_of(&fs::read_link(fd_path(fd)).ok()?)
    }

    /// Every volume a device holds: the root's, each on-disk mount's, and each device's node.
    /// Read from `machine`, which the caller holds the host's lock over
    /// ([`volume_at`](Self::volume_at) takes that lock itself).
    pub(super) fn volumes_unlocked(&self, machine: &Machine) -> Vec<Volume> {
        let Some(root) = self.files().root.get() else { return Vec::new() };
        let blocks = machine.blocks();
        let mut out = vec![Volume::root(root)];
        for m in machine.mounts().specs().filter(|m| m.kind.is_on_disk()) {
            if let Some(v) = machine.mounts().mount_of(&m.path).map(|f| Volume::mounted(root, m, &f, blocks)) {
                out.push(v);
            }
        }
        out.extend(blocks.names().filter_map(|n| blocks.facts(n)).map(|b| Volume::node(root, b)));
        out.extend(
            blocks
                .names()
                .filter_map(|n| blocks.facts(n))
                .filter_map(|b| generic_name(&b.name).map(|g| Volume::generic(root, b, g))),
        );
        out
    }

    /// Makes what the machine's declaration puts in the files from the start: each on-disk
    /// mount's point and the directories it declares, and each block device's node, a sparse
    /// file of the device's size, durable as it stands.
    pub(super) fn build_volumes(&self) -> io::Result<()> {
        let (dirs, nodes): (Vec<String>, Vec<(String, u64)>) = {
            let host = self.process.machine.host.lock();
            let on_disk = host.machine.mounts().specs().filter(|m| m.kind.is_on_disk());
            let dirs = on_disk.flat_map(|m| [m.path.clone()].into_iter().chain(m.dirs.iter().map(|d| format!("{}/{d}", m.path)))).collect();
            let blocks = host.machine.blocks();
            let facts = || blocks.names().filter_map(|n| blocks.facts(n));
            let generic = facts().filter_map(|b| generic_name(&b.name).map(|g| (g, b.size)));
            (dirs, facts().map(|b| (b.name.clone(), b.size)).chain(generic).collect())
        };
        if dirs.is_empty() && nodes.is_empty() {
            return Ok(());
        }
        let root = self.root()?.to_path_buf();
        for d in dirs {
            fs::create_dir_all(root.join(d.trim_start_matches('/')))?;
        }
        for (name, size) in nodes {
            let node = root.join("dev").join(&name);
            OpenOptions::new().write(true).create(true).truncate(false).open(&node)?.set_len(size)?;
            self.crash()?.start_device(&node)?;
        }
        Ok(())
    }

    /// `m`, the metadata of the real file `real`, with the device number its volume states, or the
    /// model tmpfs's: never that of the real filesystem the world's files are on, which `statx` does
    /// not give either.
    pub(super) fn metadata_on(&self, real: &Path, m: Metadata) -> Metadata {
        let (major, minor) = self.volume_of(real).and_then(|v| v.dev).unwrap_or(MODEL_DEV);
        Metadata::new(m.len, m.kind, FileId::new(libc::makedev(major, minor), m.id.ino))
    }

    /// `s`, the kernel's `statx` of descriptor `fd` (a file of the world), as the model answers
    /// it: the volume's device number, mount id and direct-I/O alignment, or the model tmpfs's.
    pub(super) fn statx_on(&self, fd: BorrowedFd<'_>, mask: StatxMask, mut s: Statx) -> Statx {
        let unique = mask.contains(StatxMask::MNT_ID_UNIQUE);
        let volume = self.volume_of_fd(fd).filter(|v| v.dev.is_some());
        let (dev, (id, unique_id)) = volume.as_ref().and_then(|v| v.dev.zip(v.mnt)).unwrap_or((MODEL_DEV, (MODEL_MNT_ID, MODEL_MNT_ID_UNIQUE)));
        s.dev = dev;
        s.mnt_id = if unique { unique_id } else { id };
        if let Some(v) = volume
            && mask.contains(StatxMask::DIOALIGN)
        {
            s.mask = s.mask.union(StatxMask::DIOALIGN);
            s.dio_mem_align = v.dio_align;
            s.dio_offset_align = v.dio_align;
        }
        s
    }
}

/// Whether a direct transfer of `len` bytes at file offset `at`, to or from a buffer at address
/// `addr`, is one a device of `align`-byte logical blocks takes: each a whole number of blocks.
pub(super) fn is_aligned(align: u32, addr: usize, len: usize, at: u64) -> bool {
    let a = u64::from(align.max(1));
    (addr as u64).is_multiple_of(a) && (len as u64).is_multiple_of(a) && at.is_multiple_of(a)
}

impl super::SimFs {
    /// Each NVMe namespace's generic character device the world made: its controller and
    /// namespace numbers and its real path.
    pub(crate) fn generic_nodes(&self) -> Vec<(u32, u32, PathBuf)> {
        let Some(root) = self.0.files().root.get() else { return Vec::new() };
        let host = self.0.process.machine.host.lock();
        let names: Vec<String> = host.machine.blocks().names().filter_map(generic_name).collect();
        names
            .into_iter()
            .filter_map(|g| {
                let (c, ns) = g.strip_prefix("ng")?.split_once('n')?;
                let at = root.join("dev").join(&g);
                at.exists().then_some((c.parse().ok()?, ns.parse().ok()?, at))
            })
            .collect()
    }
}

/// The generic character device of NVMe namespace `name` (`ng0n1` for `nvme0n1`); `None` for any
/// other device, a partition's included.
pub(crate) fn generic_name(name: &str) -> Option<String> {
    let rest = name.strip_prefix("nvme")?;
    let (c, ns) = rest.split_once('n')?;
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    (digits(c) && digits(ns)).then(|| format!("ng{c}n{ns}"))
}
