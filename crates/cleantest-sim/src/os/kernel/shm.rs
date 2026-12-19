//! `SimKernel`'s shared-memory calls: a region's name is a file in the world's directory
//! (`shm/<name>`), removed on pass and kept on failure, where `PosixShm`'s `shm_open` and
//! `shm_unlink` reach it; a huge-page stand-in file answers `fstatfs` as the hugetlbfs file it
//! stands for.

use core::{any::Any, ffi::CStr};
use std::{
    fs::{self, OpenOptions},
    io,
    os::{
        fd::{BorrowedFd, OwnedFd},
        unix::fs::OpenOptionsExt,
    },
    path::PathBuf,
    vec::Vec,
};

use worldports::{ShmRegion, StatFs};
use worldports_host::PosixRegion;

use super::SimKernel;
use crate::{__private::WorldTie, os::memory::key_of};
use cleantest_process::kernel as raw;

/// hugetlbfs's `f_type` (`HUGETLBFS_MAGIC`).
const HUGETLBFS_MAGIC: u64 = 0x9584_58f6;

impl SimKernel {
    /// The file region `name` (`/orders`) is in the world's directory: `EINVAL` for an empty name
    /// or one with a `/` past its first.
    fn region_path(&self, name: &CStr) -> io::Result<PathBuf> {
        let einval = || io::Error::from_raw_os_error(libc::EINVAL);
        let n = name.to_str().map_err(|_| einval())?.trim_start_matches('/');
        if n.is_empty() || n.contains('/') {
            return Err(einval());
        }
        let dir = self.process().machine.run()?.join("shm");
        fs::create_dir_all(&dir)?;
        Ok(dir.join(n))
    }

    /// `shm_open`: region `name`'s file in the world's directory, read and write; a new one,
    /// exclusively, mode `0600`, when `create`.
    pub(super) fn region_open(&self, name: &CStr, create: bool) -> io::Result<OwnedFd> {
        let path = self.region_path(name)?;
        let mut opts = OpenOptions::new();
        opts.read(true).write(true);
        if create {
            opts.create_new(true).mode(0o600);
        }
        opts.open(path).map(OwnedFd::from)
    }

    /// `shm_unlink`: removes region `name`'s file.
    pub(super) fn region_unlink(&self, name: &CStr) -> io::Result<()> {
        fs::remove_file(self.region_path(name)?)
    }

    /// `fstatfs`: real, but a huge-page stand-in file (a memfd made with `MFD_HUGETLB`, a file of
    /// a modelled hugetlbfs) is answered as hugetlbfs, its block the simulated page, so its
    /// mappings are made in whole pages of that size (*True facts*, of the file the model has).
    pub(super) fn filesystem_of(&self, fd: BorrowedFd<'_>) -> io::Result<StatFs> {
        let mut s = raw::fstatfs(fd)?;
        let page = key_of(fd).ok().and_then(|key| self.host().huge_files.get(&key).copied());
        if let Some(page) = page {
            s.fs_type = HUGETLBFS_MAGIC;
            s.block_size = page as u64;
        }
        Ok(s)
    }
}

/// A region is its world's: a start that holds one mapped in another world is refused, as a
/// start that holds that world is.
impl WorldTie for PosixRegion<SimKernel> {
    fn __tie(&self) -> Vec<&dyn Any> {
        Vec::from([self as &dyn Any])
    }
}

/// The address of the region `tie` is, when it is a region a test world's `Shm` mapped: how a
/// start holding only a region is tied to the world whose record holds it.
pub(crate) fn region_tie(tie: &dyn Any) -> Option<usize> {
    tie.downcast_ref::<PosixRegion<SimKernel>>().map(|r| r.as_ptr().addr())
}
