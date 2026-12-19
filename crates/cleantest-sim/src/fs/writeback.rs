//! What a writeback error leaves behind, recorded beside each file's durable image in
//! `<world>/crash/files/<dev>-<ino>/`:
//!
//! - **`lost`**: the pages an `EIO` marked clean without writing them. They stay readable, but a
//!   later sync keeps their durable bytes until a write through the world rewrites them, as
//!   Linux's page cache does: a rewritten page is dirty again, whatever its bytes.
//! - **`dropped`**: the file as it stood at the error. A store through a shared mapping is not
//!   seen, so a lost page of a file this process maps shared counts as rewritten when it differs
//!   from its bytes here (the one place the model compares contents).
//! - **`direct`**: the pages written with `O_DIRECT` since the last whole-file sync. They never
//!   sat in the page cache, so an error marks none of them lost.
//! - **`wb`**: the file's error sequence (`errseq_t`): its count, the errno of the last error and
//!   whether any descriptor has reported it. Each descriptor samples it at its open; a sync on a
//!   descriptor whose sample is older answers the error once.
//!
//! `ENOSPC` and `EDQUOT` revert the failed pages to their durable bytes instead: ext4 with
//! delayed allocation invalidates the pages it could not allocate, so a read goes to the disk.
//!
//! A model checker tried the marking against the files' own writers and syncers: a lost page is
//! never made durable by a later sync, and one written again and synced survives.

use core::{ops::Range, sync::atomic::Ordering};
use std::{
    borrow::ToOwned,
    collections::BTreeSet,
    format, fs, io,
    io::{Seek, SeekFrom, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    string::{String, ToString},
    vec::Vec,
};

use super::{Shared, SimFile, abort::Synced, crash::Crash, fd_path, torn};
use crate::{points::Transfer, site};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};

/// The page the cache tracks dirtiness by.
pub(super) const PAGE: u64 = 4096;
/// The record of the pages an error left lost.
pub(super) const LOST: &str = "lost";
/// The record of the pages written with `O_DIRECT` since the last whole-file sync.
pub(super) const DIRECT: &str = "direct";
const DROPPED: &str = "dropped";
const WB: &str = "wb";

/// The pages `span` touches.
fn pages(span: &Range<u64>) -> Range<u64> {
    span.start / PAGE..span.end.div_ceil(PAGE)
}

/// Page `p` of `bytes`, short or empty past its end.
fn page(bytes: &[u8], p: u64) -> &[u8] {
    let at = usize::try_from(p * PAGE).unwrap_or(usize::MAX).min(bytes.len());
    let end = usize::try_from((p + 1) * PAGE).unwrap_or(usize::MAX).min(bytes.len());
    &bytes[at..end]
}

fn read_set(path: &Path) -> BTreeSet<u64> {
    fs::read_to_string(path).map(|t| t.split_whitespace().filter_map(|n| n.parse().ok()).collect()).unwrap_or_default()
}

/// Writes `set` to `path` aside and renames it over, or removes `path` when `set` is empty.
fn write_set(path: &Path, set: &BTreeSet<u64>) -> io::Result<()> {
    if set.is_empty() {
        return match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let text: Vec<String> = set.iter().map(ToString::to_string).collect();
    let aside = path.with_extension("aside");
    fs::write(&aside, text.join(" "))?;
    fs::rename(aside, path)
}

/// A file's error sequence: `(count, errno, seen)`.
fn read_wb(rec: &Path) -> Option<(u64, i32, bool)> {
    let t = fs::read_to_string(rec.join(WB)).ok()?;
    let mut f = t.split_whitespace();
    Some((f.next()?.parse().ok()?, f.next()?.parse().ok()?, f.next()? == "1"))
}

fn write_wb(rec: &Path, (seq, errno, seen): (u64, i32, bool)) -> io::Result<()> {
    let aside = rec.join("wb.aside");
    fs::write(&aside, format!("{seq} {errno} {}", u8::from(seen)))?;
    fs::rename(aside, rec.join(WB))
}

/// Whether this process maps the file `(dev, ino)` shared (`/proc/self/maps`).
fn mapped_shared(dev: u64, ino: u64) -> bool {
    let Ok(text) = fs::read_to_string("/proc/self/maps") else { return false };
    text.lines().any(|l| {
        let mut f = l.split_whitespace();
        let (Some(_), Some(perms), Some(_), Some(d), Some(i)) = (f.next(), f.next(), f.next(), f.next(), f.next()) else {
            return false;
        };
        let Some((maj, min)) = d.split_once(':') else { return false };
        let (Ok(maj), Ok(min)) = (u32::from_str_radix(maj, 16), u32::from_str_radix(min, 16)) else {
            return false;
        };
        perms.ends_with('s') && i.parse::<u64>().ok() == Some(ino) && libc::makedev(maj, min) == dev
    })
}

impl Crash {
    /// The world's marker that some file has lost pages, so a write in any process checks.
    pub(super) fn lost_marker(&self) -> std::path::PathBuf {
        self.dir.join("lost-any")
    }
    pub(super) fn may_have_lost(&self) -> bool {
        self.lost_any.load(Ordering::Relaxed) || self.lost_marker().exists()
    }
    /// Whether a write (`direct`: with `O_DIRECT`) changes any record: free until a file has
    /// lost pages, unless the machine tears writes.
    pub(super) fn tracks_writes(&self, direct: bool) -> bool {
        direct || self.torn || self.may_have_lost()
    }

    /// A writeback error `errno` reported by a durability point over the regular file `real`,
    /// for the whole file (`range: None`) or one range (`msync`). The call reports it, so it is
    /// seen; `fd`, the descriptor it was answered on (none for `msync`), has sampled it.
    pub(crate) fn writeback_failed(&self, real: &Path, errno: i32, range: Option<Range<u64>>, fd: Option<i32>) -> io::Result<()> {
        let locks = self.locks()?;
        let m = fs::metadata(real)?;
        // A device node has no page cache of the model's: what it holds unflushed stays so.
        if !m.is_file() || self.device_record(&m).is_some() {
            return Ok(());
        }
        let rec = self.record_dir(m.dev(), m.ino());
        fs::create_dir_all(&rec)?;
        let _g = locks.lock(m.dev(), m.ino(), || {
            let _ = fs::remove_file(rec.join("aside"));
        })?;
        let image = self.image(&rec)?;
        let live = fs::read(real)?;
        let span = range.clone().unwrap_or(0..(live.len().max(image.len()) as u64));
        let direct = read_set(&rec.join(DIRECT));
        let dirty: BTreeSet<u64> = pages(&span).filter(|&p| !direct.contains(&p) && page(&live, p) != page(&image, p)).collect();
        if matches!(errno, libc::ENOSPC | libc::EDQUOT) {
            // The pages are invalidated: what the file holds there is its durable bytes again.
            if range.is_none() {
                // The whole file is its durable image again, but for the pages written with
                // `O_DIRECT`, which were never in the cache.
                let mut out = image.clone();
                for &p in &direct {
                    let (at, src) = (usize::try_from(p * PAGE).unwrap_or(usize::MAX), page(&live, p));
                    if src.is_empty() {
                        continue;
                    }
                    if out.len() < at + src.len() {
                        out.resize(at + src.len(), 0);
                    }
                    out[at..at + src.len()].copy_from_slice(src);
                }
                let mut f = fs::OpenOptions::new().write(true).open(real)?;
                f.set_len(0)?;
                f.write_all(&out)?;
            } else {
                let mut f = fs::OpenOptions::new().write(true).open(real)?;
                for &p in &dirty {
                    let mut old = page(&image, p).to_vec();
                    old.resize(page(&live, p).len(), 0);
                    f.seek(SeekFrom::Start(p * PAGE))?;
                    f.write_all(&old)?;
                }
            }
        } else if !dirty.is_empty() {
            let mut lost = read_set(&rec.join(LOST));
            lost.extend(dirty);
            // The marker goes up before the mark: a writer that reads it down wrote before it.
            self.lost_any.store(true, Ordering::Relaxed);
            fs::write(self.lost_marker(), b"")?;
            let aside = rec.join("dropped.aside");
            fs::write(&aside, &live)?;
            fs::rename(aside, rec.join(DROPPED))?;
            write_set(&rec.join(LOST), &lost)?;
        }
        // The call the error fired on reports it: it is seen.
        let (seq, _, _) = read_wb(&rec).unwrap_or((0, 0, true));
        write_wb(&rec, (seq + 1, errno, true))?;
        if let Some(fd) = fd {
            self.samples.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(fd, (m.dev(), m.ino(), seq + 1));
        }
        Ok(())
    }

    /// The device under the file at `real` dropped its cache: every page of the file that is not
    /// durable is lost, the ones written with `O_DIRECT` among them (they were in the device's
    /// cache, not the page cache), and a device node's unflushed writes are dropped. No call
    /// reports it: the file's error sequence stays where it is.
    pub(crate) fn cache_dropped(&self, real: &Path) -> io::Result<()> {
        let locks = self.locks()?;
        let m = fs::metadata(real)?;
        if !m.is_file() {
            return Ok(());
        }
        if let Some(rec) = self.device_record(&m) {
            let _g = locks.lock(m.dev(), m.ino(), || {})?;
            return self.device_dropped(&rec);
        }
        let rec = self.record_dir(m.dev(), m.ino());
        fs::create_dir_all(&rec)?;
        let _g = locks.lock(m.dev(), m.ino(), || {
            let _ = fs::remove_file(rec.join("aside"));
        })?;
        let image = self.image(&rec)?;
        let live = fs::read(real)?;
        let mut lost = read_set(&rec.join(LOST));
        lost.extend(pages(&(0..live.len().max(image.len()) as u64)).filter(|&p| page(&live, p) != page(&image, p)));
        write_set(&rec.join(DIRECT), &BTreeSet::new())?;
        if lost.is_empty() {
            return Ok(());
        }
        // The marker goes up before the mark: a writer that reads it down wrote before the drop.
        self.lost_any.store(true, Ordering::Relaxed);
        fs::write(self.lost_marker(), b"")?;
        let aside = rec.join("dropped.aside");
        fs::write(&aside, &live)?;
        fs::rename(aside, rec.join(DROPPED))?;
        write_set(&rec.join(LOST), &lost)
    }

    /// Whether the file at `real` holds bytes no sync has made durable and no later sync will:
    /// pages a failed flush or a writeback error lost, or a device node's unflushed writes.
    pub(super) fn has_unwritten(&self, real: &Path) -> bool {
        let Ok(m) = fs::metadata(real) else { return false };
        match self.device_record(&m) {
            Some(rec) => self.device_unflushed(&rec),
            None => {
                let rec = self.record_dir(m.dev(), m.ino());
                !read_set(&rec.join(LOST)).is_empty() || !read_set(&rec.join(DIRECT)).is_empty()
            }
        }
    }

    /// The image a sync of `real` records while it has lost pages: the file's bytes and length,
    /// each lost page holding its durable bytes (zero past the durable image's end). A lost page
    /// of a file this process maps shared that differs from its bytes at the error was stored
    /// through the mapping, and is the file's own again.
    pub(super) fn composed(&self, rec: &Path, real: &Path, m: &fs::Metadata) -> io::Result<Vec<u8>> {
        let mut lost = read_set(&rec.join(LOST));
        let live = fs::read(real)?;
        if !lost.is_empty() && mapped_shared(m.dev(), m.ino()) {
            let dropped = fs::read(rec.join(DROPPED)).unwrap_or_default();
            lost.retain(|&p| page(&live, p) == page(&dropped, p));
            self.settle_lost(rec, &lost)?;
        }
        let image = self.image(rec)?;
        let mut out = live;
        for &p in &lost {
            let at = usize::try_from(p * PAGE).unwrap_or(usize::MAX);
            if at >= out.len() {
                continue;
            }
            let end = at.saturating_add(4096).min(out.len());
            for (i, b) in out[at..end].iter_mut().enumerate() {
                *b = image.get(at + i).copied().unwrap_or(0);
            }
        }
        Ok(out)
    }

    /// Writes the lost set back; an empty one ends the file's lost record.
    fn settle_lost(&self, rec: &Path, lost: &BTreeSet<u64>) -> io::Result<()> {
        write_set(&rec.join(LOST), lost)?;
        if lost.is_empty() {
            let _ = fs::remove_file(rec.join(DROPPED));
        }
        Ok(())
    }

    /// A write through the world over `span` of the file at `real`: the pages it touches are
    /// dirty again (no longer lost), and, written with `O_DIRECT` (`direct`), not page-cache
    /// pages at all.
    pub(crate) fn wrote(&self, real: &Path, span: Range<u64>, direct: bool) -> io::Result<()> {
        if !self.tracks_writes(direct) {
            return Ok(());
        }
        self.change(real, |rec| {
            if self.torn {
                torn::record_write(rec, &span)?;
            }
            let mut lost = read_set(&rec.join(LOST));
            if lost.iter().any(|p| pages(&span).contains(p)) {
                lost.retain(|p| !pages(&span).contains(p));
                self.settle_lost(rec, &lost)?;
            }
            if direct {
                let mut d = read_set(&rec.join(DIRECT));
                d.extend(pages(&span));
                write_set(&rec.join(DIRECT), &d)?;
            }
            Ok(())
        })
    }

    /// A truncate of the file at `real` to `len`: the pages from the one `len` falls in are
    /// gone or rewritten (the boundary page's tail is zeroed and dirtied), so none is lost.
    pub(crate) fn truncated(&self, real: &Path, len: u64) -> io::Result<()> {
        if !self.tracks_writes(false) {
            return Ok(());
        }
        self.change(real, |rec| {
            if self.torn {
                torn::truncated(rec, len)?;
            }
            let mut lost = read_set(&rec.join(LOST));
            if lost.iter().any(|&p| p >= len / PAGE) {
                lost.retain(|&p| p < len / PAGE);
                self.settle_lost(rec, &lost)?;
            }
            Ok(())
        })
    }

    /// Runs `f` on the record of the regular file at `real`, under its lock.
    fn change(&self, real: &Path, f: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
        let locks = self.locks()?;
        let m = fs::metadata(real)?;
        if !m.is_file() || self.device_record(&m).is_some() {
            return Ok(());
        }
        let rec = self.record_dir(m.dev(), m.ino());
        fs::create_dir_all(&rec)?;
        let _g = locks.lock(m.dev(), m.ino(), || {
            let _ = fs::remove_file(rec.join("aside"));
        })?;
        f(&rec)
    }

    /// Descriptor `fd`, just opened on the file at `real`, samples its error sequence: the
    /// current count once the last error was reported, or 0 while it is unseen (so this
    /// descriptor reports it too).
    pub(crate) fn sample(&self, fd: i32, real: &Path) {
        let Ok(m) = fs::metadata(real) else { return };
        if !m.is_file() {
            return;
        }
        let sample = match read_wb(&self.record_dir(m.dev(), m.ino())) {
            Some((seq, _, true)) => seq,
            _ => 0,
        };
        self.samples.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(fd, (m.dev(), m.ino(), sample));
    }

    /// The error a sync on descriptor `fd` of the file at `real` reports, once: one recorded
    /// after the descriptor sampled the sequence. A descriptor the world did not open (no
    /// sample) reports none.
    pub(crate) fn unseen(&self, fd: i32, real: &Path) -> io::Result<Option<i32>> {
        let m = fs::metadata(real)?;
        if !m.is_file() || read_wb(&self.record_dir(m.dev(), m.ino())).is_none() {
            return Ok(None);
        }
        let mut out = None;
        self.change(real, |rec| {
            let Some((seq, errno, _)) = read_wb(rec) else { return Ok(()) };
            let mut samples = self.samples.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(s) = samples.get_mut(&fd).filter(|s| s.0 == m.dev() && s.1 == m.ino()) else {
                return Ok(());
            };
            if s.2 == seq {
                return Ok(());
            }
            s.2 = seq;
            drop(samples);
            out = Some(errno);
            write_wb(rec, (seq, errno, true))
        })?;
        Ok(out)
    }
}

impl Shared {
    /// Whether descriptor `fd` is a file of the world, whose writes and syncs the crash model
    /// records.
    pub(super) fn is_world_file(&self, fd: BorrowedFd<'_>) -> bool {
        fs::read_link(fd_path(fd)).is_ok_and(|r| self.sut_path(&r).is_some())
    }
    /// A durability point `call` on descriptor `fd`, before its real sync. In order: an aborted
    /// filesystem's answer; the fault declared for the call (a failed flush drops the device's
    /// unflushed writes, and a writeback error the file's); a lie, which answers `Ok`
    /// and makes nothing durable; then an error the file's sequence holds for this descriptor
    /// (`errseq_t`), answered once.
    #[track_caller]
    pub(super) fn sync_point(&self, call: &str, fd: BorrowedFd<'_>) -> io::Result<Synced> {
        self.sync_point_as("fs", call, &format!("fs.{call}"), fd)
    }
    /// Whether the world file `fd` names is on a block device with poll queues.
    pub(super) fn polls(&self, fd: BorrowedFd<'_>) -> bool {
        let Some(device) = self.is_world_file(fd).then(|| self.volume_of_fd(fd)).flatten().and_then(|v| v.device) else {
            return false;
        };
        self.process.machine.host.lock().machine.blocks().facts(&device).is_some_and(|f| f.polled)
    }
    /// [`sync_point`](Self::sync_point) for a call journaled under `part` and faulted as `entry`
    /// (the ring's `os.io_uring.fsync`).
    #[track_caller]
    pub(super) fn sync_point_as(&self, part: &str, call: &str, entry: &str, fd: BorrowedFd<'_>) -> io::Result<Synced> {
        let label = self.label(fd);
        if self.process.journal.is_closed() {
            // Declined, as every call after the world's end is.
            return self.enter_fd(call, fd, ToOwned::to_owned).map(|_| Synced::Durable);
        }
        let ours = self.is_world_file(fd);
        if ours && let Some(answer) = self.sync_aborted(call, fd, &label) {
            return answer;
        }
        let volume = if ours { self.volume_of_fd(fd) } else { None };
        let devices = match volume.as_ref().and_then(|v| v.device.as_deref()) {
            Some(d) => self.process.machine.host.lock().machine.blocks().stack(d),
            None => BTreeSet::new(),
        };
        let since = self.process.machine.since_run_began();
        let path = Path::new(&label);
        self.process.arrive(entry, site::current(), Some(path));
        if let Some(f) = self.process.machine.faults.fire_on(&self.process.name, entry, site::current(), Some(path), since, &devices) {
            let fault = io::Error::from_raw_os_error(f.errno);
            let Some(flush) = &f.flush else {
                self.process.journal.record_text(part, call, format!("{label} {}", f.errno_name));
                return Err(self.sync_failed(fd, fault));
            };
            let on = flush.device.as_deref().or(volume.as_ref().and_then(|v| v.device.as_deref())).unwrap_or("the root filesystem's device");
            let what = if flush.abort { "the flush failed and the filesystem aborted" } else { "the flush failed" };
            self.process.journal.record_text(part, call, format!("{label} {} ({what}: {on})", f.errno_name));
            // The call reports the error on its own file, then the device's cache is gone.
            let fault = self.sync_failed(fd, fault);
            if let Some(v) = &volume {
                self.flush_failed(v, flush)?;
            }
            return Err(fault);
        }
        if self.process.machine.faults.fire_transfer(&self.process.name, entry, site::current(), Some(path), since) == Some(Transfer::Lie) {
            self.process.journal.record_text(part, call, format!("{label} ok, a lie: nothing made durable"));
            return Ok(Synced::Nothing);
        }
        self.process.journal.record_text(part, call, label.clone());
        if ours && let Some(errno) = self.crash()?.unseen(fd.as_raw_fd(), &fd_path(fd))? {
            self.process.journal.record_text(
                part,
                call,
                format!(
                    "{label} {} (an earlier writeback error, reported once on this descriptor)",
                    crate::shm::errno_name(&io::Error::from_raw_os_error(errno))
                ),
            );
            return Err(io::Error::from_raw_os_error(errno));
        }
        Ok(Synced::Durable)
    }
    /// A durability point's injected `fault` on descriptor `fd`: a writeback error (`EIO`,
    /// `ENOSPC`, `EDQUOT`) is recorded in the crash model before it is answered: `EIO`
    /// leaves the file's dirty pages readable but lost, `ENOSPC` and `EDQUOT` revert them to
    /// their durable bytes, and the file's error sequence advances.
    pub(super) fn sync_failed(&self, fd: BorrowedFd<'_>, fault: io::Error) -> io::Error {
        let Some(errno) = fault.raw_os_error().filter(|e| matches!(*e, libc::EIO | libc::ENOSPC | libc::EDQUOT)) else {
            return fault;
        };
        if self.is_world_file(fd) {
            // A mark that failed would leave the dirty pages for a retry to make durable, the
            // wrong answer: the call fails with the mark's own error instead.
            if let Err(e) = self.crash().and_then(|c| c.writeback_failed(&fd_path(fd), errno, None, Some(fd.as_raw_fd()))) {
                return e;
            }
        }
        fault
    }
    /// A write through the world over `span` of descriptor `fd`'s file (`direct`: with
    /// `O_DIRECT`), for the crash model's lost pages.
    pub(super) fn wrote(&self, fd: BorrowedFd<'_>, span: Range<u64>, direct: bool) -> io::Result<()> {
        if span.is_empty() || !self.is_world_file(fd) {
            return Ok(());
        }
        self.stamp(fd, false);
        self.crash()?.wrote(&fd_path(fd), span, direct)
    }
    /// A write of `n` bytes through descriptor `fd` that ended at its file offset (`direct`:
    /// with `O_DIRECT`): the file is stamped, and the crash model's lost pages are settled,
    /// which costs nothing until a file has lost pages.
    pub(super) fn wrote_at_cursor(&self, fd: BorrowedFd<'_>, n: usize, direct: bool) -> io::Result<()> {
        if n == 0 {
            return Ok(());
        }
        if !self.crash()?.tracks_writes(direct) {
            if self.is_world_file(fd) {
                self.stamp(fd, false);
            }
            return Ok(());
        }
        // SAFETY: `lseek` on a live descriptor the caller borrows; it reads the offset only.
        let end = unsafe { libc::lseek(fd.as_raw_fd(), 0, libc::SEEK_CUR) };
        let Ok(end) = u64::try_from(end) else { return Ok(()) };
        self.wrote(fd, end.saturating_sub(n as u64)..end, direct)
    }
    /// A truncate of descriptor `fd`'s file to `len`, for the crash model's lost pages.
    pub(super) fn truncated(&self, fd: BorrowedFd<'_>, len: u64) -> io::Result<()> {
        if !self.is_world_file(fd) {
            return Ok(());
        }
        self.stamp(fd, false);
        self.crash()?.truncated(&fd_path(fd), len)
    }
    /// A file just opened: it samples its error sequence, and a truncating open leaves no page
    /// lost.
    pub(super) fn opened_file(&self, f: SimFile, truncate: bool) -> io::Result<SimFile> {
        self.opened(f.as_fd());
        if truncate {
            self.truncated(f.as_fd(), 0)?;
        }
        Ok(f)
    }
    /// Descriptor `fd`, just opened, samples its file's error sequence.
    pub(super) fn opened(&self, fd: BorrowedFd<'_>) {
        if self.is_world_file(fd)
            && let Ok(c) = self.crash()
        {
            c.sample(fd.as_raw_fd(), &fd_path(fd));
        }
    }
}
