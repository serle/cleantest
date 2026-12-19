//! Dma-bufs: an exporter's buffer, its pages (the memfd ranges a udmabuf is made of), its
//! reservation of fences.
//!
//! A udmabuf is checked as the driver checks it (`drivers/dma-buf/udmabuf.c`): each range of a
//! memfd sealed against shrinking and not against writing, page-aligned, non-empty and inside the
//! file; at most `list_limit` ranges and `size_limit_mb` MiB in all. A mapping of the dma-buf is
//! a mapping of the memfd range under it, so a byte written through either is read through the
//! other.

use core::ops::Range;
use std::{
    format,
    fs::File,
    io,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::fs::FileExt as _,
    },
    string::String,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    vec,
    vec::Vec,
};

use cleantest_machine::UdmabufSpec;
use worldports::Seals;
use worldports_host::Fcntl;

use super::fence::Fence;
use crate::device::Exported;
use cleantest_process::kernel as raw;

/// The kernel's access bits for a dma-buf's sync requests.
pub(crate) const SYNC_READ: u32 = 1;
/// As [`SYNC_READ`].
pub(crate) const SYNC_WRITE: u32 = 2;

/// One range of a dma-buf's pages: a memfd (the world's own duplicate) and where in it.
pub(crate) struct Pages {
    pub(crate) memfd: OwnedFd,
    pub(crate) offset: u64,
    pub(crate) len: u64,
}

/// A dma-buf.
pub(crate) struct DmaBuf {
    pub(crate) exporter: String,
    pub(crate) size: u64,
    /// Its inode number, as `fdinfo` shows it.
    pub(crate) ino: u64,
    pub(crate) pages: Vec<Pages>,
    /// The device memory it was exported from, with its route; `None` for a udmabuf.
    pub(crate) device: Option<Exported>,
    state: Mutex<Reservation>,
}

/// A dma-buf's fences and brackets, under its lock.
#[derive(Default)]
struct Reservation {
    /// The fences of the work that writes it (a reader waits for these).
    write: Vec<Arc<Fence>>,
    /// The fences of the work that reads it (a writer waits for these too).
    read: Vec<Arc<Fence>>,
}

impl DmaBuf {
    pub(crate) fn new(exporter: &str, size: u64, ino: u64, pages: Vec<Pages>) -> Self {
        Self {
            exporter: exporter.into(),
            size,
            ino,
            pages,
            device: None,
            state: Mutex::new(Reservation::default()),
        }
    }

    /// Calls `each` on every part of `[at, at + len)`: its file, the offset there, and where it
    /// is in the range.
    fn spans(&self, at: u64, len: usize, mut each: impl FnMut(&File, u64, Range<usize>) -> io::Result<()>) -> io::Result<()> {
        let (mut start, end) = (0, at + len as u64);
        for p in &self.pages {
            let (from, to) = (at.max(start), end.min(start + p.len));
            if from < to {
                let file = File::from(raw::dup_cloexec(p.memfd.as_fd())?);
                let part = |x: u64| usize::try_from(x - at).unwrap_or(usize::MAX);
                each(&file, p.offset + (from - start), part(from)..part(to))?;
            }
            start += p.len;
        }
        Ok(())
    }

    /// The `len` bytes at `at`, as a card reads them.
    pub(crate) fn read_at(&self, at: u64, len: usize) -> io::Result<Vec<u8>> {
        let mut out = vec![0; len];
        self.spans(at, len, |file, offset, part| file.read_exact_at(&mut out[part], offset))?;
        Ok(out)
    }

    /// Writes `bytes` at `at`, as a card writes them.
    pub(crate) fn write_at(&self, at: u64, bytes: &[u8]) -> io::Result<()> {
        self.spans(at, bytes.len(), |file, offset, part| file.write_all_at(&bytes[part], offset))
    }

    /// The dma-buf, exported from device memory.
    pub(crate) fn exported(mut self, e: Exported) -> Self {
        self.device = Some(e);
        self
    }

    fn reservation(&self) -> MutexGuard<'_, Reservation> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The fences an access of `access` waits for, unsignalled ones only: the writers' for a
    /// read, every one for a write.
    pub(crate) fn fences_for(&self, access: u32) -> Vec<Arc<Fence>> {
        let r = self.reservation();
        let mut out: Vec<Arc<Fence>> = r.write.iter().filter(|f| !f.is_signalled()).cloned().collect();
        if access & SYNC_WRITE != 0 {
            out.extend(r.read.iter().filter(|f| !f.is_signalled()).cloned());
        }
        out
    }

    /// `fence` added as work of `access`: a write's to the writers, else to the readers.
    pub(crate) fn add_fence(&self, fence: Arc<Fence>, access: u32) {
        let mut r = self.reservation();
        if access & SYNC_WRITE != 0 {
            r.write.retain(|f| !f.is_signalled());
            r.write.push(fence);
        } else {
            r.read.retain(|f| !f.is_signalled());
            r.read.push(fence);
        }
    }

    /// The `fdinfo` report of the dma-buf's descriptor `flags` and position, as the kernel writes
    /// it.
    pub(crate) fn fdinfo(&self) -> String {
        format!(
            "pos:\t0\nflags:\t02000002\nmnt_id:\t0\nino:\t{}\nsize:\t{}\ncount:\t1\nexp_name:\t{}\nname:\t\n",
            self.ino, self.size, self.exporter
        )
    }

    /// The memfd and its offset under `[offset, offset + len)` of the dma-buf, when one range
    /// holds it all; `None` for a run across two ranges or past the end.
    pub(crate) fn under(&self, offset: u64, len: u64) -> Option<(BorrowedFd<'_>, u64)> {
        let mut at = 0;
        for p in &self.pages {
            if offset >= at && offset.checked_add(len)? <= at + p.len {
                return Some((p.memfd.as_fd(), p.offset + (offset - at)));
            }
            at += p.len;
        }
        None
    }
}

/// `EINVAL`, the driver's one refusal.
fn einval() -> io::Error {
    io::Error::from_raw_os_error(libc::EINVAL)
}

/// The ranges of a udmabuf, checked as the driver checks them, each with a duplicate of its
/// memfd the dma-buf keeps; the total size.
pub(crate) fn udmabuf_pages(items: &[(BorrowedFd<'_>, u64, u64)], limits: &UdmabufSpec, page: u64) -> io::Result<(Vec<Pages>, u64)> {
    if items.is_empty() || items.len() > limits.list_limit as usize {
        return Err(einval());
    }
    let mut pages = Vec::with_capacity(items.len());
    let mut total: u64 = 0;
    for &(fd, offset, len) in items {
        // A descriptor that is no memfd has no seals to read: the driver's `EINVAL` too.
        let seals = Seals::from_bits_retain(raw::fcntl(fd, Fcntl::GetSeals).map_err(|_| einval())?);
        if !seals.contains(Seals::SHRINK) || seals.intersects(Seals::WRITE | Seals::FUTURE_WRITE) {
            return Err(einval());
        }
        if len == 0 || !offset.is_multiple_of(page) || !len.is_multiple_of(page) {
            return Err(einval());
        }
        let end = offset.checked_add(len).ok_or_else(einval)?;
        if end > raw::fstat(fd)?.len {
            return Err(einval());
        }
        total = total.checked_add(len).ok_or_else(einval)?;
        if total > limits.size_limit_mb << 20 {
            return Err(einval());
        }
        pages.push(Pages {
            memfd: raw::dup_cloexec(fd)?,
            offset,
            len,
        });
    }
    Ok((pages, total))
}
