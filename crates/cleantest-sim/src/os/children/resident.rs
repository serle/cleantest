//! A process inside a seeded run: a world of its own on the test's machine, whose threads are
//! the run's, so the seed orders them with every other.
//!
//! ```text
//!  the test's thread                         the resident's main thread
//!  w.child("writer").kill_at(..).spawn(v)
//!    a world beside `w`, a PID  ───────────►  at home in that world: runs the verb
//!  wait() blocks, the seed picks  ─────────►  .. each world call a point ..
//!                                             returns, panics, or is killed:
//!    ◄── how it ended, its pidfd readable ──    every thread of it leaves, no destructor run;
//!                                               the machine takes back what it held
//!  wait() has seen the end: its PID is free
//! ```
//!
//! Its value crosses as its report's bytes, as a real child's does: a value handed over in
//! memory would work here and nowhere else.

use core::{mem, panic::AssertUnwindSafe};
use std::{
    boxed::Box,
    format, io,
    os::fd::{AsFd as _, AsRawFd, OwnedFd, RawFd},
    panic,
    string::String,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    vec::Vec,
};

use worldports::{Pid, Signal, SocketKind};

use super::{ChildBuilder, ChildOutcome, ChildState, ChildValue, ParkAt, faults, side::panic_message, signal_name};
use crate::{
    Journal, Process, SimWorld,
    alloc_depth::WorldCall,
    clock::RunTime,
    points::{Participant, point_index},
    sched::{
        core::Point,
        run::{self, Unwound},
        schedule::Rng,
    },
    signals::state::{Effect, Target},
    world::Home,
};
use cleantest_process::kernel as raw;

/// The most points `kill_anywhere` draws from, as a power of two: the last it can draw is the
/// 1,023rd.
const REACH: usize = 10;

/// What a process's main thread runs; what it returns is its report's bytes.
pub type Body = Box<dyn FnOnce(SimWorld) -> Vec<u8> + Send>;

/// What the run knows of a resident's life.
#[derive(Default)]
struct Life {
    /// The points its threads are parked at.
    parked: Vec<String>,
    /// The point of an arming made since it last parked, which a release waits for.
    rearmed: Option<String>,
    /// The armings made: the next one's number.
    armings: u16,
    ended: Option<ChildOutcome>,
    /// What its world found at its end.
    end_checks: Vec<String>,
    killed_at: Option<String>,
    /// The test has seen its end, so its PID is free.
    reaped: bool,
}

/// A process inside a seeded run.
pub(crate) struct Resident {
    name: String,
    pid: Pid,
    /// The world that started it, whose journal tells its life.
    parent: SimWorld,
    /// Its own.
    world: SimWorld,
    life: Mutex<Life>,
    /// What a pidfd of it is a copy of, and the other end, which makes every copy readable:
    /// until its end was seen, after which no pidfd of it is opened.
    pidfd: Mutex<Option<(OwnedFd, OwnedFd)>>,
}

impl Resident {
    /// Starts the process `child` describes, its main thread running `body`, which a
    /// report calls `entry`.
    ///
    /// # Errors
    ///
    /// When a resident starts it, when the name is taken, when the machine has no PID left or
    /// starts no thread.
    pub(crate) fn start(child: ChildBuilder<'_>, entry: &str, body: Body) -> io::Result<Arc<Self>> {
        run::point(Point::Plain, "child.spawn");
        let parent = child.world.clone();
        let of = parent.process();
        let name = child.name;
        if of.participant.as_resident().is_some() {
            return Err(io::Error::other("a child's world starts no children: only the test process spawns and forks"));
        }
        if of.machine.is_named(&name) {
            return Err(io::Error::other(format!("a child named `{name}` was already spawned in this world")));
        }
        let declared = of.participant.declared().iter().filter(|d| d.of.as_deref().is_none_or(|of| of == name)).cloned().collect();
        faults::watch()?;
        let ends = raw::socketpair(SocketKind::Stream)?;
        let mut failed = None;
        let resident = Arc::new_cyclic(|me: &Weak<Self>| {
            let participant = Participant::resident(Weak::clone(me), &name, declared, child.kill_at);
            let world = parent.beside_as(&name, participant).unwrap_or_else(|e| {
                failed = Some(e);
                parent.clone()
            });
            let pid = world.process().state().getpid();
            Self {
                pid,
                name,
                parent: parent.clone(),
                world,
                life: Mutex::default(),
                pidfd: Mutex::new(Some(ends)),
            }
        });
        if let Some(e) = failed {
            return Err(io::Error::other(e));
        }
        parent.kernel().keep_apart();
        resident.world.kernel().keep_apart();
        run::now_several();
        resident.world.kernel().inherited(child.inherit);
        if let Some((point, nth)) = child.arm {
            resident.arm("park_at_nth", point, nth);
        }
        if child.kill_anywhere {
            resident.doom();
        }
        parent.journal().record_text("process", "spawned", format!("{} {entry} pid {}", resident.name, resident.pid.as_raw()));
        resident.begin(body)?;
        Ok(resident)
    }
    /// Starts the main thread.
    fn begin(self: &Arc<Self>, verb: Body) -> io::Result<()> {
        let process = self.process();
        let home = Home::of(process, self.world.inner_ref());
        let place = home.place();
        // Held weakly: what a killed thread holds is never let go.
        let (me, world) = (Arc::downgrade(self), self.world.clone());
        let main = move || {
            home.settle();
            world.process().state().begins_here();
            world.process().participant.begins();
            let ended = panic::catch_unwind(AssertUnwindSafe(|| verb(world)));
            let Some(me) = me.upgrade() else { return };
            match ended {
                Ok(bytes) => me.exits(ChildValue::decode(bytes).expect("invariant: a report's own bytes decode")),
                Err(payload) if payload.is::<Unwound>() => panic::resume_unwind(payload),
                Err(payload) => me.dies(ChildOutcome::Panicked(panic_message(&*payload))),
            }
        };
        run::spawn(&self.name, place, Box::new(main)).map(drop)
    }
    fn life(&self) -> MutexGuard<'_, Life> {
        self.life.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn process(&self) -> &Arc<Process> {
        self.world.process()
    }
    pub(crate) fn name(&self) -> &str {
        &self.name
    }
    /// The record its life is told in: its parent's.
    pub(super) fn journal(&self) -> Journal {
        self.parent.journal()
    }
    pub(crate) fn pid(&self) -> Pid {
        self.pid
    }
    /// Draws the point it dies at: every size of number is as likely, so a short life and a long
    /// one are both met early, middle and late.
    fn doom(self: &Arc<Self>) {
        let process = self.process();
        let seed = process.seed ^ run::with_core(|core, _| core.seed()).unwrap_or(0);
        let mut draws = Rng::new(seed);
        let least = 1 << draws.below(REACH);
        let nth = (least + draws.below(least)) as u64;
        let me = Arc::downgrade(self);
        let act = move || {
            if let Some(me) = me.upgrade() {
                me.killed(format!("scheduling point {nth}"));
            }
        };
        run::doom(process.number, nth, Arc::new(act));
    }

    // ------------------------------------------------------------------ its end

    /// Its verb returned: its world's end checks, then its end, the threads it left running gone
    /// with it.
    fn exits(self: Arc<Self>, value: ChildValue) {
        let found = self.world.inner_ref().checks();
        self.life().end_checks = found;
        self.dies(ChildOutcome::Exited(value));
    }
    /// It is killed at `point`, where its own arming or the seed put its end.
    pub(crate) fn killed(self: Arc<Self>, point: String) {
        self.life().killed_at = Some(point);
        self.dies(ChildOutcome::Signalled(Signal::KILL));
    }
    /// Ends it: its threads leave where they stand, the machine takes back what it held, and
    /// whoever waits for it looks again. On a thread of its own this never returns, unless the
    /// run is over and unwinds; it takes the handle, since what a thread that leaves holds is
    /// never let go.
    pub(crate) fn dies(self: Arc<Self>, how: ChildOutcome) {
        let own = Home::is_in(self.process());
        self.end(how);
        drop(self);
        if own {
            run::leave();
        }
    }
    fn end(&self, how: ChildOutcome) {
        if run::over() != Some(false) {
            return;
        }
        // It looks at, and takes away, memory of a process that may not be the thread's own.
        let _world = WorldCall::enter();
        let process = self.process();
        {
            let mut life = self.life();
            if life.ended.is_some() {
                return;
            }
            life.ended = Some(how.clone());
            life.parked.clear();
        }
        run::kill_process(process.number);
        self.world.inner_ref().released();
        self.parent.journal().record_text("process", "ended", format!("{} {}", self.name, recorded(&how)));
        if let Some((_, shown)) = &*self.ends_of_pidfd() {
            raw::nudge(shown.as_fd());
        }
        run::with_core(|core, me| core.changed(Some(me), true));
    }
    /// How it ended, if it has.
    pub(crate) fn ended(&self) -> Option<ChildOutcome> {
        self.life().ended.clone()
    }
    /// The test has seen its end: its PID is free from here, as a reaped child's is.
    pub(crate) fn reap(&self) {
        let first = !mem::replace(&mut self.life().reaped, true);
        if first {
            drop(self.ends_of_pidfd().take());
            self.process().machine.pid_exit(self.pid.as_raw().cast_unsigned());
        }
    }
    /// Whether the test has seen its end.
    pub(crate) fn is_reaped(&self) -> bool {
        self.life().reaped
    }
    /// The test lets go of its handle.
    pub(super) fn reap_or_kill(&self) {
        if run::over() != Some(false) {
            drop(self.ends_of_pidfd().take());
            return;
        }
        self.end(ChildOutcome::Signalled(Signal::KILL));
        self.reap();
    }

    // ------------------------------------------------------------------ the test's side

    /// Blocks until it has ended, or until a thread of it parks; answers how it ended.
    #[track_caller]
    fn until_stopped(&self, call: &str) -> Option<ChildOutcome> {
        run::point(Point::Plain, call);
        run::block_until(RunTime::NEVER, call, &|| {
            let life = self.life();
            life.ended.is_some() || !life.parked.is_empty()
        });
        self.ended().inspect(|_| self.reap())
    }
    /// Waits until it is parked at `point`; fails the test if it ends first.
    #[track_caller]
    pub(super) fn until_parked(&self, point: &str) {
        if let Some(how) = self.until_stopped("child.park_at") {
            panic!("child `{}` exited before its armed park `{point}`: {}", self.name, shown(&how));
        }
    }
    #[track_caller]
    pub(crate) fn wait(&self) -> ChildOutcome {
        let Some(how) = self.until_stopped("child.wait") else {
            let parked = self.life().parked.first().cloned().unwrap_or_default();
            panic!("`child.wait()` on `{}`, which is parked at {parked}: `release()` or `kill()` it first", self.name);
        };
        let found = self.life().end_checks.clone();
        assert!(found.is_empty(), "child `{}`: its world found, at its end:\n  {}", self.name, found.join("\n  "));
        how
    }
    pub(super) fn state(&self) -> ChildState {
        run::point(Point::Plain, "child.state");
        let life = self.life();
        let state = match &life.ended {
            Some(ChildOutcome::Exited(_)) => ChildState::Exited,
            Some(ChildOutcome::Panicked(_)) => ChildState::Panicked,
            Some(ChildOutcome::Signalled(_)) => ChildState::Signalled,
            None => match life.parked.first() {
                Some(point) => ChildState::Parked { point: point.clone() },
                None => ChildState::Running,
            },
        };
        let ended = life.ended.is_some();
        drop(life);
        if ended {
            self.reap();
        } else {
            // A test that asks again and again lets the child run.
            run::nothing_yet_here();
        }
        state
    }
    #[track_caller]
    pub(crate) fn signal(self: &Arc<Self>, signal: Signal) {
        assert!(!signal.stops(), "child `{}`: a stop signal would hold every advance of the world's clock", self.name);
        run::point(Point::Plain, "child.signal");
        if self.ended().is_some() {
            return self.reap();
        }
        self.parent.journal().record_text("process", "signalled", format!("{} {}", self.name, signal_name(signal)));
        self.receives(signal);
    }
    /// It is sent `signal`, by the test or by another process.
    pub(crate) fn receives(self: &Arc<Self>, signal: Signal) {
        if signal.raw() == 0 || self.ended().is_some() {
            return;
        }
        if signal == Signal::KILL {
            return Arc::clone(self).dies(ChildOutcome::Signalled(signal));
        }
        let signals = &self.process().signals;
        match signals.send(signal, Target::Process, self.pid.as_raw()) {
            Effect::Nothing => {}
            Effect::Default => return Arc::clone(self).dies(ChildOutcome::Signalled(signal)),
            Effect::Runs(action) => signals.post(signal, action),
        }
        run::with_core(|core, me| core.changed(Some(me), true));
    }
    #[track_caller]
    pub(super) fn release(&self) {
        run::point(Point::Plain, "child.release");
        let rearmed = {
            let mut life = self.life();
            if let Some(how) = &life.ended {
                panic!("`child.release()` on `{}`, which has ended: {}", self.name, shown(how));
            }
            assert!(!life.parked.is_empty(), "`child.release()` on `{}`, which is running, not parked", self.name);
            life.parked.clear();
            life.rearmed.clone()
        };
        run::with_core(|core, me| core.changed(Some(me), true));
        self.parent.journal().record_text("process", "released", self.name.clone());
        if let Some(point) = rearmed {
            self.until_parked(&point);
        }
    }
    #[track_caller]
    pub(super) fn arm(&self, call: &str, point: String, nth: u16) {
        if let Some(how) = self.ended() {
            panic!("`child.{call}()` on `{}`, which has ended: {}", self.name, shown(&how));
        }
        let Some(index) = point_index(&point) else {
            panic!("child `{}`: `{point}` is no catalogue entry and no site of the linked tables", self.name);
        };
        self.process().participant.arm(index, nth);
        let arming = {
            let mut life = self.life();
            life.armings = life
                .armings
                .checked_add(1)
                .unwrap_or_else(|| panic!("child `{}`: its 65,536th arming (an arming's epoch never wraps)", self.name));
            life.rearmed = Some(point.clone());
            life.armings
        };
        self.parent.journal().record_text("process", "armed", format!("{} {point} nth {nth} (arming {arming})", self.name));
    }
    pub(super) fn calls(&self) -> Vec<String> {
        self.process().participant.sequence()
    }
    pub(super) fn killed_at(&self) -> Option<String> {
        self.life().killed_at.clone()
    }

    // ------------------------------------------------------------------ its own side

    /// Parks the calling thread, one of its own, until the test releases it.
    pub(crate) fn park(&self, at: &ParkAt) {
        let round = {
            let mut life = self.life();
            life.rearmed = None;
            life.parked.push(at.point.clone());
            life.armings
        };
        self.parent.journal().record_text("process", "parked", format!("{} {} (arming {round})", self.name, at.point));
        run::with_core(|core, me| core.changed(Some(me), true));
        run::block_until(RunTime::NEVER, "child.park", &|| self.life().parked.is_empty());
    }
    /// A new descriptor that every pidfd of it is a copy of; `ESRCH` once its end was seen.
    pub(crate) fn pidfd(&self) -> io::Result<OwnedFd> {
        match &*self.ends_of_pidfd() {
            Some((pidfd, _)) => raw::dup_cloexec(pidfd.as_fd()),
            None => Err(io::Error::from_raw_os_error(libc::ESRCH)),
        }
    }
    fn ends_of_pidfd(&self) -> MutexGuard<'_, Option<(OwnedFd, OwnedFd)>> {
        self.pidfd.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// How it ended, as the record says it of every kind of process: a real one's exit status.
fn recorded(how: &ChildOutcome) -> String {
    match how {
        ChildOutcome::Exited(_) => String::from("exited 0"),
        ChildOutcome::Panicked(_) => String::from("exited 101"),
        ChildOutcome::Signalled(s) => format!("signalled {}", signal_name(*s)),
    }
}

/// How it ended, as a message says it.
fn shown(how: &ChildOutcome) -> String {
    match how {
        ChildOutcome::Exited(v) => format!("exited: {v:?}"),
        ChildOutcome::Panicked(m) => format!("panicked: {m}"),
        ChildOutcome::Signalled(s) => format!("signalled: {}", signal_name(*s)),
    }
}

impl Process {
    /// Where the descriptor the process was started with at `number` is in this one, until taken.
    pub(crate) fn inherited_at(&self, number: RawFd) -> Option<RawFd> {
        let inherited = self.inherited.lock().unwrap_or_else(PoisonError::into_inner);
        inherited.get(&number).map(AsRawFd::as_raw_fd)
    }
    /// Takes the descriptor the process was started with at `number`, once.
    pub(crate) fn take_inherited(&self, number: RawFd) -> Option<OwnedFd> {
        self.inherited.lock().unwrap_or_else(PoisonError::into_inner).remove(&number)
    }
}
