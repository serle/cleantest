//! The kernel objects a test world models rather than makes: device nodes (a GPU's render node,
//! `/dev/udmabuf`), dma-bufs, sync files and DRM syncobjs. Each is a descriptor of the world's
//! own make (a memfd, or a pipe's read end for a sync file) that the program holds as it would
//! the kernel's, and the world's table says what it stands for.
//!
//! An object is found by its file's identity (`st_dev`, `st_ino`), never by its number: the
//! table holds a duplicate of each object's descriptor, so the identity is not reused while the
//! entry lives, and a number the program closed and reopened names something else. Every request
//! on an object is answered from the model (`fstatfs`, `statx`, `readlink` and `fdinfo` say what
//! the kernel would; the dma-buf, sync-file and syncobj requests change the model) and none
//! reaches the real kernel.

mod calls;
mod dma_buf;
mod fence;
mod rows;
mod syncobj;

use core::mem;
use std::{
    borrow::ToOwned,
    collections::BTreeMap,
    ffi::CStr,
    format, fs, io,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        linux::fs::MetadataExt as _,
    },
    path::Path,
    string::String,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

pub(super) use self::rows::objects_rows;
pub(crate) use self::{
    dma_buf::DmaBuf,
    fence::{Fence, SyncFile},
    syncobj::{DrmFile, Timeline},
};
use cleantest_machine::ObjectKey;
use worldports::Pid;

use crate::os::{children::Resident, ring::Face};
use cleantest_process::kernel as raw;

/// `DMA_BUF_MAGIC`: a dma-buf's filesystem.
pub(crate) const DMA_BUF_MAGIC: u64 = 0x444d_4142;
/// `ANON_INODE_FS_MAGIC`: a sync file's filesystem.
const ANON_INODE_FS_MAGIC: u64 = 0x0904_1934;
/// `HUGETLBFS_MAGIC`: a huge-page file's filesystem.
const HUGETLBFS_MAGIC: u64 = 0x9584_58f6;
/// `SOCKFS_MAGIC`: a socket's filesystem.
const SOCKFS_MAGIC: u64 = 0x534f_434b;
/// `TMPFS_MAGIC`: devtmpfs, a device node's filesystem.
const DEVTMPFS_MAGIC: u64 = 0x0102_1994;
/// DRM's major device number.
pub(crate) const DRM_MAJOR: u32 = 226;
/// The misc devices' major number, `/dev/udmabuf`'s.
const MISC_MAJOR: u32 = 10;
/// The minor number this world gives `/dev/udmabuf` (the kernel's is dynamic).
const UDMABUF_MINOR: u32 = 125;
/// The major number this world gives the NVMe generic devices (the kernel's is dynamic).
const NVME_GENERIC_MAJOR: u32 = 240;

/// The device numbers of `/dev/ng<controller>n<namespace>`: one minor per namespace, counted
/// from 0 across controllers of up to 1024 namespaces.
pub(crate) const fn nvme_generic_rdev(controller: u32, namespace: u32) -> (u32, u32) {
    (NVME_GENERIC_MAJOR, controller * 1024 + namespace.saturating_sub(1))
}

/// What a descriptor of the table stands for.
#[derive(Clone)]
pub(crate) enum Object {
    /// A render node's file.
    Drm(Arc<DrmFile>),
    /// `/dev/udmabuf`.
    Udmabuf,
    /// A dma-buf.
    DmaBuf(Arc<DmaBuf>),
    /// A sync file.
    SyncFile(Arc<SyncFile>),
    /// A syncobj's own descriptor (`HANDLE_TO_FD` without a sync file).
    Syncobj(Arc<Timeline>),
    /// An `io_uring` ring's descriptor: the simulated ring answers every call on it.
    Ring(Arc<Face>),
    /// A scripted child process, by its PID.
    Child(i32),
    /// A pidfd of a process inside the run.
    Resident(Arc<Resident>),
    /// A huge-page stand-in memfd, a file to every question but when its last descriptor closes.
    HugeFile(ObjectKey),
    /// An `AF_XDP` socket, by its number in the world's network.
    Xsk(u32),
    /// The netlink socket that holds a devmem binding, by the binding's id.
    DevmemBinding(u32),
    /// A TCP socket, by its number in the world's network.
    Tcp(u32),
    /// A UDP socket, by its number in the world's network.
    Udp(u32),
    /// A Unix socket with a name: its own path and its peer's, as the program gave them, and the
    /// PID of the process at the other end, where a process of this machine's is.
    Unix { local: Option<Arc<Path>>, peer: Option<Arc<Path>>, with: Option<Pid> },
    /// An NVMe namespace's generic character device, `/dev/ng<controller>n<namespace>`.
    NvmeGeneric { controller: u32, namespace: u32 },
}

impl Object {
    /// The link `/proc/self/fd/<n>` shows for the object.
    fn link(&self) -> String {
        match self {
            Self::Drm(f) => format!("/dev/dri/{}", f.name),
            Self::Udmabuf => "/dev/udmabuf".to_owned(),
            Self::DmaBuf(_) => "/dmabuf:".to_owned(),
            Self::SyncFile(_) => "anon_inode:sync_file".to_owned(),
            Self::Syncobj(_) => "anon_inode:syncobj_file".to_owned(),
            Self::Ring(_) => "anon_inode:[io_uring]".to_owned(),
            Self::Child(_) | Self::Resident(_) => "anon_inode:[pidfd]".to_owned(),
            Self::Xsk(n) | Self::DevmemBinding(n) | Self::Tcp(n) | Self::Udp(n) => format!("socket:[{n}]"),
            Self::Unix { .. } => "socket:[unix]".to_owned(),
            Self::HugeFile(_) => "/memfd:".to_owned(),
            Self::NvmeGeneric { controller, namespace } => format!("/dev/ng{controller}n{namespace}"),
        }
    }

    /// The filesystem `fstatfs` names for the object.
    const fn fs_type(&self) -> u64 {
        match self {
            Self::Drm(_) | Self::Udmabuf | Self::NvmeGeneric { .. } => DEVTMPFS_MAGIC,
            Self::DmaBuf(_) => DMA_BUF_MAGIC,
            Self::SyncFile(_) | Self::Syncobj(_) | Self::Ring(_) | Self::Child(_) | Self::Resident(_) => ANON_INODE_FS_MAGIC,
            Self::Xsk(_) | Self::DevmemBinding(_) | Self::Tcp(_) | Self::Udp(_) | Self::Unix { .. } => SOCKFS_MAGIC,
            Self::HugeFile(_) => HUGETLBFS_MAGIC,
        }
    }

    /// The device numbers of a node, `None` for an object that is no device.
    fn rdev(&self) -> Option<(u32, u32)> {
        match self {
            Self::Drm(f) => Some((DRM_MAJOR, f.minor)),
            Self::Udmabuf => Some((MISC_MAJOR, UDMABUF_MINOR)),
            Self::NvmeGeneric { controller, namespace } => Some(nvme_generic_rdev(*controller, *namespace)),
            Self::DmaBuf(_)
            | Self::SyncFile(_)
            | Self::Syncobj(_)
            | Self::Ring(_)
            | Self::Child(_)
            | Self::Resident(_)
            | Self::Xsk(_)
            | Self::DevmemBinding(_)
            | Self::Tcp(_)
            | Self::Udp(_)
            | Self::Unix { .. }
            | Self::HugeFile(_) => None,
        }
    }
}

/// An entry: the object, and the world's duplicate of its descriptor, which keeps its identity.
struct Entry {
    object: Object,
    /// The descriptors of it the parts hold; 0 for a node of the world's own files, whose entry
    /// stays.
    held: u32,
    /// Those of `held` that are on their way through a socket.
    sent: u32,
    _witness: OwnedFd,
}

impl Entry {
    /// The object, unless the descriptor is a file's like any other.
    fn modelled(&self) -> Option<Object> {
        (!matches!(self.object, Object::HugeFile(_))).then(|| self.object.clone())
    }
}

/// The table of one machine's modelled objects, and the stub fence every fenceless export shares.
pub(crate) struct Objects {
    table: Mutex<BTreeMap<(u64, u64), Entry>>,
    stub: Arc<Fence>,
}

impl Default for Objects {
    fn default() -> Self {
        Self {
            table: Mutex::new(BTreeMap::new()),
            stub: Fence::signalled(),
        }
    }
}

/// A descriptor's file identity: `(st_dev, st_ino)`.
fn identity(fd: BorrowedFd<'_>) -> io::Result<(u64, u64)> {
    let id = raw::fstat(fd)?.id;
    Ok((id.dev, id.ino))
}

impl Objects {
    fn table(&self) -> MutexGuard<'_, BTreeMap<(u64, u64), Entry>> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The signalled fence a fenceless export holds; one per machine, so merges of them keep one.
    pub(crate) fn stub(&self) -> Arc<Fence> {
        Arc::clone(&self.stub)
    }

    /// What `fd` stands for, if it is an object of the table.
    pub(crate) fn find(&self, fd: BorrowedFd<'_>) -> Option<Object> {
        let id = identity(fd).ok()?;
        self.table().get(&id).and_then(Entry::modelled)
    }

    /// What the descriptor numbered `n` of this process stands for, looked up through
    /// `/proc/self/fd/<n>` (no descriptor is borrowed from a number).
    pub(crate) fn find_number(&self, n: &str) -> Option<Object> {
        let m = fs::metadata(format!("/proc/self/fd/{n}")).ok()?;
        let id = (m.st_dev(), m.st_ino());
        self.table().get(&id).and_then(Entry::modelled)
    }

    /// `fd` entered as `object`.
    pub(crate) fn add(&self, fd: &OwnedFd, object: Object) -> io::Result<()> {
        let id = identity(fd.as_fd())?;
        let witness = raw::dup_cloexec(fd.as_fd())?;
        self.table().insert(
            id,
            Entry {
                object,
                held: 0,
                sent: 0,
                _witness: witness,
            },
        );
        Ok(())
    }

    /// `fd`, which the parts hold already, entered as `object`, or its entry made that.
    pub(crate) fn name_held(&self, fd: BorrowedFd<'_>, object: Object) -> io::Result<()> {
        let id = identity(fd)?;
        if let Some(e) = self.table().get_mut(&id) {
            e.object = object;
            return Ok(());
        }
        let witness = raw::dup_cloexec(fd)?;
        self.table().insert(
            id,
            Entry {
                object,
                held: 1,
                sent: 0,
                _witness: witness,
            },
        );
        Ok(())
    }

    /// The parts hold `fd`, one more descriptor of its object, if it is one.
    pub(crate) fn held(&self, fd: BorrowedFd<'_>) {
        if let Ok(id) = identity(fd)
            && let Some(e) = self.table().get_mut(&id)
        {
            e.held += 1;
        }
    }

    /// The world keeps `fd`, a duplicate of a descriptor the parts hold, if they hold one: a node
    /// of the world's own files stays without it.
    pub(crate) fn shared(&self, fd: BorrowedFd<'_>) {
        if let Ok(id) = identity(fd)
            && let Some(e) = self.table().get_mut(&id).filter(|e| e.held > 0)
        {
            e.held += 1;
        }
    }

    /// `fd` goes into a socket, which holds the object until it is received: its sender may close
    /// its own meanwhile. One that is never received keeps its entry to the world's end.
    pub(crate) fn sending(&self, fd: BorrowedFd<'_>) {
        if let Ok(id) = identity(fd)
            && let Some(e) = self.table().get_mut(&id).filter(|e| e.held > 0)
        {
            e.held += 1;
            e.sent += 1;
        }
    }

    /// `fd` came out of a socket and is held by whoever received it, or never went in and is held
    /// by its sender still.
    pub(crate) fn arrived(&self, fd: BorrowedFd<'_>) {
        if let Ok(id) = identity(fd)
            && let Some(e) = self.table().get_mut(&id).filter(|e| e.sent > 0)
        {
            e.held -= 1;
            e.sent -= 1;
        }
    }

    /// Forgets every object: the machine has ended.
    pub(crate) fn clear(&self) {
        let gone = mem::take(&mut *self.table());
        drop(gone);
    }

    /// The program is closing `fd`: the entry goes with the last descriptor of it, and its
    /// object is answered then.
    pub(crate) fn closing(&self, fd: BorrowedFd<'_>) -> Option<Object> {
        let id = identity(fd).ok()?;
        let mut table = self.table();
        let e = table.get_mut(&id).filter(|e| e.held > 0)?;
        e.held -= 1;
        if e.held > 0 {
            return None;
        }
        table.remove(&id).map(|e| e.object)
    }
}

/// A fresh descriptor of the world's to stand for an object: a memfd named for it, close on exec.
pub(crate) fn object_fd(name: &CStr) -> io::Result<OwnedFd> {
    raw::memfd_create(name, libc::MFD_CLOEXEC)
}

/// The descriptor number of a `/proc/self/fd/<n>` or `/proc/thread-self/fd/<n>` path under `dir`
/// (`fd` or `fdinfo`), if `path` is one.
pub(crate) fn proc_number<'p>(path: &'p Path, dir: &str) -> Option<&'p str> {
    let s = path.to_str()?;
    let rest = s.strip_prefix("/proc/self/").or_else(|| s.strip_prefix("/proc/thread-self/"))?;
    let n = rest.strip_prefix(dir)?.strip_prefix('/')?;
    n.bytes().all(|b| b.is_ascii_digit()).then_some(n)
}
