//! The simulated ring's state: its claims' identity, its queues and books, and the world it
//! answers through. One value, owned by the ring's caller; no other thread reaches it.

use core::{fmt, time::Duration};
use std::{
    collections::VecDeque,
    format, io,
    os::fd::{BorrowedFd, OwnedFd},
    string::String,
    sync::{Arc, Weak},
    thread::{self, ThreadId},
    vec::Vec,
};

use cleantest_machine::Cap;
use worldports::{ForkGuard as _, Forked, OtherIssuer, RingConfig, RingIdentity, RingStats, Timestamp};

use super::{
    book::Books,
    face::Face,
    op::{Done, Op, Owner},
    time::{RingTiming, Stream},
};
use crate::{
    Process, SimClock,
    fs::RingFiles,
    os::{
        SimOs,
        fork::SimForkGuard,
        kernel::{SimKernel, WeakKernel},
    },
    sched::run,
};

/// The most entries a submission queue has (`IORING_MAX_ENTRIES`).
const MAX_ENTRIES: u32 = 32_768;
/// The most slots and caller entries together: the kernel's buffer table.
pub(crate) const MAX_SLOTS: u32 = 16_384;
/// The longest slot or registered range: 1 GiB.
pub(crate) const MAX_LEN: usize = 1 << 30;
/// The page size slots are rounded up to.
pub(super) const PAGE: usize = 4096;

/// Which call made a ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Made {
    /// `ring_setup`.
    Shared,
    /// `ring_setup_single_issuer`.
    Single,
    /// `ring_setup_polled`.
    Polled,
}

impl Made {
    const fn call(self) -> &'static str {
        match self {
            Self::Shared => "ring_setup",
            Self::Single => "ring_setup_single_issuer",
            Self::Polled => "ring_setup_polled",
        }
    }
}

/// A ring's submission thread: it takes each entry as it is pushed while it is awake, and sleeps
/// once it has found nothing for `idle`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SqThread {
    idle: Duration,
    /// When it last took an entry or was woken.
    last: Timestamp,
}

impl SqThread {
    /// A submit or a wait woke it at `now`.
    pub(crate) const fn woken(&mut self, now: Timestamp) {
        self.last = now;
    }
}

/// A simulated ring.
pub(crate) struct RingCore {
    pub(crate) identity: RingIdentity,
    /// The ring's number in its process, for the journal and its draws.
    pub(crate) ordinal: u32,
    /// The ring's number on its machine, which names its waits among every ring's.
    pub(crate) number: u32,
    pub(crate) kernel: WeakKernel,
    pub(crate) world: Weak<Process>,
    pub(crate) files_io: RingFiles,
    pub(crate) clock: SimClock,
    /// The ring's descriptor: `None` once closed or kept.
    pub(crate) fd: Option<OwnedFd>,
    pub(crate) face: Arc<Face>,
    pub(crate) made: Made,
    pub(crate) sq_thread: Option<SqThread>,
    /// The one thread that may enter a single-issuer ring.
    pub(crate) issuer: Option<ThreadId>,
    pub(crate) guard: SimForkGuard,
    pub(crate) timing: RingTiming,
    pub(crate) stream: Stream,
    /// The submission queue's depth.
    pub(crate) entries: u32,
    /// 128-byte submissions: the NVMe operations need them.
    pub(crate) big: bool,
    pub(crate) books: Books,
    /// The zero-copy receive queues registered, each at its id.
    pub(crate) zcrx: Vec<super::zcrx::ZcrxRing>,
    /// Pushed, not submitted.
    pub(crate) sq: VecDeque<Op>,
    /// Submitted, not executed (or a multishot operation still armed, or a chain's later
    /// operation waiting for the one before).
    pub(crate) flight: Vec<Op>,
    /// Executed: each due at its completion instant, reaped in `(due, seq)` order.
    pub(crate) cq: Vec<Done>,
    /// The order operations and completions were made in.
    pub(crate) seq: u64,
    /// The chains made, numbering each.
    pub(crate) chains: u64,
    /// Bytes charged to `RLIMIT_MEMLOCK`: the slots and the registered ranges.
    pub(crate) charged: u64,
    /// The last NVMe command's execution and completion instants, which a controller
    /// completing in order keeps to: its commands execute and complete as they were taken.
    pub(crate) nvme_exec: Timestamp,
    pub(crate) nvme_due: Timestamp,
}

impl fmt::Debug for RingCore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SimRing(#{}, {} pushed, {} in flight, {} completed)", self.ordinal, self.sq.len(), self.flight.len(), self.cq.len())
    }
}

impl RingCore {
    /// Makes a ring of shape `cfg` in `os`'s world, as the call `made` names does.
    pub(crate) fn new(os: &SimOs, cfg: &RingConfig, made: Made) -> io::Result<Self> {
        let kernel = os.kernel();
        let process = kernel.process();
        {
            let h = process.machine.host.lock();
            let admin = h.machine.caps().has(Cap::SYS_ADMIN);
            match h.machine.io_uring_disabled() {
                2 => return Err(io::Error::from_raw_os_error(libc::EPERM)),
                1 if !admin => return Err(io::Error::from_raw_os_error(libc::EPERM)),
                _ => {}
            }
        }
        if cfg.entries == 0 || cfg.entries > MAX_ENTRIES {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a ring has 1 to 32,768 entries"));
        }
        if let Some(poll) = cfg.sq_poll {
            if made == Made::Single {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a single-issuer ring defers its completion work, which a submission thread cannot",
                ));
            }
            if poll.cpu.is_some_and(|c| !process.machine.host.lock().machine.online_cpus().contains(c)) {
                return Err(io::Error::from_raw_os_error(libc::EINVAL));
            }
        }
        let slot_len = (cfg.slot_len as usize).div_ceil(PAGE) * PAGE;
        if slot_len > MAX_LEN {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a slot is at most 1 GiB"));
        }
        if u64::from(cfg.recv_slots) + u64::from(cfg.send_slots) + u64::from(cfg.buffers) > u64::from(MAX_SLOTS) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a ring has at most 16,384 slots and caller entries together"));
        }
        let charge = (u64::from(cfg.recv_slots) + u64::from(cfg.send_slots)) * slot_len as u64;
        process.model().pin_bytes(charge)?;
        let (fd, face) = match kernel.ring_object() {
            Ok(made) => made,
            Err(e) => {
                process.state().unpin_bytes(charge);
                return Err(e);
            }
        };
        process.rings.made(&face);
        let ordinal = process.rings.next_ordinal();
        let run_seed = run::with_core(|c, _| c.seed()).unwrap_or(0);
        let entries = cfg.entries.next_power_of_two();
        process.journal.record_text(
            "os",
            made.call(),
            format!("ring {ordinal}: {entries} entries, {} send and {} receive slots of {slot_len}", cfg.send_slots, cfg.recv_slots),
        );
        Ok(Self {
            identity: RingIdentity::new(),
            ordinal,
            number: process.machine.ring_model.next_number(),
            kernel: kernel.downgrade(),
            world: Arc::downgrade(&os.process),
            files_io: kernel.fs().ring_files(),
            clock: process.machine.clock.clone(),
            fd: Some(fd),
            face,
            made,
            sq_thread: cfg.sq_poll.map(|p| SqThread {
                idle: p.idle.max(Duration::from_millis(1)),
                last: process.machine.clock.now_unobserved(),
            }),
            issuer: (made == Made::Single).then(|| thread::current().id()),
            guard: SimForkGuard::new(process),
            timing: process.machine.ring_model.timing(),
            stream: Stream::new(process.seed, run_seed, ordinal),
            entries,
            big: cfg.big_entries,
            books: Books::new(cfg.send_slots, cfg.recv_slots, slot_len, cfg.files, cfg.buffers),
            zcrx: Vec::new(),
            sq: VecDeque::new(),
            flight: Vec::new(),
            cq: Vec::new(),
            seq: 0,
            chains: 0,
            charged: charge,
            nvme_exec: Timestamp::ZERO,
            nvme_due: Timestamp::ZERO,
        })
    }

    /// `Ok`; `Forked` in a forked child; [`OtherIssuer`] on a thread that may not enter a
    /// single-issuer ring.
    pub(crate) fn live(&self) -> io::Result<()> {
        if self.guard.is_forked() {
            return Err(io::Error::other(Forked));
        }
        if self.issuer.is_some_and(|t| t != thread::current().id()) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, OtherIssuer));
        }
        Ok(())
    }

    /// What a push does on a ring with a submission thread: the thread, if it is awake, takes
    /// what was pushed.
    pub(crate) fn pushed(&mut self) {
        let now = self.now();
        let Some(t) = self.sq_thread.as_mut() else { return };
        if now.saturating_since(t.last) <= t.idle {
            t.last = now;
            // A full completion queue leaves the entries to the next submit, which reports it.
            let _ = self.hand_over();
        }
    }

    /// The world's clock now.
    pub(crate) fn now(&self) -> Timestamp {
        self.clock.now_unobserved()
    }

    /// The next number in the ring's order.
    pub(crate) fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// The kernel, while the world lives.
    pub(crate) fn kernel(&self) -> Option<SimKernel> {
        self.kernel.upgrade()
    }

    /// A journal line of the ring's: `os <call> ring <n>: <detail>`.
    pub(crate) fn journal(&self, call: &str, detail: impl FnOnce() -> String) {
        if let Some(process) = self.world.upgrade() {
            process.journal.record_text("os", call, format!("ring {}: {}", self.ordinal, detail()));
        }
    }

    /// The completion queue's size.
    pub(crate) const fn cq_cap(&self) -> usize {
        self.entries as usize * 2
    }

    /// Operations pushed and not finally completed, and completions not reaped: what the
    /// completion queue must have room for.
    pub(crate) fn outstanding(&self) -> usize {
        self.sq.len() + self.flight.len() + self.cq.len()
    }

    /// The descriptor of fixed file `i`, while the entry holds one.
    pub(crate) fn file_fd(&self, i: u32) -> Option<BorrowedFd<'_>> {
        self.books.files.get(i as usize).and_then(|f| f.fd.as_ref()?.as_fd())
    }

    /// The ring's counts.
    pub(crate) fn stats(&self) -> RingStats {
        let program = |o: &Owner| matches!(o, Owner::Program(_));
        let in_flight = self.sq.iter().filter(|o| program(&o.owner)).count()
            + self.flight.iter().filter(|o| program(&o.owner)).count()
            + self.cq.iter().filter(|d| program(&d.owner) && !d.more && d.due > self.now()).count();
        let b = &self.books.buffers;
        RingStats {
            in_flight: u32::try_from(in_flight).unwrap_or(u32::MAX),
            lent: self.books.lent(),
            closing: self.books.closing(),
            stuck_entries: 0,
            lost_slots: RingIdentity::lost_slots(),
            lost_fixed_files: RingIdentity::lost_fixed_files(),
            buffers: u32::try_from(b.iter().filter(|e| e.range.is_some() && !e.unpinning).count()).unwrap_or(u32::MAX),
            fixed_in_flight: b.iter().map(|e| e.fixed_out).sum(),
            unpinning: u32::try_from(b.iter().filter(|e| e.unpinning).count()).unwrap_or(u32::MAX),
            lost_buffers: RingIdentity::lost_buffers(),
        }
    }

    /// Charges `n` more bytes to `RLIMIT_MEMLOCK`.
    pub(crate) fn charge(&mut self, n: u64) -> io::Result<()> {
        let Some(process) = self.world.upgrade() else {
            return Err(io::Error::from_raw_os_error(libc::EBADF));
        };
        process.model().pin_bytes(n)?;
        self.charged += n;
        Ok(())
    }

    /// Gives `n` charged bytes back.
    pub(crate) fn uncharge(&mut self, n: u64) {
        let n = n.min(self.charged);
        self.charged -= n;
        if let Some(process) = self.world.upgrade() {
            process.state().unpin_bytes(n);
        }
    }

    /// The instant `d` after `t`, the latest instant when past it.
    pub(crate) fn after(t: Timestamp, d: Duration) -> Timestamp {
        t.checked_add(d).unwrap_or(Timestamp::MAX)
    }
}
