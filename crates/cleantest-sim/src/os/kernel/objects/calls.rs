//! `SimKernel`'s answers for the modelled objects: the opens that make them, the looks that
//! name them, and each request on them.

use core::{cmp::Ordering, ffi::CStr};
use std::{
    borrow::ToOwned,
    boxed::Box,
    format,
    fs::File,
    io,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd, RawFd},
        unix::fs::FileExt as _,
    },
    path::{Path, PathBuf},
    string::String,
    sync::Arc,
    vec,
    vec::Vec,
};

use worldports::{RlimitResource, SocketKind, StatFs, Statx, StatxMask, Timestamp};
use worldports_host::Kernel as _;

use super::{DmaBuf, DrmFile, Fence, Object, Objects, SyncFile, Timeline, dma_buf, object_fd, proc_number};
use crate::{
    device::{DeviceMemory, Exported, Route},
    fs::{model_path, parts},
    os::{kernel::SimKernel, ring::Face},
};
use cleantest_process::kernel as raw;

/// The device files every Linux machine has alike, opened as they are.
const PLAIN_DEVICES: [&str; 3] = ["/dev/null", "/dev/zero", "/dev/full"];

/// An `errno` as an error.
fn errno(e: i32) -> io::Error {
    io::Error::from_raw_os_error(e)
}

impl SimKernel {
    /// The world's table of modelled objects.
    pub(crate) fn objects(&self) -> &Objects {
        &self.process().machine.objects
    }

    /// `fd` entered as `object` and held in the machine's record as a `what`.
    pub(in crate::os::kernel) fn enter_object(&self, fd: OwnedFd, object: Object, what: &str) -> io::Result<OwnedFd> {
        self.objects().add(&fd, object)?;
        Ok(self.hold(fd, what))
    }

    /// A new `io_uring` ring's descriptor, held in the machine's record, and what it shows.
    pub(crate) fn ring_object(&self) -> io::Result<(OwnedFd, Arc<Face>)> {
        let (fd, end) = raw::socketpair(SocketKind::Stream)?;
        let face = Arc::new(Face::new(end));
        Ok((self.enter_object(fd, Object::Ring(Arc::clone(&face)), "io_uring")?, face))
    }

    /// Moves the scripted children up to the world's time, and makes the rings among `fds`
    /// readable if something of theirs is due; the next instant at which one of either moves.
    pub(crate) fn rings_told(&self, fds: impl IntoIterator<Item = RawFd>) -> Option<Timestamp> {
        let child = self.children_told();
        if !self.process().rings.any() {
            return child;
        }
        let now = self.process().machine.clock.now_unobserved();
        let told = fds.into_iter().filter_map(|n| {
            let Some(Object::Ring(face)) = self.objects().find_number(&format!("{n}")) else { return None };
            // SAFETY: the number is open, as the look-up of it just found, and the program, which
            // is waiting on it, keeps it so for this call.
            let fd = unsafe { BorrowedFd::borrow_raw(n) };
            face.show(fd, now, |waits| self.ready_now(waits));
            face.next(now)
        });
        told.chain(child).min()
    }

    /// A new descriptor, a memfd named `name`, standing for `object` and held as a `what`.
    pub(in crate::os::kernel) fn new_object(&self, name: &CStr, object: Object, what: &str) -> io::Result<OwnedFd> {
        self.enter_object(object_fd(name)?, object, what)
    }

    /// The NVMe namespace `fd` is the generic device of: `(controller, namespace)`.
    pub(crate) fn nvme_generic(&self, fd: BorrowedFd<'_>) -> Option<(u32, u32)> {
        match self.objects().find(fd) {
            Some(Object::NvmeGeneric { controller, namespace }) => Some((controller, namespace)),
            _ => None,
        }
    }

    /// A new sync file of `fences`, named `name`.
    pub(crate) fn new_sync_file(&self, name: &str, fences: Vec<Arc<Fence>>) -> io::Result<OwnedFd> {
        let (file, read) = SyncFile::new(name.to_owned(), fences)?;
        self.enter_object(read, Object::SyncFile(file), "sync file")
    }

    /// `openat` of an absolute path with no directory: a render node, `/dev/udmabuf` or a
    /// dma-buf's `fdinfo` from the model; a file under `/proc`, `/sys` or `/dev` opened for
    /// reading from the machine's projection; the plain device files as they are. Any other path
    /// is opened as it is.
    pub(crate) fn open_modelled(&self, dir: Option<BorrowedFd<'_>>, path: &Path, flags: i32, mode: u32) -> io::Result<OwnedFd> {
        if dir.is_some() || !path.is_absolute() {
            return raw::openat(dir, path, flags, mode);
        }
        if let Some(n) = proc_number(path, "fdinfo") {
            return match self.objects().find_number(n) {
                Some(Object::DmaBuf(b)) => self.text_fd(&b.fdinfo()),
                _ => raw::openat(None, path, flags, mode),
            };
        }
        let model = model_path(&parts(path));
        if PLAIN_DEVICES.contains(&model.as_str()) {
            return raw::openat(None, path, flags, mode);
        }
        if let Some(name) = model.strip_prefix("/dev/dri/") {
            let (minor, _gpu) = self.host().machine.render_node(name).ok_or_else(|| errno(libc::ENOENT))?;
            let fd = object_fd(c"cleantest-drm")?;
            return self.enter_object(fd, Object::Drm(Arc::new(DrmFile::new(name, minor))), "render node");
        }
        if model == "/dev/udmabuf" {
            if self.host().machine.spec().udmabuf.is_none() {
                return Err(errno(libc::ENOENT));
            }
            return self.enter_object(object_fd(c"cleantest-udmabuf")?, Object::Udmabuf, "device");
        }
        let top = model.trim_start_matches('/').split('/').next().unwrap_or("");
        if ["proc", "sys", "dev"].contains(&top) && flags & libc::O_ACCMODE == libc::O_RDONLY {
            let real = self.state.fs.projected(&model)?;
            return raw::openat(None, &real, flags, mode);
        }
        raw::openat(None, path, flags, mode)
    }

    /// A memfd holding `text`, read from its start: a report the model writes.
    fn text_fd(&self, text: &str) -> io::Result<OwnedFd> {
        let file = File::from(raw::memfd_create(c"cleantest-report", libc::MFD_CLOEXEC)?);
        // Written at its offset, so the descriptor's own position stays at the start.
        file.write_all_at(text.as_bytes(), 0)?;
        Ok(self.hold(OwnedFd::from(file), "descriptor"))
    }

    /// `readlinkat`: a modelled object's link from the model, any other as it is.
    pub(crate) fn link_modelled(&self, dir: Option<BorrowedFd<'_>>, path: &Path) -> io::Result<PathBuf> {
        if dir.is_none()
            && let Some(n) = proc_number(path, "fd")
            && let Some(object) = self.objects().find_number(n)
        {
            return Ok(PathBuf::from(object.link()));
        }
        raw::readlinkat(dir, path)
    }

    /// `statx` of a descriptor: a device node's from the model, any other as it is.
    pub(crate) fn statx_modelled(&self, fd: BorrowedFd<'_>, mask: StatxMask) -> io::Result<Statx> {
        let mut st = raw::statx(fd, mask)?;
        if let Some(rdev) = self.objects().find(fd).and_then(|o| o.rdev()) {
            st.mode = u16::try_from(libc::S_IFCHR | 0o666).unwrap_or(0);
            st.rdev = rdev;
            st.size = 0;
        }
        Ok(st)
    }

    /// `fstatfs` of a modelled object, or `None` for any other descriptor.
    pub(crate) fn statfs_modelled(&self, fd: BorrowedFd<'_>, real: StatFs) -> StatFs {
        match self.objects().find(fd) {
            Some(o) => StatFs { fs_type: o.fs_type(), ..real },
            None => real,
        }
    }

    /// The dma-buf `fd` stands for; `ENOTTY` for any other descriptor, as another file's driver
    /// answers a request it does not know.
    fn dma_buf_of(&self, fd: BorrowedFd<'_>) -> io::Result<Arc<DmaBuf>> {
        match self.objects().find(fd) {
            Some(Object::DmaBuf(b)) => Ok(b),
            _ => Err(errno(libc::ENOTTY)),
        }
    }
    /// The sync file `fd` stands for; `EINVAL` for any other descriptor.
    fn sync_file_of(&self, fd: BorrowedFd<'_>) -> io::Result<Arc<SyncFile>> {
        match self.objects().find(fd) {
            Some(Object::SyncFile(f)) => Ok(f),
            _ => Err(errno(libc::EINVAL)),
        }
    }
    /// The fence of the sync file `fd`: all of its fences, joined.
    pub(crate) fn fence_of(&self, fd: BorrowedFd<'_>) -> Option<Arc<Fence>> {
        self.sync_file_of(fd).ok().map(|f| Arc::clone(&f.all))
    }
    /// The render node's file `dev` stands for; `ENOTTY` for any other descriptor.
    fn drm_of(&self, dev: BorrowedFd<'_>) -> io::Result<Arc<DrmFile>> {
        match self.objects().find(dev) {
            Some(Object::Drm(f)) => Ok(f),
            _ => Err(errno(libc::ENOTTY)),
        }
    }

    /// `DMA_BUF_IOCTL_SYNC`: a CPU bracket started or ended.
    pub(crate) fn dma_buf_sync_modelled(&self, buf: BorrowedFd<'_>, access: u32, end: bool) -> io::Result<()> {
        if access == 0 || access & !(dma_buf::SYNC_READ | dma_buf::SYNC_WRITE) != 0 {
            return Err(errno(libc::EINVAL));
        }
        // A udmabuf's brackets order nothing the world models; device memory's are its rule.
        if let Some(e) = &self.dma_buf_of(buf)?.device {
            e.bracket(end);
        }
        Ok(())
    }
    /// `DMA_BUF_IOCTL_EXPORT_SYNC_FILE`: a sync file of the fences `access` waits for, or of the
    /// stub fence when there are none.
    pub(crate) fn dma_buf_export_modelled(&self, buf: BorrowedFd<'_>, access: u32) -> io::Result<OwnedFd> {
        let b = self.dma_buf_of(buf)?;
        let mut fences = b.fences_for(access);
        if fences.is_empty() {
            fences.push(self.objects().stub());
        }
        self.new_sync_file("dma-buf export", fences)
    }
    /// `DMA_BUF_IOCTL_IMPORT_SYNC_FILE`: `file`'s fences added as work of `access`.
    pub(crate) fn dma_buf_import_modelled(&self, buf: BorrowedFd<'_>, file: BorrowedFd<'_>, access: u32) -> io::Result<()> {
        let b = self.dma_buf_of(buf)?;
        let f = self.sync_file_of(file)?;
        b.add_fence(Arc::clone(&f.all), access);
        Ok(())
    }
    /// `SYNC_IOC_MERGE`: one sync file of both files' fences.
    pub(crate) fn sync_file_merge_modelled(&self, a: BorrowedFd<'_>, b: BorrowedFd<'_>, name: &CStr) -> io::Result<OwnedFd> {
        let (a, b) = (self.sync_file_of(a)?, self.sync_file_of(b)?);
        let fences = a.fences.iter().chain(&b.fences).cloned().collect();
        self.new_sync_file(&name.to_string_lossy(), fences)
    }
    /// `SYNC_IOC_FILE_INFO`.
    pub(crate) fn sync_file_info_modelled(&self, file: BorrowedFd<'_>) -> io::Result<(String, i32, u32)> {
        Ok(self.sync_file_of(file)?.info())
    }

    /// `DRM_IOCTL_SYNCOBJ_CREATE`.
    pub(crate) fn syncobj_create_modelled(&self, dev: BorrowedFd<'_>, signalled: bool) -> io::Result<u32> {
        Ok(self.drm_of(dev)?.add(Timeline::new(signalled)))
    }
    /// `DRM_IOCTL_SYNCOBJ_DESTROY`.
    pub(crate) fn syncobj_destroy_modelled(&self, dev: BorrowedFd<'_>, handle: u32) -> io::Result<()> {
        self.drm_of(dev)?.remove(handle)
    }
    /// `DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD`: the syncobj's own descriptor, or a sync file of its
    /// fence at `point`.
    pub(crate) fn syncobj_to_fd_modelled(&self, dev: BorrowedFd<'_>, handle: u32, sync_file: bool, point: u64) -> io::Result<OwnedFd> {
        let t = self.drm_of(dev)?.timeline(handle)?;
        if sync_file {
            let fence = t.fence_at(point)?;
            return self.new_sync_file("syncobj export", Vec::from([fence]));
        }
        self.enter_object(object_fd(c"cleantest-syncobj")?, Object::Syncobj(t), "syncobj")
    }
    /// `DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE`: a syncobj's descriptor as a new handle (`into` `None`),
    /// or a sync file's fences set as `into`'s at `point`.
    pub(crate) fn syncobj_from_fd_modelled(&self, dev: BorrowedFd<'_>, fd: BorrowedFd<'_>, into: Option<u32>, point: u64) -> io::Result<u32> {
        let file = self.drm_of(dev)?;
        match (into, self.objects().find(fd)) {
            (None, Some(Object::Syncobj(t))) => Ok(file.add(t)),
            (Some(h), Some(Object::SyncFile(f))) => {
                file.timeline(h)?.set(point, Arc::clone(&f.all));
                Ok(h)
            }
            _ => Err(errno(libc::EINVAL)),
        }
    }
    /// `DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL`: `point` added, signalled.
    pub(crate) fn syncobj_signal_modelled(&self, dev: BorrowedFd<'_>, handle: u32, point: u64) -> io::Result<()> {
        self.drm_of(dev)?.timeline(handle)?.set(point, Fence::signalled());
        Ok(())
    }
    /// `DRM_IOCTL_SYNCOBJ_QUERY`.
    pub(crate) fn syncobj_query_modelled(&self, dev: BorrowedFd<'_>, handle: u32) -> io::Result<u64> {
        Ok(self.drm_of(dev)?.timeline(handle)?.last())
    }
    /// `DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT`, as a look: done, or `ETIME`. A wait that waits is
    /// `SimOs`'s own, on the world's clock.
    pub(crate) fn syncobj_wait_modelled(&self, dev: BorrowedFd<'_>, handle: u32, point: u64) -> io::Result<()> {
        if self.drm_of(dev)?.timeline(handle)?.done(point) { Ok(()) } else { Err(errno(libc::ETIME)) }
    }
    /// `DRM_IOCTL_SYNCOBJ_EVENTFD`: adds one to `eventfd` once `point` has signalled.
    pub(crate) fn syncobj_eventfd_modelled(&self, dev: BorrowedFd<'_>, handle: u32, point: u64, eventfd: BorrowedFd<'_>) -> io::Result<()> {
        let timeline = self.drm_of(dev)?.timeline(handle)?;
        if !raw::is_eventfd(eventfd)? {
            return Err(errno(libc::EINVAL));
        }
        // The kernel's own reference: the program may close its descriptor.
        let counter = raw::dup_cloexec(eventfd)?;
        timeline.then(
            point,
            Box::new(move || {
                // A counter at its maximum takes no more and is readable already.
                let _ = raw::write(counter.as_fd(), &1_u64.to_ne_bytes());
            }),
        );
        Ok(())
    }
    /// `DRM_IOCTL_SYNCOBJ_TRANSFER`: `src`'s fence at `src_point` set as `dst`'s at `dst_point`.
    pub(crate) fn syncobj_transfer_modelled(&self, dev: BorrowedFd<'_>, dst: u32, dst_point: u64, src: u32, src_point: u64) -> io::Result<()> {
        let file = self.drm_of(dev)?;
        let fence = file.timeline(src)?.fence_at(src_point)?;
        file.timeline(dst)?.set(dst_point, fence);
        Ok(())
    }

    /// `UDMABUF_CREATE_LIST` on `/dev/udmabuf` (one item for `UDMABUF_CREATE`): a dma-buf over
    /// the memfd ranges, checked as the driver checks them.
    pub(crate) fn udmabuf_modelled(&self, dev: BorrowedFd<'_>, items: &[(BorrowedFd<'_>, u64, u64)]) -> io::Result<OwnedFd> {
        if !matches!(self.objects().find(dev), Some(Object::Udmabuf)) {
            return Err(errno(libc::ENOTTY));
        }
        let limits = self.host().machine.spec().udmabuf.ok_or_else(|| errno(libc::ENODEV))?;
        let page = raw::page_size() as u64;
        let (pages, size) = dma_buf::udmabuf_pages(items, &limits, page)?;
        let fd = object_fd(c"cleantest-dmabuf")?;
        let ino = raw::fstat(fd.as_fd())?.id.ino;
        self.enter_object(fd, Object::DmaBuf(Arc::new(DmaBuf::new("udmabuf", size, ino, pages))), "dma-buf")
    }

    /// The memfd and offset to map for a mapping of `len` bytes at `offset` of a modelled
    /// dma-buf `fd`, or `None` when `fd` is no dma-buf. A run across two of its ranges is
    /// `ENODEV` (the world maps one range at a time).
    pub(crate) fn dma_buf_backing(&self, fd: BorrowedFd<'_>, offset: u64, len: usize) -> Option<io::Result<(OwnedFd, u64)>> {
        let Some(Object::DmaBuf(b)) = self.objects().find(fd) else { return None };
        Some(match b.under(offset, len as u64) {
            Some((memfd, at)) => raw::dup_cloexec(memfd).map(|d| (d, at)),
            None => Err(errno(libc::ENODEV)),
        })
    }

    /// `F_DUPFD_CLOEXEC` from `floor`: real, the duplicate held in the machine's record; a floor
    /// at or past the model's `RLIMIT_NOFILE` soft limit is `EINVAL`, as the kernel answers.
    pub(crate) fn dup_from_modelled(&self, fd: BorrowedFd<'_>, floor: RawFd) -> io::Result<OwnedFd> {
        let soft = self.getrlimit(RlimitResource::Nofile)?.soft;
        if floor < 0 || soft.is_some_and(|s| u64::try_from(floor).is_ok_and(|f| f >= s)) {
            return Err(errno(libc::EINVAL));
        }
        raw::dup_cloexec_from(fd, floor).map(|d| self.hold(d, "descriptor"))
    }
    /// `kcmp` of a held descriptor and a number: real (it only looks the number up).
    pub(crate) fn kcmp_number_modelled(&self, fd: BorrowedFd<'_>, number: RawFd) -> io::Result<Ordering> {
        raw::kcmp_file_number(fd, number)
    }

    /// A dma-buf exported from device memory: its pages are the memory's own file, so a
    /// mapping of it is the memory; the importers read its exporter and route.
    pub(crate) fn export_device_memory(&self, memory: &DeviceMemory, exporter: &str, route: Route) -> io::Result<OwnedFd> {
        let backing = memory.backing().ok_or_else(|| io::Error::from(io::ErrorKind::Unsupported))?;
        let pages = vec![dma_buf::Pages {
            memfd: raw::dup_cloexec(backing)?,
            offset: memory.offset() as u64,
            len: memory.len() as u64,
        }];
        let fd = object_fd(c"cleantest-dmabuf")?;
        let ino = raw::fstat(fd.as_fd())?.id.ino;
        memory.mark_exported();
        let buf = DmaBuf::new(exporter, memory.len() as u64, ino, pages).exported(Exported::new(memory.clone(), route, exporter));
        self.enter_object(fd, Object::DmaBuf(Arc::new(buf)), "dma-buf")
    }
    /// What a dma-buf exported from device memory stands for, or `None`.
    pub(crate) fn exported_of(&self, fd: BorrowedFd<'_>) -> Option<Exported> {
        let Some(Object::DmaBuf(b)) = self.objects().find(fd) else { return None };
        b.device.clone()
    }
}
