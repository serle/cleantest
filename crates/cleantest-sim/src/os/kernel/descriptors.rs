//! `SimKernel`'s descriptor and socket calls: real, each descriptor the parts make held in the
//! machine's record until it closes (a crash is refused while the process holds one). A
//! huge-page memfd is the model's stand-in, a plain memfd whose object the model accounts. A
//! named socket's path is the world's, bound and connected through `/proc/self/fd/<dir>/<name>`
//! so a long real path still fits a socket address.

use core::ffi::CStr;
use std::{
    format,
    fs::File,
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    path::{Path, PathBuf},
    sync::Arc,
    vec::Vec,
};

use worldports::{FdsTruncated, Fs, MemfdFlags};
use worldports_host::Leaked;

use super::{Held, SimKernel, frame, objects::Object};
use crate::{
    alloc_depth::WorldCall,
    keep_for_process,
    machine::Hold,
    os::{
        host::bytes,
        memory::{HugeObject, fd_name, key_of},
    },
    points::Transfer,
    site,
};
use cleantest_process::kernel as raw;

impl SimKernel {
    /// Records that the process holds `fd`, a `what` (`descriptor`, `socket`) the parts made.
    #[track_caller]
    pub(crate) fn hold(&self, fd: OwnedFd, what: &str) -> OwnedFd {
        self.hold_open(fd.as_fd(), what);
        fd
    }
    /// Records that the process holds `fd`, which a handle of the parts owns, as
    /// [`hold`](Self::hold) does.
    #[track_caller]
    fn hold_open(&self, fd: BorrowedFd<'_>, what: &str) {
        let hold = Hold::new(&self.state.process, fd, format!("{what} {}", fd_name(fd)));
        self.fds().insert(fd.as_raw_fd(), Held { _hold: hold });
        self.objects().held(fd);
    }
    /// The program took `fd` over from outside the world. The test's own process may have other
    /// owners of it; one inside a run has none, so it is taken back at that process's death.
    #[track_caller]
    pub(crate) fn taken_over(&self, fd: BorrowedFd<'_>) {
        if self.process().participant.as_resident().is_some() {
            self.hold_open(fd, "descriptor");
        }
    }

    /// `memfd_create`: real; with `MFD_HUGETLB`, the model's stand-in: a plain memfd whose object
    /// the model accounts as a hugetlb file. In `shm.create`, the region's own stand-in, whose
    /// pages its `ftruncate` reserves.
    #[track_caller]
    pub(super) fn memfd(&self, name: &CStr, flags: MemfdFlags) -> io::Result<OwnedFd> {
        let default = self.host().default_huge();
        let page = flags.huge_page(default);
        if frame::entry() == Some("shm.create") {
            let page = page.ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            self.refuse_uncharged("create", page)?;
            frame::note(|n| n.huge = Some(page));
            return raw::memfd_create(c"cleantest-hugetlb", libc::MFD_CLOEXEC);
        }
        let Some(page) = page else {
            return raw::memfd_create(name, flags.bits()).map(|fd| self.hold(fd, "descriptor"));
        };
        self.refuse_uncharged("memfd_create", page)?;
        let accounted = self.host().is_accounted();
        if accounted && !self.host().has_pool(page) {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let plain = flags.bits() & (libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING);
        let fd = raw::memfd_create(name, plain)?;
        let key = key_of(fd.as_fd())?;
        let mut h = self.host();
        if accounted {
            h.huge_object(key, page, false)?;
        }
        h.huge_files.insert(key, page);
        drop(h);
        self.objects().add(&fd, Object::HugeFile(key))?;
        Ok(self.hold(fd, "descriptor"))
    }

    /// `ftruncate`: real. In `shm.create`, the region's length, and for a huge-page region its
    /// pages reserved in the model's pools first (an accounted machine): `EINVAL` for a length
    /// that is not whole pages or a page size the machine has no pool of, `ENOMEM` when the pool
    /// cannot reserve.
    pub(super) fn size(&self, fd: BorrowedFd<'_>, len: u64) -> io::Result<()> {
        if frame::entry() == Some("shm.create")
            && let Some(page) = frame::note(|n| n.huge).flatten()
        {
            self.reserve_region(fd, len, page)?;
        }
        raw::ftruncate(fd, len)
    }

    /// A huge-page region's pages, reserved in the model's pools.
    fn reserve_region(&self, fd: BorrowedFd<'_>, len: u64, page: usize) -> io::Result<()> {
        if !len.is_multiple_of(page as u64) {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let host = Arc::clone(&self.process().machine.host);
        if !host.lock().is_accounted() {
            return Ok(());
        }
        if !host.lock().has_pool(page) {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let key = key_of(fd)?;
        host.lock().huge_object(key, page, false)?;
        let obj = Arc::new(HugeObject::new(&host, raw::dup_cloexec(fd)?, key, page, true));
        host.lock().huge_reserve(key, len / page as u64)?;
        frame::note(|n| n.object = Some(obj));
        Ok(())
    }

    /// `close`: real, its answer seen; the descriptor leaves the process's record, and an object
    /// of the model ends with its last one, whatever the answer.
    pub(super) fn close_held(&self, fd: OwnedFd) -> io::Result<()> {
        let _world = frame::entry().is_none().then(WorldCall::enter);
        let ended = self.objects().closing(fd.as_fd());
        let held = self.fds().remove(&fd.as_raw_fd());
        drop(held);
        let closed = raw::close(fd);
        if let Some(object) = &ended {
            self.object_ended(object);
        }
        closed
    }

    /// Closes `fd`, a duplicate the world itself kept of a descriptor of the program's: what it
    /// names ends with the last of them.
    pub(crate) fn let_go(&self, fd: OwnedFd) -> io::Result<()> {
        let ended = self.objects().closing(fd.as_fd());
        let closed = raw::close(fd);
        if let Some(object) = &ended {
            self.object_ended(object);
        }
        closed
    }

    /// The world's path of `path` as a socket address: `/proc/self/fd/<dir>/<name>`, with the
    /// directory held open for the call.
    pub(super) fn address(&self, path: &Path) -> io::Result<(File, PathBuf)> {
        let einval = || io::Error::from_raw_os_error(libc::EINVAL);
        let real = self.state.fs.real_path(path).ok_or_else(einval)?;
        let dir = real.parent().ok_or_else(einval)?;
        let name = real.file_name().ok_or_else(einval)?;
        let d = File::open(dir)?;
        let a = PathBuf::from(format!("/proc/self/fd/{}", d.as_raw_fd())).join(name);
        Ok((d, a))
    }

    /// `sendmsg` with descriptors: real. The socket holds the modelled objects among them until
    /// they are received.
    pub(super) fn send(&self, socket: BorrowedFd<'_>, fds: &[BorrowedFd<'_>], bytes: &[u8]) -> io::Result<usize> {
        // First: another thread may have received them by the time the call returns.
        fds.iter().for_each(|fd| self.objects().sending(*fd));
        raw::send_fds(socket, fds, bytes).inspect_err(|_| fds.iter().for_each(|fd| self.objects().arrived(*fd)))
    }

    /// A descriptor that came out of a socket: the process holds it, and the socket does no more.
    #[track_caller]
    fn take_in(&self, fd: OwnedFd) -> OwnedFd {
        let fd = self.hold(fd, "descriptor");
        self.objects().arrived(fd.as_fd());
        fd
    }

    /// `recvmsg`: real. A `short:` fault on `entry` cuts the buffer before the call; a
    /// `truncate: fds` one closes the descriptors that arrived, as the kernel closes those past a
    /// control buffer with no room, and answers the cut.
    #[track_caller]
    pub(super) fn receive(&self, entry: &'static str, socket: BorrowedFd<'_>, buf: &mut [u8], max_fds: usize) -> io::Result<(usize, Vec<OwnedFd>)> {
        let process = self.process();
        let since = process.machine.since_run_began();
        let cut = process.machine.faults.fire_transfer(&process.name, entry, site::current(), None, since);
        let room = match cut {
            Some(Transfer::Short(n)) => n.min(buf.len()),
            _ => buf.len(),
        };
        let (n, fds) = raw::recv_fds(socket, &mut buf[..room], max_fds).map_err(|e| FdsTruncated::rewrap(e, |f: OwnedFd| self.take_in(f)))?;
        let fds: Vec<OwnedFd> = fds.into_iter().map(|f| self.take_in(f)).collect();
        let got = fds.len();
        frame::note(|note| note.answer = Some(format!("{got} fd len={n}")));
        if let Some(Transfer::TruncateFds) = cut {
            frame::note(|note| note.after.push(("recv_fds", format!("truncated: {got} fd dropped (MSG_CTRUNC)"))));
            for f in fds {
                let _ = self.close_held(f);
            }
            return Err(io::Error::other(FdsTruncated::<OwnedFd>::new(n, Vec::new())));
        }
        Ok((n, fds))
    }

    /// A resource kept for the rest of the process (`Leak::leak`): journaled, and no longer a
    /// leak at the world's end. Its descriptor stays in the machine's record, held for good.
    pub(super) fn keep(&self, resource: Leaked<'_>) {
        let process = self.process();
        match resource {
            Leaked::Mapping { addr, len } => {
                process.maps.keep(addr.addr().get(), len.get());
                process.journal.record_text("os", "leak", format!("mapping {:#x}+{}", addr.addr().get(), bytes(len.get())));
            }
            Leaked::Fd(fd) => {
                process.journal.record_text("os", "leak", format!("fd {}", fd_name(fd)));
                // Taken out first: the record's lock is released before the kept resources' is
                // taken.
                let held = self.fds().remove(&fd.as_raw_fd());
                if let Some(held) = held {
                    keep_for_process(held);
                }
            }
            Leaked::Socket(fd) => {
                // Taken out first, as above.
                let held = self.fds().remove(&fd.as_raw_fd());
                if let Some(held) = held {
                    keep_for_process(held);
                }
            }
            Leaked::Ring { fd, in_flight } => {
                process.journal.record_text("os", "leak", format!("io_uring {} with {in_flight} in flight", fd_name(fd)));
                // Taken out first, as above.
                let held = self.fds().remove(&fd.as_raw_fd());
                if let Some(held) = held {
                    keep_for_process(held);
                }
            }
            Leaked::Region { addr, .. } => {
                // Taken out first: the record's lock is released before the journal's and the
                // kept resources' are taken.
                let region = self.regions().remove(&addr.addr().get());
                if let Some(region) = region {
                    self.kept_regions().push((addr.addr().get(), region.len, region.name.clone()));
                    process.journal.region_kept(region.id, &region.name);
                    keep_for_process(region);
                }
            }
            _ => {}
        }
    }

    /// A descriptor leaving the world as an `OwnedFd`: no longer the world's to hold.
    pub(super) fn drop_hold(&self, fd: BorrowedFd<'_>) {
        let held = self.fds().remove(&fd.as_raw_fd());
        drop(held);
    }
}
