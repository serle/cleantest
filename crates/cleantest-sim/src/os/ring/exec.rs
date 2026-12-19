//! One operation's execution, at its instant: its effect on the world's files or sockets, and its
//! completion posted for `latency` later.

use core::{mem, ptr, slice};
use std::{
    format,
    os::fd::{AsRawFd as _, BorrowedFd},
    string::String,
};

use worldports::{NvmeCompletion, RwFlags, Timestamp};

use super::{
    book::Place,
    core::RingCore,
    nvme::CachedWrite,
    op::{Answer, Done, Op, Owner, Work},
    time::Class,
};
use crate::{
    fs::RingIo,
    os::{poll_events, wait_table::readiness},
};

/// The NVMe status of a command naming blocks past the namespace's end (generic command
/// status, LBA Out of Range).
const LBA_OUT_OF_RANGE: u16 = 0x80;

impl RingCore {
    /// Executes `op` at `at`: `true` when it is finished, `false` when it stays (a waiting
    /// operation that found nothing ready, or a multishot one still armed).
    pub(crate) fn execute(&mut self, op: &mut Op, at: Timestamp) -> bool {
        let due = Self::after(at, op.latency);
        let opcode = op.work.opcode();
        let fd = op.file.map(|f| self.file_fd(f).map(|fd| fd.as_raw_fd()));
        // SAFETY: the number is the entry's own duplicate, which the books hold open while an
        // operation names the entry (`naming`), as this one does until its last completion is
        // reaped; it is borrowed for this execution only.
        let fd = fd.map(|fd| fd.map(|n| unsafe { BorrowedFd::borrow_raw(n) }));
        let fd = match fd {
            Some(None) => {
                self.finish(op, Answer::Errno(libc::EBADF), due, None, false);
                return true;
            }
            Some(Some(fd)) => Some(fd),
            None => None,
        };
        let due = match (op.work.class(), op.file.and_then(|f| self.books.files[f as usize].nvme)) {
            // A controller completing in order completes each command after the one before.
            (Class::Nvme, Some(d)) if !d.out_of_order => {
                self.nvme_due = self.nvme_due.max(due);
                self.nvme_due
            }
            _ => due,
        };
        match op.work {
            Work::Nop => self.finish(op, Answer::Bytes(0), due, None, false),
            Work::NvmeRead { .. } | Work::NvmeWrite { .. } | Work::NvmeFlush => {
                let Some(fd) = fd else { return true };
                self.nvme(op, fd, due);
            }
            Work::Timeout { .. } => self.finish(op, Answer::TimedOut, due, None, false),
            Work::FutexWait { changed: true, .. } => self.finish(op, Answer::Errno(libc::EAGAIN), due, None, true),
            Work::FutexWait { changed: false, .. } => {
                if !self.futex_woken(op.seq) {
                    return false;
                }
                self.finish(op, Answer::Bytes(0), due, None, false);
            }
            Work::FutexWake { word, n } => {
                let woken = self.futex_wake(word, n);
                self.finish(op, Answer::Bytes(woken as usize), due, None, false);
            }
            Work::Cancel { target } => {
                let r = self.cancel(target, at);
                self.finish(op, if r == 0 { Answer::Bytes(0) } else { Answer::Errno(r) }, due, None, false);
            }
            Work::CancelFile { index } => {
                let n = self.cancel_file(index, at);
                let answer = if n == 0 && op.owner != Owner::Close { Answer::Errno(libc::ENOENT) } else { Answer::Bytes(n) };
                self.finish(op, answer, due, None, false);
            }
            Work::Read { at: off, flags } => {
                let Some((fd, i)) = fd.zip(op.slot) else { return true };
                let buf = &mut self.books.slots[i as usize].bytes;
                let want = buf.len();
                let r = self.files_io.run(opcode, fd, off, RingIo::Read(buf), flags);
                self.moved(fd);
                if let Ok(n) = r {
                    self.books.slots[i as usize].len = n;
                }
                let short = r.as_ref().is_ok_and(|n| *n < want);
                self.finish(op, Answer::of(r), due, Some((i, true)), short);
            }
            Work::Write { at: off, flags } => {
                let Some((fd, i)) = fd.zip(op.slot) else { return true };
                let s = &self.books.slots[i as usize];
                let want = s.len;
                let r = self.files_io.run(opcode, fd, off, RingIo::Write(&s.bytes[..s.len]), flags);
                self.moved(fd);
                let short = r.as_ref().is_ok_and(|n| *n < want);
                self.finish(op, Answer::of(r), due, Some((i, false)), short);
            }
            Work::ReadFixed { at: off, addr, len, flags } => {
                let Some(fd) = fd else { return true };
                // SAFETY: the caller's range, registered with `ring_register_buffer` and not yet
                // given back (the push checked the entry; `fixed_out` refuses the give-back while
                // this operation is out), and promised to the operation at `RingOp::read_fixed`:
                // no reference reaches it until the completion is reaped.
                let buf = unsafe { slice::from_raw_parts_mut(ptr::with_exposed_provenance_mut(addr), len) };
                let r = self.files_io.run(opcode, fd, Some(off), RingIo::Read(buf), flags);
                let short = r.as_ref().is_ok_and(|n| *n < len);
                self.finish(op, Answer::of(r), due, None, short);
            }
            Work::WriteFixed { at: off, addr, len, flags } => {
                let Some(fd) = fd else { return true };
                // SAFETY: as for the read: the caller's registered range, promised to the
                // operation at `RingOp::write_fixed`; read only.
                let buf = unsafe { slice::from_raw_parts(ptr::with_exposed_provenance(addr), len) };
                let r = self.files_io.run(opcode, fd, Some(off), RingIo::Write(buf), flags);
                let short = r.as_ref().is_ok_and(|n| *n < len);
                self.finish(op, Answer::of(r), due, None, short);
            }
            Work::Fsync { data } => {
                let Some(fd) = fd else { return true };
                let r = self.files_io.run(opcode, fd, None, RingIo::Sync { data }, RwFlags::empty());
                self.finish(op, Answer::of(r), due, None, false);
            }
            Work::SyncRange => {
                let Some(fd) = fd else { return true };
                let r = self.files_io.run(opcode, fd, None, RingIo::Writeback, RwFlags::empty());
                self.finish(op, Answer::of(r), due, None, false);
            }
            Work::Shutdown { how } => {
                let Some(fd) = fd else { return true };
                let answer = self.shut(fd, how);
                self.finish(op, answer, due, None, false);
            }
            Work::Poll { interest } => {
                let Some(fd) = fd else { return true };
                let mut p = libc::pollfd {
                    fd: fd.as_raw_fd(),
                    events: poll_events(interest),
                    revents: 0,
                };
                // SAFETY: one `pollfd` the call owns, and a zero timeout: it never waits.
                let n = unsafe { libc::poll(&raw mut p, 1, 0) };
                if let Some(kernel) = self.kernel.upgrade() {
                    p.revents = kernel.shown(p);
                }
                if n < 0 || p.revents == 0 {
                    return false;
                }
                let ready = readiness(p.revents);
                if !op.multishot {
                    let seq = self.next_seq();
                    let mut d = Done::of(op, Answer::Bytes(usize::from(p.revents.cast_unsigned())), due, seq);
                    d.readiness = Some(ready);
                    self.journal_op(op, d.answer);
                    self.post(op, d, false);
                    return true;
                }
                if op.seen != Some(ready) {
                    op.seen = Some(ready);
                    let seq = self.next_seq();
                    let mut d = Done::of(op, Answer::Bytes(usize::from(p.revents.cast_unsigned())), due, seq);
                    d.readiness = Some(ready);
                    d.more = self.fits();
                    let ended = !d.more;
                    self.post(op, d, false);
                    return ended;
                }
                return false;
            }
            Work::Send { meta } => {
                let Some((fd, i)) = fd.zip(op.slot) else { return true };
                return self.sends(op, fd, i, meta.as_ref(), due);
            }
            Work::Recv { group, meta } => {
                let Some(fd) = fd else { return true };
                return self.receives(op, fd, (group, meta), due);
            }
            Work::RecvZc { queue } => {
                let Some(fd) = fd else { return true };
                return self.receives_pieces(op, fd, queue, due);
            }
            Work::Accept => {
                let Some(fd) = fd else { return true };
                return self.accepts(op, fd, due);
            }
            Work::Connect { to } => {
                let Some(fd) = fd else { return true };
                let Some(answer) = self.connects(op, fd, to) else { return false };
                self.finish(op, answer, due, None, false);
            }
        }
        true
    }

    /// An NVMe command's execution through namespace device `fd`: a read or write of its
    /// slot's blocks (one past the namespace's end answers LBA Out of Range), or a flush of the
    /// writes completed when it was submitted.
    fn nvme(&mut self, op: &mut Op, fd: BorrowedFd<'_>, due: Timestamp) {
        let Some(d) = op.file.and_then(|f| self.books.files[f as usize].nvme) else { return };
        let (slba, len) = match op.work {
            Work::NvmeRead { slba, len } | Work::NvmeWrite { slba, len } => (slba, len),
            _ => (0, 0),
        };
        let at = slba.saturating_mul(u64::from(d.lba));
        let r = if at.saturating_add(len as u64) > d.size {
            Ok(Some(LBA_OUT_OF_RANGE))
        } else {
            match op.work {
                Work::NvmeRead { .. } => {
                    let i = op.slot.unwrap_or(0) as usize;
                    let buf = &mut self.books.slots[i].bytes[..len];
                    self.files_io.run("nvme_read", fd, Some(at), RingIo::Read(buf), RwFlags::empty()).map(|_| None)
                }
                Work::NvmeWrite { .. } => {
                    let i = op.slot.unwrap_or(0) as usize;
                    let r = self.files_io.nvme_write(fd, at, &self.books.slots[i].bytes[..len], d.cached);
                    if let (Ok((_, Some(record))), Some(process)) = (&r, self.world.upgrade()) {
                        process.machine.ring_model.cache().add(CachedWrite {
                            device: (d.controller, d.namespace),
                            record: *record,
                            due,
                        });
                    }
                    r.map(|_| None)
                }
                _ => {
                    let covered = mem::take(&mut op.covered);
                    let r = self.files_io.nvme_flush(fd, &covered);
                    if let Ok(true) = r
                        && let Some(process) = self.world.upgrade()
                    {
                        process.machine.ring_model.cache().flushed((d.controller, d.namespace), &covered);
                    }
                    r.map(|_| None)
                }
            }
        };
        let (answer, status) = match r {
            Ok(None) => (Answer::Bytes(0), 0),
            Ok(Some(status)) => (Answer::Bytes(usize::from(status)), status),
            Err(e) => (Answer::Errno(e.raw_os_error().unwrap_or(libc::EIO)), u16::MAX),
        };
        let seq = self.next_seq();
        let mut done = Done::of(op, answer, due, seq);
        done.nvme = Some(NvmeCompletion { status, result: 0 });
        if let Some(i) = op.slot {
            self.books.slots[i as usize].place = Place::Done;
            done.slot = Some(i);
            done.shows = matches!(op.work, Work::NvmeRead { .. }) && status == 0;
        }
        self.post(op, done, status != 0);
    }

    /// Posts `op`'s final completion: `answer`, due at `due`, lending `slot` (`(index, shows)`).
    pub(super) fn finish(&mut self, op: &Op, answer: Answer, due: Timestamp, slot: Option<(u32, bool)>, short: bool) {
        let seq = self.next_seq();
        let mut d = Done::of(op, answer, due, seq);
        if let Some((i, shows)) = slot {
            self.books.slots[i as usize].place = Place::Done;
            d.slot = Some(i);
            d.shows = shows;
        }
        self.journal_op(op, answer);
        let failed = short || !matches!(answer, Answer::Bytes(_));
        self.post(op, d, failed);
    }

    /// The journal line of an executed operation that is not a file's (whose line is the
    /// files').
    pub(super) fn journal_op(&self, op: &Op, answer: Answer) {
        if matches!(
            op.work,
            Work::Read { .. }
                | Work::Write { .. }
                | Work::ReadFixed { .. }
                | Work::WriteFixed { .. }
                | Work::Fsync { .. }
                | Work::SyncRange
                | Work::NvmeRead { .. }
                | Work::NvmeWrite { .. }
                | Work::NvmeFlush
        ) {
            return;
        }
        let who = match op.owner {
            Owner::Program(t) => format!("token {}", t.0),
            Owner::Close | Owner::Release(..) => String::from("the ring's own"),
        };
        self.journal(&format!("io_uring.{}", op.work.opcode()), || format!("{who} {}", Self::shown(answer)));
    }
}
