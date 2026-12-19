//! The test's side of a child that is a process of the machine's own kernel.

use core::{
    mem,
    sync::atomic::{AtomicBool, AtomicU16, Ordering},
};
use std::{
    borrow::ToOwned,
    env, format, fs, io,
    os::{
        fd::{AsFd, AsRawFd, OwnedFd, RawFd},
        unix::fs::MetadataExt,
    },
    string::{String, ToString},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    vec::Vec,
};

use worldports::{Pid, Signal};

use super::{
    Blocks, ChildBuilder, ChildOutcome, ChildState, ChildValue, RingFile, no_slot,
    side::Descriptor,
    signal_name,
    spawn::{self, Request},
    sys::{self, Ended},
    waits::{Arming, EMPTY, MARKED, SlotWaits},
};

use crate::{SimWorld, points::point_index};
use cleantest_process::{
    Record,
    clock_block::{Slot, SlotState, SlotWord},
    kernel as raw,
    ring::Consumer,
};

/// What the handle has read from the child's ring and its pidfd.
#[derive(Default)]
struct Seen {
    parked: Option<String>,
    value: Option<ChildValue>,
    panicked: Option<String>,
    end_checks: Vec<String>,
    ended: Option<Ended>,
    calls: Vec<String>,
    diverged: Option<u64>,
    killed_at: Option<String>,
    reaped: bool,
    /// A signal that ends the child was sent: a park still recorded is no reason to refuse a wait.
    ending: bool,
    /// The point of an arming made since the child last parked, which a release waits for.
    rearmed: Option<String>,
}

/// A child that is a process of the machine's own kernel.
///
/// Dropping it reaps an ended child and kills one still running.
pub(super) struct RealChild {
    core: Arc<Handle>,
}

/// What a child's handle holds. The world looks through it for a child that died while another
/// thread of the test still waits for it.
pub(crate) struct Handle {
    world: SimWorld,
    name: String,
    pid: Pid,
    pidfd: OwnedFd,
    slot: usize,
    word: SlotWord,
    ring: RingFile<Consumer>,
    /// The last arming's epoch: armings number 1, 2, … and never wrap.
    epoch: AtomicU16,
    seen: Mutex<Seen>,
    /// Whether the test has been told how the child ended.
    told: AtomicBool,
}

impl ChildBuilder<'_> {
    /// Starts the child as a process of the machine's own kernel.
    pub(super) fn start(&mut self, entry: &str, plain: Option<String>) -> io::Result<RealChild> {
        let w = self.world;
        w.refuse_unseen("w.child(..).spawn", None)?;
        let blocks = w.blocks()?;
        let (desc_path, _, ring_path) = spawn::paths(&blocks.dir, &self.name);
        if desc_path.exists() {
            return Err(io::Error::other(format!("a child named `{}` was already spawned in this world", self.name)));
        }
        let (slot, word) = blocks.clock.reserve().ok_or_else(|| no_slot(blocks, "w.child(..).spawn"))?;
        // The child's clock starts at the time it reads here, which no later advance reaches.
        blocks.publish_time(|| w.process().machine.clock.now_unobserved().as_nanos());
        let inherit = mem::take(&mut self.inherit);
        self.start_in(entry, plain, inherit, (slot, word)).inspect_err(|_| {
            // A child that never started gives back its slot, its ring file and its descriptor.
            if let Some(s) = blocks.clock.slot(slot) {
                s.gone(word.generation());
                s.free(s.word());
            }
            let _ = fs::remove_file(&ring_path);
            let _ = fs::remove_file(&desc_path);
        })
    }
    /// Starts the child in slot `slot`, reserved with `word`.
    fn start_in(&self, entry: &str, plain: Option<String>, inherit: Vec<(OwnedFd, RawFd)>, (slot, word): (usize, SlotWord)) -> io::Result<RealChild> {
        let w = self.world;
        let process = w.process();
        let blocks = w.blocks()?;
        let (desc_path, log, ring_path) = spawn::paths(&blocks.dir, &self.name);
        let waits = slot_waits(blocks, slot)?;
        // The reservation's winner writes the arm word, after its CAS and before the child exists:
        // a reused slot's last arming never reaches the new child.
        let arming = match &self.arm {
            Some((point, nth)) => {
                let index = point_index(point).ok_or_else(|| io::Error::other(format!("`{point}` is no catalogue entry and no site of the linked tables")))?;
                Arming { point: index, nth: *nth, epoch: 1 }.word()
            }
            None => 0,
        };
        waits.arm.store(arming, Ordering::Release);
        let ring = RingFile::create(&ring_path)?;
        let model = process.machine.pid_reserve(&self.name)?;
        let desc = Descriptor {
            name: self.name.clone(),
            test: w.test_id().to_string(),
            slot,
            generation: word.generation(),
            pid: model,
            pdeathsig: !keep_children(),
            declared: process.participant.declared().iter().filter(|d| d.of.as_deref().is_none_or(|of| of == self.name)).cloned().collect(),
            kill_at: self.kill_at.clone(),
            libraries: process.libraries.lines().to_vec(),
            faults: process.machine.faults.foreign(),
            wall: process.machine.clock.wall_anchor().as_unix_nanos(),
        };
        let started = fs::write(&desc_path, desc.to_yaml()).and_then(|()| {
            spawn::start(Request {
                entry: entry.to_owned(),
                plain,
                descriptor: desc_path,
                log,
                world_env: w.env_vars(),
                inherit,
            })
        });
        let started = started.inspect_err(|_| process.machine.pid_exit(model))?;
        process.machine.pid_bind(model, started.pid);
        if let Some(s) = blocks.clock.slot(slot) {
            s.set_pidfd_ino(fs::metadata(format!("/proc/self/fd/{}", started.pidfd.as_raw_fd())).map(|m| m.ino()).unwrap_or(0));
        }
        let pid = model_pid(model);
        w.journal().record_text("process", "spawned", format!("{} {entry} pid {model}", self.name));
        Ok(RealChild::of(Handle {
            world: w.clone(),
            name: self.name.clone(),
            pid,
            pidfd: started.pidfd,
            slot,
            word,
            ring,
            epoch: AtomicU16::new(u16::from(self.arm.is_some())),
            seen: Mutex::new(Seen::default()),
            told: AtomicBool::new(false),
        }))
    }
}

/// A model PID the world reserved as a `Pid`.
pub(crate) fn model_pid(model: u32) -> Pid {
    i32::try_from(model).ok().and_then(Pid::from_raw).expect("invariant: reserved model PIDs are 4100 and up, below 2^22")
}

impl Handle {
    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Reads every record the child has published, and whether it has ended; first publishes the
    /// test's time in the clock block, so the child reads the time the test has reached. A child
    /// found ended goes `Gone`; its slot stays this handle's until the handle drops.
    #[track_caller]
    fn poll(&self) {
        // Before the conductor's lock, which a forked child must never take on its parent's
        // world.
        self.world.process().journal.guard().check("a child's handle");
        if let Some(b) = self.world.process().machine.blocks.get() {
            b.publish_time(|| self.world.process().machine.clock.now_unobserved().as_nanos());
        }
        let mut s = self.seen();
        self.ring.drain(|r| self.take(&mut s, r));
        if s.ended.is_none()
            && let Ok(Some(e)) = sys::ended(self.pidfd.as_fd())
        {
            // Everything the child wrote before it died is in the ring now.
            self.ring.drain(|r| self.take(&mut s, r));
            s.ended = Some(e);
            self.gone();
            self.world.journal().record_text("process", "ended", format!("{} {}", self.name, describe(e)));
        }
    }
    fn take(&self, s: &mut Seen, r: &[u8]) {
        let Some((&k, rest)) = r.split_first() else { return };
        let text = String::from_utf8_lossy(rest).into_owned();
        match Record::from_byte(k) {
            Some(Record::Journal) => {
                let mut f = text.splitn(3, '\t');
                let (part, op, detail) = (f.next().unwrap_or(""), f.next().unwrap_or(""), f.next().unwrap_or(""));
                self.world.journal().record_text(&format!("{}.{part}", self.name), op, detail.to_owned());
            }
            Some(Record::Outcome) => s.value = ChildValue::decode(rest.to_vec()),
            Some(Record::Panicked) => s.panicked = Some(text),
            Some(Record::EndCheck) => s.end_checks.push(text),
            Some(Record::Parked) => {
                s.rearmed = None;
                s.parked = Some(text);
            }
            Some(Record::Resumed) => s.parked = None,
            Some(Record::Call) => s.calls.push(text),
            Some(Record::Diverged) => s.diverged = text.parse().ok(),
            Some(Record::Killed) => s.killed_at = Some(text),
            // An isolated test's alone: a world's child installs no fault handler.
            Some(Record::Fault) | None => s.end_checks.push(format!("a record the world does not know (kind {k})")),
        }
    }
    /// Kills the child if it still runs, and waits for its death.
    pub(crate) fn end(&self) {
        self.poll();
        if self.seen().ended.is_some() {
            return;
        }
        let _ = sys::send_signal(self.pidfd.as_fd(), libc::SIGKILL);
        // Stops on its death, and on any error: `ECHILD` from a test process that ignores
        // `SIGCHLD`, whose children the kernel reaps at their exit, leaves nothing to wait for.
        while let Ok(None) = sys::ended(self.pidfd.as_fd()) {
            let _ = sys::readable(self.pidfd.as_fd(), 100);
        }
        self.gone();
    }
    /// The dead child's slot goes `Gone` at its generation, so no advance waits for it. It is
    /// not freed here: a slot is `Free` only once its handle is gone ([`RealChild::free`]), so no
    /// call on this handle can reach a next occupant. Its life in the PID map ends with the slot's move, once: a later call never ends the life
    /// a reuse of its PID gave another child.
    fn gone(&self) {
        let Some(b) = self.world.process().machine.blocks.get() else { return };
        if let Some(slot) = b.clock.slot(self.slot)
            && slot.gone(self.word.generation())
        {
            self.world.process().machine.pid_exit(self.pid.as_raw().cast_unsigned());
            b.clock.wake_changes();
        }
    }
    /// How the child died, when no test has asked and it did not end by returning: the reason a
    /// wait for it never ends.
    pub(crate) fn died(&self) -> Option<String> {
        if self.told.load(Ordering::Relaxed) {
            return None;
        }
        self.poll();
        let s = self.seen();
        match (s.ended?, &s.panicked) {
            (_, Some(text)) => Some(format!("child `{}` panicked: {text}", self.name)),
            (Ended::Signalled(n), _) if [libc::SIGABRT, libc::SIGSEGV, libc::SIGBUS, libc::SIGILL].contains(&n) => Some(format!("child `{}` was {}", self.name, describe(Ended::Signalled(n)))),
            (e, None) if s.value.is_none() => Some(format!("child `{}` ended with no outcome: {}", self.name, describe(e))),
            _ => None,
        }
    }
}

impl RealChild {
    pub(super) fn name(&self) -> &str {
        &self.core.name
    }
    /// The handle of a child the world started (a fork), its ring already made.
    pub(super) fn adopt(world: SimWorld, name: String, pid: Pid, pidfd: OwnedFd, slot: usize, word: SlotWord, ring: RingFile<Consumer>) -> Self {
        Self::of(Handle {
            world,
            name,
            pid,
            pidfd,
            slot,
            word,
            ring,
            epoch: AtomicU16::new(0),
            seen: Mutex::new(Seen::default()),
            told: AtomicBool::new(false),
        })
    }
    /// The handle, known to the world's own waits.
    pub(super) fn of(handle: Handle) -> Self {
        let handle = Arc::new(handle);
        let mut watched = handle.world.process().children.lock().unwrap_or_else(PoisonError::into_inner);
        watched.retain(|w| w.strong_count() > 0);
        watched.push(Arc::downgrade(&handle));
        drop(watched);
        Self { core: handle }
    }
    /// The child's slot index and the state its word holds now, for the crate's own tests.
    #[cfg(test)]
    pub(crate) fn slot_now(&self) -> (usize, SlotState) {
        let blocks = self.core.world.process().machine.blocks.get();
        let state = blocks.and_then(|b| b.clock.slot(self.core.slot)).map_or(SlotState::Free, |s| s.word().state());
        (self.core.slot, state)
    }
    /// The handle's last step, once its child is dead and reaped: the slot's park records are
    /// cleared and the slot goes `Free` for its next occupant.
    fn free(&self) {
        let Some(b) = self.core.world.process().machine.blocks.get() else { return };
        let Some(slot) = b.clock.slot(self.core.slot) else { return };
        let w = slot.word();
        if w.generation() != self.core.word.generation() || w.state() != SlotState::Gone {
            return;
        }
        if let Some(waits) = b.waits.slot(self.core.slot) {
            // The dead occupant parks no more, and no release can reach these records now.
            for rec in &waits.records {
                rec.word.store(EMPTY, Ordering::Release);
            }
        }
        slot.free(w);
    }
    /// The handle's own slot in the clock block and the wait table, for a call that writes there.
    ///
    /// # Panics
    ///
    /// When the call is made on an ended child, naming `call` and how the child ended; and when
    /// the slot no longer holds the handle's generation (an invariant: it is freed only at the
    /// handle's drop).
    #[track_caller]
    fn own_slot(&self, call: &str) -> (&Slot, &SlotWaits) {
        let ended = self.core.seen().ended;
        if let Some(e) = ended {
            panic!("`child.{call}()` on `{}`, which has ended: {}", self.core.name, describe(e));
        }
        let blocks = self.core.world.process().machine.blocks.get();
        let b = blocks.expect("invariant: a child's world made its blocks before the child started");
        let (Some(slot), Some(waits)) = (b.clock.slot(self.core.slot), b.waits.slot(self.core.slot)) else {
            unreachable!("a child's slot index is one the clock block and the wait table have");
        };
        let generation = slot.word().generation();
        assert_eq!(
            generation,
            self.core.word.generation(),
            "invariant: child `{}`'s slot holds its generation until its handle drops",
            self.core.name
        );
        (slot, waits)
    }
    /// Waits until the child is parked at `point`; fails the test if it ends first.
    #[track_caller]
    pub(super) fn until_parked(&self, point: &str) {
        loop {
            self.core.poll();
            let s = self.core.seen();
            if s.parked.is_some() {
                return;
            }
            if s.ended.is_some() {
                drop(s);
                panic!("child `{}` exited before its armed park `{point}`: {}", self.core.name, self.outcome_text());
            }
            drop(s);
            let _ = sys::readable(self.core.pidfd.as_fd(), 10);
        }
    }
    /// Blocks until the child ends, and returns how.
    ///
    /// # Panics
    ///
    /// When the child is parked at a point (release or kill it first), when it exited without
    /// writing an outcome (its entry matched no test), or when its world's end checks failed.
    #[track_caller]
    pub(super) fn wait(&self) -> ChildOutcome {
        loop {
            self.core.poll();
            let s = self.core.seen();
            if s.ended.is_some() {
                break;
            }
            if let Some(p) = &s.parked
                && !s.ending
            {
                panic!("`child.wait()` on `{}`, which is parked at {p}: `release()` or `kill()` it first", self.core.name);
            }
            drop(s);
            let _ = sys::readable(self.core.pidfd.as_fd(), 100);
        }
        self.core.told.store(true, Ordering::Relaxed);
        let s = self.core.seen();
        assert!(s.end_checks.is_empty(), "child `{}`: its world found, at its end:\n  {}", self.core.name, s.end_checks.join("\n  "));
        match (s.ended, &s.value, &s.panicked) {
            (Some(Ended::Signalled(n)), _, _) => ChildOutcome::Signalled(Signal::from_raw(n)),
            (_, _, Some(m)) => ChildOutcome::Panicked(m.clone()),
            (_, Some(v), _) => ChildOutcome::Exited(v.clone()),
            (e, None, None) => panic!(
                "child `{}` ran no verb entry ({}): its entry matched no test in {}, or it could not join the world; its output is in logs/{}.log",
                self.core.name,
                e.map_or_else(String::new, describe),
                env::current_exe().map(|p| p.display().to_string()).unwrap_or_default(),
                self.core.name
            ),
        }
    }
    /// Returns the value the child's verb returned.
    ///
    /// # Panics
    ///
    /// As [`RealChild::wait`], and when the child did not exit with a value (it panicked or was
    /// killed).
    #[track_caller]
    pub(super) fn value(&self) -> ChildValue {
        match self.wait() {
            ChildOutcome::Exited(v) => v,
            other => panic!("`child.value()` on `{}`, which did not exit with a value: {other:?}", self.core.name),
        }
    }
    /// Returns the child's PID, as the world's calls name it (`w.os().pidfd_open(c.pid())`) and
    /// as the child's own `getpid()` reports it.
    pub(super) fn pid(&self) -> Pid {
        self.core.pid
    }
    /// Returns the child's state now.
    pub(super) fn state(&self) -> ChildState {
        self.core.poll();
        let s = self.core.seen();
        match (s.ended, &s.parked, &s.panicked) {
            (Some(Ended::Signalled(_)), _, _) => ChildState::Signalled,
            (Some(_), _, Some(_)) => ChildState::Panicked,
            (Some(_), _, None) => ChildState::Exited,
            (None, Some(p), _) => ChildState::Parked { point: p.clone() },
            (None, None, _) => ChildState::Running,
        }
    }
    /// Sends the child `signal`; nothing on an ended child.
    ///
    /// # Panics
    ///
    /// For a stop signal: a stopped participant would hold every advance.
    #[track_caller]
    pub(super) fn signal(&self, signal: Signal) {
        assert!(!signal.stops(), "child `{}`: a stop signal would hold every advance of the world's clock", self.core.name);
        self.core.poll();
        if self.core.seen().ended.is_some() {
            return;
        }
        if sys::send_signal(self.core.pidfd.as_fd(), signal.raw()).is_ok() {
            // Only SIGKILL ends a child whatever it handles.
            if signal == Signal::KILL {
                self.core.seen().ending = true;
            }
            self.core.world.journal().record_text("process", "signalled", format!("{} {}", self.core.name, signal_name(signal)));
        }
    }
    /// Releases every thread of the child parked at a point: every parked record claimed first,
    /// then the slot marked, then each claimed record set "marked" and woken. When the child was
    /// armed again while parked (`c.park_at(..)`), returns once it parks there.
    ///
    /// # Panics
    ///
    /// When the child has ended or is not parked, or, re-armed, when it ends before parking
    /// again.
    #[track_caller]
    pub(super) fn release(&self) {
        self.core.poll();
        let (slot, waits) = self.own_slot("release");
        if self.core.seen().parked.is_none() {
            panic!("`child.release()` on `{}`, which is running, not parked", self.core.name);
        }
        let claimed = waits.claim_parked();
        slot.mark();
        for (rec, _) in waits.records.iter().zip(claimed).filter(|(_, c)| *c) {
            rec.word.store(MARKED, Ordering::Release);
            raw::futex_wake(&rec.word, 1);
        }
        let rearmed = {
            let mut s = self.core.seen();
            s.parked = None;
            s.rearmed.clone()
        };
        self.core.world.journal().record_text("process", "released", self.core.name.clone());
        if let Some(point) = rearmed {
            self.until_parked(&point);
        }
    }
    /// Arms the running child to park at its next arrival at `point`.
    ///
    /// # Panics
    ///
    /// When the child has ended, when `point` is unknown, or at the child's 65,536th arming.
    #[track_caller]
    pub(super) fn park_at(&self, point: String) {
        self.arm("park_at", point, 1);
    }
    /// Arms the running child to park at its `n`th arrival at `point` from now.
    ///
    /// # Panics
    ///
    /// When the child has ended, when `point` is unknown, or at the child's 65,536th arming.
    #[track_caller]
    pub(super) fn park_at_nth(&self, point: String, n: u16) {
        self.arm("park_at_nth", point, n);
    }
    /// Writes the arming of `point`'s `n`th arrival into the child's arm word, as `call`.
    #[track_caller]
    fn arm(&self, call: &str, point: String, n: u16) {
        self.core.poll();
        let (_, waits) = self.own_slot(call);
        let index = point_index(&point).unwrap_or_else(|| panic!("child `{}`: `{point}` is no catalogue entry and no site of the linked tables", self.core.name));
        let epoch = self
            .core
            .epoch
            .load(Ordering::Relaxed)
            .checked_add(1)
            .unwrap_or_else(|| panic!("child `{}`: its 65,536th arming (an arming's epoch never wraps)", self.core.name));
        self.core.epoch.store(epoch, Ordering::Relaxed);
        waits.arm.store(Arming { point: index, nth: n, epoch }.word(), Ordering::Release);
        self.core.seen().rearmed = Some(point.clone());
        self.core
            .world
            .journal()
            .record_text("process", "armed", format!("{} {point} nth {n} (arming {epoch})", self.core.name));
    }
    /// The calls the child's main thread made, by identity, in order (the crash sweep's
    /// recording).
    pub(super) fn calls(&self) -> Vec<String> {
        self.core.poll();
        self.core.seen().calls.clone()
    }
    /// The first call at which the sweep's run diverged from its recording (from 1), if it did.
    pub(super) fn diverged(&self) -> Option<u64> {
        self.core.poll();
        self.core.seen().diverged
    }
    /// The point the child was killed at by its own arming, if it was.
    pub(super) fn killed_at(&self) -> Option<String> {
        self.core.poll();
        self.core.seen().killed_at.clone()
    }
    fn outcome_text(&self) -> String {
        let s = self.core.seen();
        match (s.ended, &s.value, &s.panicked) {
            (Some(Ended::Signalled(n)), _, _) => format!("signalled: {}", signal_name(Signal::from_raw(n))),
            (_, _, Some(m)) => format!("panicked: {m}"),
            (_, Some(v), _) => format!("exited: {v:?}"),
            (e, None, None) => format!("ended without an outcome ({})", e.map_or_else(String::new, describe)),
        }
    }
}

impl Drop for RealChild {
    /// Kills a child still running and waits for its death, reaps it, then frees its slot.
    fn drop(&mut self) {
        self.core.end();
        {
            let mut s = self.core.seen();
            if !s.reaped {
                s.reaped = sys::reap(self.core.pidfd.as_fd()).is_ok();
            }
        }
        self.free();
    }
}

fn slot_waits(b: &Blocks, slot: usize) -> io::Result<&SlotWaits> {
    b.waits.slot(slot).ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))
}

/// Whether children are kept where they stop (`CLEANTEST_KEEP=1`): they then set no
/// parent-death signal.
fn keep_children() -> bool {
    env::var_os("CLEANTEST_KEEP").is_some_and(|v| v == "1")
}

fn describe(e: Ended) -> String {
    match e {
        Ended::Exited(c) => format!("exited {c}"),
        Ended::Signalled(n) => format!("signalled {}", signal_name(Signal::from_raw(n))),
    }
}
