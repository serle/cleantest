//! The files and directories a [`SimFs`] opens: real descriptors, each call on them a catalogue
//! entry, journaled and a point a fault may fire on.

use core::fmt;
use std::{
    format, fs,
    io::{self, Read, Seek, SeekFrom, Write},
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    path::PathBuf,
    string::String,
    sync::Arc,
    vec::Vec,
};

use worldports::{IntoOwnedFd, IntoOwnedFdError, Leak, LendFd};

#[cfg(doc)]
use super::SimFs;
use super::{Shared, short, volume::is_aligned};
use crate::{alloc_depth::WorldCall, keep_for_process, machine::Hold};

/// A directory a [`SimFs`] opened: the real directory's descriptor and the path the SUT named.
pub struct SimDir {
    pub(super) fd: OwnedFd,
    pub(super) path: PathBuf,
    pub(super) _hold: Hold,
    pub(super) fs: Arc<Shared>,
}
/// Journals the keeping (`fs.leak dir <path>`) and holds the directory for the process.
impl Leak for SimDir {
    fn leak(self) {
        let _world = WorldCall::enter();
        self.fs.process.journal.record_text("fs", "leak", format!("dir {}", self.path.display()));
        keep_for_process(self);
    }
}
impl fmt::Debug for SimDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimDir").field("path", &self.path).field("fd", &self.fd).finish_non_exhaustive()
    }
}
impl AsFd for SimDir {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

/// A file a [`SimFs`] opened: a real file; writes are journaled and faults applied.
pub struct SimFile {
    pub(super) f: fs::File,
    pub(super) path: PathBuf,
    pub(super) _hold: Hold,
    /// The model's path when the file is a view of the machine: a write goes to the model.
    pub(super) view: Option<String>,
    pub(super) fs: Arc<Shared>,
    /// Opened with `O_DIRECT`: its writes are not page-cache bytes.
    pub(super) direct: bool,
    /// What a direct transfer here must be a multiple of, in bytes: the logical block of the
    /// device under the file. 0 when the file is not direct, or its filesystem states none.
    pub(super) dio_align: u32,
    /// A block device's own node: a write keeps the bytes it replaces for the crash model.
    pub(super) device: bool,
}

/// Whether descriptor `fd` was opened with `O_DIRECT`.
pub(super) fn is_direct(fd: BorrowedFd<'_>) -> bool {
    // SAFETY: `F_GETFL` on a live descriptor the caller borrows reads its flags only.
    let flags = unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&fd), libc::F_GETFL) };
    flags >= 0 && flags & libc::O_DIRECT != 0
}

impl fmt::Debug for SimFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimFile")
            .field("path", &self.path)
            .field("view", &self.view)
            .field("file", &self.f)
            .finish_non_exhaustive()
    }
}

// Each method a SUT calls on a world file is one catalogue entry (`fs.file.read_to_string`),
// counted once: the provided methods are written here, over the inner file, so std's default
// bodies never re-enter the counted `read` or `write`.
impl SimFile {
    fn fault(&self, call: &str) -> io::Result<()> {
        self.fs.fault(call, &self.path)
    }
    /// Refuses a direct transfer of `len` bytes to or from the buffer at `addr` that the device
    /// would refuse (`EINVAL`): the buffer, the length and the offset (`at`, or the file's
    /// cursor) are each a whole number of its logical blocks.
    pub(super) fn aligned(&self, addr: usize, len: usize, at: Option<u64>) -> io::Result<()> {
        if self.dio_align == 0 {
            return Ok(());
        }
        let at = match at {
            Some(at) => at,
            None => (&self.f).stream_position()?,
        };
        if is_aligned(self.dio_align, addr, len, at) {
            return Ok(());
        }
        self.fs.process.journal.record_text(
            "fs",
            "direct",
            format!("{} EINVAL ({len} bytes at {at}: not whole {}-byte blocks of the device)", self.path.display(), self.dio_align),
        );
        Err(io::Error::from_raw_os_error(libc::EINVAL))
    }
}
impl Read for SimFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let _world = WorldCall::enter();
        self.fault("file.read")?;
        let n = self.short("file.read", buf.len());
        self.aligned(buf.as_ptr().addr(), n, None)?;
        self.f.read(&mut buf[..n])
    }
    fn read_to_end(&mut self, buf: &mut Vec<u8>) -> io::Result<usize> {
        let _world = WorldCall::enter();
        self.fault("file.read_to_end")?;
        self.f.read_to_end(buf)
    }
    fn read_to_string(&mut self, buf: &mut String) -> io::Result<usize> {
        let _world = WorldCall::enter();
        self.fault("file.read_to_string")?;
        self.f.read_to_string(buf)
    }
    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        let _world = WorldCall::enter();
        self.fault("file.read_exact")?;
        self.aligned(buf.as_ptr().addr(), buf.len(), None)?;
        self.f.read_exact(buf)
    }
}
impl Write for SimFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _world = WorldCall::enter();
        self.fault("file.write")?;
        let buf = &buf[..self.short("file.write", buf.len())];
        self.fs.process.journal.record_text("fs", "file.write", format!("{} {}", self.path.display(), short(buf)));
        if let Some(m) = &self.view {
            return self.fs.write_view(m, buf);
        }
        self.aligned(buf.as_ptr().addr(), buf.len(), None)?;
        self.fs.before_write(self, None, buf.len())?;
        let n = self.f.write(buf)?;
        self.fs.wrote_at_cursor(self.f.as_fd(), n, self.direct)?;
        Ok(n)
    }
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        let _world = WorldCall::enter();
        self.fault("file.write_all")?;
        self.fs.process.journal.record_text("fs", "file.write", format!("{} {}", self.path.display(), short(buf)));
        if let Some(m) = &self.view {
            return self.fs.write_view(m, buf).map(drop);
        }
        self.aligned(buf.as_ptr().addr(), buf.len(), None)?;
        self.fs.before_write(self, None, buf.len())?;
        self.f.write_all(buf)?;
        self.fs.wrote_at_cursor(self.f.as_fd(), buf.len(), self.direct)
    }
    fn flush(&mut self) -> io::Result<()> {
        let _world = WorldCall::enter();
        self.fault("file.flush")?;
        self.f.flush()
    }
}
/// Journals the keeping (`fs.leak file <path>`) and holds the file for the process.
impl Leak for SimFile {
    fn leak(self) {
        let _world = WorldCall::enter();
        self.fs.process.journal.record_text("fs", "leak", format!("file {}", self.path.display()));
        keep_for_process(self);
    }
}
impl AsFd for SimFile {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.f.as_fd()
    }
}
/// The real file behind it: a library that borrows the number reads the bytes the world holds.
impl LendFd for SimFile {
    #[inline]
    fn lend_fd(&self) -> io::Result<BorrowedFd<'_>> {
        Ok(self.f.as_fd())
    }
}
/// Refused: the world models the file's writes (its view of the machine, its pages for a crash),
/// which a descriptor out of the world would bypass. The file is handed back.
impl IntoOwnedFd for SimFile {
    fn into_owned_fd(self) -> Result<OwnedFd, IntoOwnedFdError<Self>> {
        Err(IntoOwnedFdError::new(self))
    }
}
impl Seek for SimFile {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let _world = WorldCall::enter();
        self.fault("file.seek")?;
        self.f.seek(pos)
    }
}
