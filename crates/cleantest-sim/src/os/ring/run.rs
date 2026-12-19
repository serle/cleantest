//! The simulated ring's time running: the submit draws each operation's execution and completion
//! instants; every ring call first runs what is due by the world's clock, in instant order; the
//! reap hands out the program's completions and settles the ring's own.

use core::time::Duration;
use std::{format, io, mem, string::String, vec::Vec};

use worldports::{Timestamp, Token};

use super::{
    core::RingCore,
    op::{Answer, Done, Link, Op, Owner, Work},
    time::Class,
};

impl RingCore {
    /// Draws `op`'s instants, submitted at `at`.
    pub(crate) fn arm(&mut self, op: &mut Op, at: Timestamp) {
        let (exec, latency) = if matches!(op.owner, Owner::Program(_)) {
            self.timing.draw(op.class, &mut self.stream)
        } else {
            (Duration::ZERO, Duration::ZERO)
        };
        op.armed = true;
        op.exec_at = Self::after(at, exec);
        if let Work::Timeout { deadline } = op.work {
            op.exec_at = op.exec_at.max(deadline);
        }
        op.latency = latency;
        let Some(d) = op.file.and_then(|f| self.books.files[f as usize].nvme) else { return };
        if op.class == Class::Nvme && !d.out_of_order {
            // A controller completing in order runs its commands as it took them.
            self.nvme_exec = self.nvme_exec.max(op.exec_at);
            op.exec_at = self.nvme_exec;
        }
        if op.work == Work::NvmeFlush
            && let Some(process) = self.world.upgrade()
        {
            op.covered = process.machine.ring_model.cache().covered((d.controller, d.namespace), at);
        }
    }

    /// `ring_submit`: every pushed operation to the kernel; how many.
    pub(crate) fn submit(&mut self) -> io::Result<u32> {
        let now = self.now();
        if let Some(t) = self.sq_thread.as_mut() {
            t.woken(now);
        }
        self.hand_over()
    }

    /// Takes every pushed operation into flight.
    pub(crate) fn hand_over(&mut self) -> io::Result<u32> {
        if self.cq.len() >= self.cq_cap() {
            return Err(io::Error::from_raw_os_error(libc::EBUSY));
        }
        let now = self.now();
        let n = u32::try_from(self.sq.len()).unwrap_or(u32::MAX);
        while let Some(mut op) = self.sq.pop_front() {
            if op.link == Link::Free {
                self.arm(&mut op, now);
            }
            self.flight.push(op);
        }
        if n > 0 {
            self.journal("ring_submit", || format!("{n} submitted"));
        }
        self.settle();
        Ok(n)
    }

    /// Runs every operation due by now, in `(instant, order)` order: each executes once; a
    /// waiting one with nothing ready stays, to be looked at again at the next call.
    pub(crate) fn settle(&mut self) {
        let now = self.now();
        let mut looked: Vec<u64> = Vec::new();
        loop {
            let next = self
                .flight
                .iter()
                .enumerate()
                .filter(|(_, o)| o.armed && o.exec_at <= now && !looked.contains(&o.seq))
                .min_by_key(|(_, o)| (o.looked.map_or(o.exec_at, |_| now), o.seq))
                .map(|(k, _)| k);
            let Some(k) = next else { break };
            let mut op = self.flight.swap_remove(k);
            let at = op.looked.map_or(op.exec_at, |_| now);
            if !self.execute(&mut op, at) {
                op.looked = Some(now);
                looked.push(op.seq);
                self.flight.push(op);
            }
        }
        self.leaves();
    }

    /// Posts `done`; at a final completion of a chain's operation, submits its successor, or
    /// cancels the rest of the chain when this one failed or came up short.
    pub(crate) fn post(&mut self, op: &Op, mut done: Done, failed: bool) {
        let due = done.due;
        let last = !done.more;
        if last {
            done.file = op.file;
            done.fixed = op.fixed;
        }
        self.cq.push(done);
        if last && matches!(op.work, Work::FutexWait { .. }) {
            self.futex_ends(op.seq);
        }
        if !last || op.chain == 0 {
            return;
        }
        let Some(k) = self.flight.iter().position(|o| o.link == Link::After(op.chain) && !o.armed) else {
            return;
        };
        let mut next = self.flight.swap_remove(k);
        if failed {
            let seq = self.next_seq();
            let mut d = Done::of(&next, Answer::Errno(libc::ECANCELED), due, seq);
            d.slot = next.slot;
            d.shows = false;
            if let Some(i) = next.slot {
                self.books.slots[i as usize].place = super::book::Place::Done;
            }
            self.post(&next, d, true);
        } else {
            next.link = Link::Free;
            self.arm(&mut next, due);
            self.flight.push(next);
        }
    }

    /// Cancels the operation of `target` not yet executed: `0`; `EALREADY` for one executed and
    /// not yet complete; `ENOENT` for none.
    pub(crate) fn cancel(&mut self, target: Token, at: Timestamp) -> i32 {
        let found = self.flight.iter().position(|o| o.owner == Owner::Program(target) && o.armed);
        if let Some(k) = found {
            if self.futex_woken(self.flight[k].seq) {
                // Its wake was counted: it has ended, and its completion says so.
                return libc::EALREADY;
            }
            let op = self.flight.swap_remove(k);
            self.cancelled(op, at);
            return 0;
        }
        if self.cq.iter().any(|d| d.owner == Owner::Program(target) && d.due > at && !d.more) {
            return libc::EALREADY;
        }
        libc::ENOENT
    }

    /// Completes `op` with `ECANCELED` at `at`, its slot back with it.
    pub(crate) fn cancelled(&mut self, op: Op, at: Timestamp) {
        let seq = self.next_seq();
        let mut d = Done::of(&op, Answer::Errno(libc::ECANCELED), at, seq);
        if let Some(i) = op.slot {
            self.books.slots[i as usize].place = super::book::Place::Done;
            d.slot = Some(i);
        }
        self.post(&op, d, true);
    }

    /// Cancels every armed operation naming fixed file `index`: how many.
    pub(crate) fn cancel_file(&mut self, index: u32, at: Timestamp) -> usize {
        let mut n = 0;
        while let Some(k) = self.flight.iter().position(|o| o.file == Some(index) && o.armed && !matches!(o.work, Work::CancelFile { .. })) {
            let op = self.flight.swap_remove(k);
            self.cancelled(op, at);
            n += 1;
        }
        n
    }

    /// The next completion due by now, in order: its place in the queue.
    fn next_due(&self) -> Option<usize> {
        let now = self.now();
        self.cq.iter().enumerate().filter(|(_, d)| d.due <= now).min_by_key(|(_, d)| (d.due, d.seq)).map(|(k, _)| k)
    }

    /// Takes the next completion due: the ring's own settled and passed over, the program's
    /// answered.
    pub(crate) fn reap(&mut self) -> Option<Done> {
        self.settle();
        loop {
            let k = self.next_due()?;
            let done = self.cq.remove(k);
            self.leaves();
            if !done.more {
                if let Some(f) = done.file {
                    self.books.unname(f);
                }
                if let Some((b, _)) = done.fixed
                    && let Some(e) = self.books.buffers.get_mut(b as usize)
                {
                    e.fixed_out = e.fixed_out.saturating_sub(1);
                }
            }
            match done.owner {
                Owner::Program(_) => return Some(done),
                Owner::Close => {}
                Owner::Release(index, generation) => self.released(index, generation),
            }
        }
    }

    /// A registered range's release reaped: its pages unpinned, its entry free.
    fn released(&mut self, index: u32, generation: u32) {
        let Some(e) = self.books.buffers.get_mut(index as usize) else { return };
        if e.generation != generation || !e.unpinning {
            return;
        }
        e.unpinning = false;
        let len = e.range.take().map_or(0, |(_, len)| len);
        self.books.released.push((index, generation));
        self.uncharge(len as u64);
    }

    /// Reaps the ring's own completions due, leaving the program's in the queue; how many of
    /// the program's are due.
    pub(crate) fn ready(&mut self) -> usize {
        self.settle();
        let now = self.now();
        let mut own: Vec<usize> = self
            .cq
            .iter()
            .enumerate()
            .filter(|(_, d)| d.due <= now && !matches!(d.owner, Owner::Program(_)))
            .map(|(k, _)| k)
            .collect();
        own.sort_unstable();
        for k in own.into_iter().rev() {
            let done = self.cq.remove(k);
            if let Some(f) = done.file {
                self.books.unname(f);
            }
            if let Owner::Release(index, generation) = done.owner {
                self.released(index, generation);
            }
        }
        self.leaves();
        self.cq.iter().filter(|d| d.due <= now).count()
    }

    /// The earliest instant something is due after now: an operation's execution or a
    /// completion. A waiting operation already looked at is not counted: only a change to its
    /// descriptor makes it ready.
    pub(crate) fn next_instant(&self) -> Option<Timestamp> {
        let now = self.now();
        let exec = self.flight.iter().filter(|o| o.armed && o.looked.is_none() && o.exec_at > now).map(|o| o.exec_at);
        let due = self.cq.iter().filter(|d| d.due > now).map(|d| d.due);
        exec.chain(due).min()
    }

    /// The descriptors waiting operations wait on, as `poll(2)` entries.
    pub(crate) fn waiting(&self) -> Vec<libc::pollfd> {
        self.polled(|o| o.looked.is_some())
    }

    /// The descriptors of the operations `which` picks, as `poll(2)` entries.
    pub(crate) fn polled(&self, which: impl Fn(&Op) -> bool) -> Vec<libc::pollfd> {
        use std::os::fd::AsRawFd as _;
        self.flight
            .iter()
            .filter(|o| which(o))
            .filter_map(|o| {
                let fd = self.file_fd(o.file?)?;
                if matches!(o.work, Work::RecvZc { queue } if self.zcrx[queue as usize].refill.is_empty()) && self.kernel().is_some_and(|kernel| kernel.starves(fd)) {
                    // Its bytes wait for a page, which a refill of this ring's gives, not a poll.
                    return None;
                }
                let fd = fd.as_raw_fd();
                let events = match o.work {
                    Work::Poll { interest } => crate::os::poll_events(interest),
                    Work::Send { .. } | Work::Connect { .. } => libc::POLLOUT,
                    _ => libc::POLLIN,
                };
                Some(libc::pollfd { fd, events, revents: 0 })
            })
            .collect()
    }

    /// `ring_close`: cancels what is in flight. `Ok` once nothing is; `ResourceBusy` while an
    /// operation that has run has its completion still to come.
    pub(crate) fn close(&mut self) -> io::Result<()> {
        self.live()?;
        self.settle();
        let now = self.now();
        self.sq.clear();
        while let Some(op) = self.flight.pop() {
            self.cancelled(op, now);
        }
        self.leaves();
        let out = self.cq.iter().filter(|d| d.due > now).count();
        if out > 0 {
            self.journal("ring_close", || format!("{out} in flight"));
            return Err(io::Error::new(io::ErrorKind::ResourceBusy, "an operation of the ring is still in flight"));
        }
        self.journal("ring_close", String::new);
        Ok(())
    }

    /// Drops every operation and completion: at the ring's drop.
    pub(crate) fn clear(&mut self) -> u32 {
        let n = self.sq.len() + self.flight.len();
        self.futexes_end();
        drop(mem::take(&mut self.sq));
        drop(mem::take(&mut self.flight));
        drop(mem::take(&mut self.cq));
        self.leaves();
        u32::try_from(n).unwrap_or(u32::MAX)
    }
}
