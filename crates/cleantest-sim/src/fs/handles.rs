//! `SimFs::open_by_handle_at`: a handle opened under a mount of the world, declined when the
//! kernel resolves it outside the world; under a kernel sentinel (`FD_PIDFS_ROOT`) opened as
//! `Host` opens it.

use core::panic::Location;
use std::{
    borrow::ToOwned,
    format,
    fs::OpenOptions,
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd},
    path::PathBuf,
    sync::Arc,
};

use worldports::FileHandle;

use super::{SimFile, SimFs};
use crate::{machine::Hold, os::declined_panic};
use cleantest_process::kernel::{self, fd_path};

/// The kernel's `FD_PIDFS_ROOT` (`include/uapi/linux/fcntl.h`): a handle under it names a pidfd.
const FD_PIDFS_ROOT: RawFd = -10_002;

/// Whether `mount` is the pidfs sentinel, the one descriptor a handle opens under as `Host`'s
/// does; `AT_FDCWD` and every other number are checked against the world.
fn is_pidfs_root(mount: BorrowedFd<'_>) -> bool {
    mount.as_raw_fd() == FD_PIDFS_ROOT
}

impl SimFs {
    #[track_caller]
    pub(super) fn open_handle(&self, mount: BorrowedFd<'_>, handle: &FileHandle, opts: &OpenOptions) -> io::Result<SimFile> {
        self.0.enter_fd("open_by_handle_at", mount, str::to_owned)?;
        // The kernel's pidfs sentinel names no file of any world, and pidfs refuses the `O_PATH`
        // open: it opens as `Host`'s does. Every other descriptor, `AT_FDCWD` included, is
        // checked against the world.
        let f = if is_pidfs_root(mount) {
            kernel::open_by_handle_file(mount, handle, opts)?
        } else {
            let p = kernel::open_by_handle(mount, handle)?;
            // A handle names a file by its filesystem, not by a path, so the kernel may resolve
            // one outside the world's root: declined as a path outside the world is.
            if !self.0.is_ours(p.as_fd()) {
                let label = self.0.label(p.as_fd());
                drop(p);
                let msg = self.0.process.journal.decline(
                    "fs",
                    format!("open_by_handle_at {label}"),
                    format!(
                        "the handle names `{label}`, a file outside the test's world; the world holds the test's ordinary files only, so the handle is declined rather than opened on the real machine"
                    ),
                    Location::caller(),
                );
                declined_panic(msg);
                return Err(io::Error::from_raw_os_error(libc::EPERM));
            }
            opts.open(fd_path(p.as_fd()))?
        };
        let direct = super::resource::is_direct(f.as_fd());
        let dio_align = if direct { self.0.volume_of_fd(f.as_fd()).map_or(0, |v| v.dio_align) } else { 0 };
        let path = PathBuf::from(self.0.label(f.as_fd()));
        Ok(SimFile {
            _hold: Hold::new(&self.0.process, f.as_fd(), format!("file {}", path.display())),
            f,
            path,
            view: None,
            fs: Arc::clone(&self.0),
            direct,
            dio_align,
            device: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::BorrowedFd;

    use super::{FD_PIDFS_ROOT, is_pidfs_root};

    #[test]
    fn only_the_pidfs_sentinel_skips_the_worlds_check() {
        // SAFETY: each number is a kernel sentinel or a closed number, borrowed only for the
        // comparison and never used as a descriptor.
        let borrow = |fd| unsafe { BorrowedFd::borrow_raw(fd) };
        assert!(is_pidfs_root(borrow(FD_PIDFS_ROOT)));
        assert!(!is_pidfs_root(borrow(libc::AT_FDCWD)), "AT_FDCWD resolves on the real machine");
        assert!(!is_pidfs_root(borrow(-2)));
    }
}
