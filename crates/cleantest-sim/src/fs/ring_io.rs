//! The files' side of the simulated ring: one operation's transfer or durability point on a
//! world descriptor, run by the same crash-model, writeback and device-node code as the files'
//! own calls, but named and faulted as the ring's `os.io_uring.<opcode>` alone.

use std::{
    format,
    fs::File,
    io::{self, Read as _, Write as _},
    os::{
        fd::{AsRawFd as _, BorrowedFd},
        unix::fs::FileExt as _,
    },
    path::Path,
    string::String,
    sync::{Arc, Weak},
};

use worldports::RwFlags;

use super::{Shared, SimFs, abort::Synced, sys};
use crate::{points::Transfer, site};
use cleantest_process::kernel::fd_path;

/// What one ring operation does to its file.
#[derive(Debug)]
pub(crate) enum RingIo<'b> {
    /// Reads into the bytes.
    Read(&'b mut [u8]),
    /// Writes the bytes.
    Write(&'b [u8]),
    /// A durability point: `fdatasync` when `data`, else `fsync`.
    Sync {
        /// Only the data and the metadata to read it back.
        data: bool,
    },
    /// Writeback of a range: never a durability point.
    Writeback,
}

/// The world's files, as the ring reaches them: a weak handle, so a ring that outlives its
/// world answers `EBADF` rather than keeping the world alive.
#[derive(Clone, Debug)]
pub(crate) struct RingFiles(Weak<Shared>);

impl SimFs {
    /// The handle the world's rings reach the files through.
    pub(crate) fn ring_files(&self) -> RingFiles {
        RingFiles(Arc::downgrade(&self.0))
    }
    /// Whether a polled ring takes the world file `fd`: it is on a drive with poll queues.
    pub(crate) fn polls(&self, fd: BorrowedFd<'_>) -> bool {
        self.0.polls(fd)
    }
}

impl RingFiles {
    /// Runs `io` for the ring's `opcode` on descriptor `fd`, at `at` (the file's cursor when
    /// `None`), with `flags`; answers the bytes moved (0 for a sync).
    #[track_caller]
    pub(crate) fn run(&self, opcode: &str, fd: BorrowedFd<'_>, at: Option<u64>, io: RingIo<'_>, flags: RwFlags) -> io::Result<usize> {
        let Some(fs) = self.0.upgrade() else { return Err(io::Error::from_raw_os_error(libc::EBADF)) };
        let call = format!("io_uring.{opcode}");
        let entry = format!("os.{call}");
        if let RingIo::Sync { data } = io {
            if fs.sync_point_as("os", &call, &entry, fd)? == Synced::Nothing {
                return Ok(0);
            }
            sys::sync(fd, data)?;
            fs.durable(fd, None)?;
            return Ok(0);
        }
        let label = fs.label(fd);
        let path = Path::new(&label);
        let since = fs.process.machine.since_run_began();
        fs.process.arrive(&entry, site::current(), Some(path));
        if let Some(f) = fs.process.machine.faults.fire(&fs.process.name, &entry, site::current(), Some(path), since, None) {
            fs.process.journal.record_text("os", &call, format!("{label} {}", f.errno_name));
            return Err(io::Error::from_raw_os_error(f.errno));
        }
        let cut = match fs.process.machine.faults.fire_transfer(&fs.process.name, &entry, site::current(), Some(path), since) {
            Some(Transfer::Short(n)) => Some(n),
            _ => None,
        };
        let file = File::from(fd.try_clone_to_owned()?);
        match io {
            RingIo::Read(buf) => {
                let len = cut.map_or(buf.len(), |n| n.min(buf.len()));
                let n = match at {
                    Some(at) => file.read_at(&mut buf[..len], at)?,
                    None => (&file).read(&mut buf[..len])?,
                };
                fs.process.journal.record_text("os", &call, format!("{label} {n} bytes at {}", place(at)));
                Ok(n)
            }
            RingIo::Write(bytes) => {
                let bytes = &bytes[..cut.map_or(bytes.len(), |n| n.min(bytes.len()))];
                let direct = is_direct(fd);
                let n = match at {
                    Some(at) => {
                        fs.before_rewrite(fd, at..at.saturating_add(bytes.len() as u64))?;
                        let n = file.write_at(bytes, at)?;
                        fs.wrote(fd, at..at + n as u64, direct)?;
                        n
                    }
                    None => {
                        let n = (&file).write(bytes)?;
                        fs.wrote_at_cursor(fd, n, direct)?;
                        n
                    }
                };
                fs.process.journal.record_text("os", &call, format!("{label} {n} bytes at {}", place(at)));
                if flags.contains(RwFlags::DSYNC) && fs.sync_point_as("os", &call, &entry, fd)? == Synced::Durable {
                    sys::sync(fd, true)?;
                    fs.durable(fd, None)?;
                }
                Ok(n)
            }
            RingIo::Writeback => {
                fs.process.journal.record_text("os", &call, label);
                Ok(0)
            }
            RingIo::Sync { .. } => Ok(0),
        }
    }
}

impl RingFiles {
    /// An NVMe write of `bytes` at byte `at` of the namespace device `fd`. With a volatile cache
    /// (`cached`) the write is in the device's cache until a flush covers it: its record number
    /// in the crash model is answered for that flush; without one it is durable at once.
    #[track_caller]
    pub(crate) fn nvme_write(&self, fd: BorrowedFd<'_>, at: u64, bytes: &[u8], cached: bool) -> io::Result<(usize, Option<u64>)> {
        let Some(fs) = self.0.upgrade() else { return Err(io::Error::from_raw_os_error(libc::EBADF)) };
        let (call, entry) = ("io_uring.nvme_write", "os.io_uring.nvme_write");
        let label = fs.label(fd);
        let since = fs.process.machine.since_run_began();
        fs.process.arrive(entry, site::current(), Some(Path::new(&label)));
        if let Some(f) = fs.process.machine.faults.fire(&fs.process.name, entry, site::current(), Some(Path::new(&label)), since, None) {
            fs.process.journal.record_text("os", call, format!("{label} {}", f.errno_name));
            return Err(io::Error::from_raw_os_error(f.errno));
        }
        let real = fd_path(fd);
        let record = if fs.files().root.get().is_some() {
            fs.crash()?.before_device_write(&real, at..at.saturating_add(bytes.len() as u64))?
        } else {
            None
        };
        let n = File::from(fd.try_clone_to_owned()?).write_at(bytes, at)?;
        let record = match (record, cached) {
            (Some(r), false) => {
                fs.crash()?.device_flushed_only(&real, &[r])?;
                None
            }
            (r, _) => r,
        };
        fs.process.journal.record_text("os", call, format!("{label} {n} bytes at {at}"));
        Ok((n, record))
    }

    /// An NVMe flush of the namespace device `fd`: a durability point (`flush:` and `lie:` act
    /// on it) that makes durable the writes recorded as `covered`; answers whether it did (a lie
    /// leaves them in the cache, for a later flush to cover).
    #[track_caller]
    pub(crate) fn nvme_flush(&self, fd: BorrowedFd<'_>, covered: &[u64]) -> io::Result<bool> {
        let Some(fs) = self.0.upgrade() else { return Err(io::Error::from_raw_os_error(libc::EBADF)) };
        if fs.sync_point_as("os", "io_uring.nvme_flush", "os.io_uring.nvme_flush", fd)? == Synced::Nothing || fs.files().root.get().is_none() {
            return Ok(false);
        }
        fs.crash()?.device_flushed_only(&fd_path(fd), covered)?;
        Ok(true)
    }
}

/// Where a transfer was: its offset, or the file's cursor.
fn place(at: Option<u64>) -> String {
    at.map_or_else(|| String::from("the cursor"), |at| format!("{at}"))
}

/// Whether `fd` was opened `O_DIRECT`.
fn is_direct(fd: BorrowedFd<'_>) -> bool {
    // SAFETY: `F_GETFL` reads the descriptor's status flags and touches no memory; `fd` is
    // open for the borrow.
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    flags >= 0 && flags & libc::O_DIRECT != 0
}
