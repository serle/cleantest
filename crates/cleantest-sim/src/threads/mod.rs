//! `SimThreads`: a test world's threads.
//!
//! ```text
//!   on a thread of a scheduled run        on any other thread
//!   ──────────────────────────────        ───────────────────
//!   one thread runs at a time; every      real threads that run freely, each counted
//!   call is a scheduling point, every     by the world's clock; the locks, condition
//!   wait is the scheduler's, on the       variables and barriers are `Host`'s
//!   time it moves
//! ```
//!
//! One type serves both: each call asks whether its thread belongs to a scheduled run. A lock,
//! a condition variable or a barrier is `Host`'s own underneath, so a value made off a run and
//! used on one is still one object.

mod atomic;
mod free;

use core::{fmt, num::NonZeroUsize, ops};
use std::{
    boxed::Box,
    io,
    string::String,
    sync::{Arc, Mutex, PoisonError, Weak, atomic::AtomicU32},
    thread,
};

use worldports::{ForkGuard as _, Forked, Leak, Threads, Timestamp};

pub use self::atomic::{SimAtomic, SimAtomicBool, SimAtomicPtr};
use self::free::{FreeJoinHandle, FreeThreads, Inner};
use crate::{
    Process, SimClock,
    device::Cards,
    os::{SimForkGuard, SimOs},
    sched::{
        core::{Core, Point, Tid, Wait, Woke},
        run::{self, Unwound},
    },
    world::{Home, Inner as World},
};

/// A test's threads: scheduled on a scheduled run's threads, free elsewhere.
#[derive(Clone)]
pub struct SimThreads {
    free: FreeThreads,
    /// The world's cards: a free thread's empty poll and spins step them.
    cards: Arc<Cards>,
    /// The forks of the world's process, for a handle to know the process that made it.
    forks: Arc<AtomicU32>,
    /// The world's clock, which knows whether a library's own thread may call this world.
    clock: SimClock,
    process: Arc<Process>,
    /// The world, where a thread started from one with no home is at home.
    world: Weak<World>,
}

impl fmt::Debug for SimThreads {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimThreads").finish_non_exhaustive()
    }
}

impl SimThreads {
    pub(crate) fn new(os: &SimOs, world: &Weak<World>) -> Self {
        Self {
            free: FreeThreads::new(os),
            cards: Arc::clone(&os.process.machine.cards),
            forks: Arc::clone(&os.process.forks),
            clock: os.process.machine.clock.clone(),
            process: Arc::clone(&os.process),
            world: Weak::clone(world),
        }
    }
    /// Whether the calling thread is a run's, or a library's own that a run is told of.
    fn scheduled(&self) -> bool {
        self.clock.adopt();
        run::scheduled()
    }
}

/// The longest thread name, in bytes: the kernel's.
const NAME_MAX: usize = 15;

/// What a scheduled thread leaves for its joiner.
type Slot<R> = Arc<Mutex<Option<thread::Result<R>>>>;

/// A thread [`SimThreads`] started, to be joined.
pub struct SimJoinHandle<R>(Handle<R>);

enum Handle<R> {
    /// With the process that started it: in a forked child the thread does not exist.
    Free(FreeJoinHandle<R>, SimForkGuard),
    Scheduled {
        thread: Tid,
        name: String,
        slot: Slot<R>,
        /// std's handle, until the thread is joined.
        real: Option<thread::JoinHandle<()>>,
        unparker: <Inner as Threads>::Thread,
    },
}

impl<R> fmt::Debug for SimJoinHandle<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Handle::Free(h, _) => h.fmt(f),
            Handle::Scheduled { name, .. } => f.debug_struct("SimJoinHandle").field("thread", name).finish_non_exhaustive(),
        }
    }
}

impl<R> Leak for SimJoinHandle<R> {
    fn leak(self) {
        match self.0 {
            Handle::Free(h, _) => h.leak(),
            // Dropping std's handle detaches the thread; the run still waits for its end.
            Handle::Scheduled { .. } => {}
        }
    }
}

/// A thread of a test world, to unpark.
#[derive(Clone, Debug)]
pub struct SimThread {
    free: <Inner as Threads>::Thread,
    /// Its place in its scheduled run.
    scheduled: Option<Tid>,
}

/// A mutex of a test world.
pub struct SimMutex<T: Send>(<Inner as Threads>::Mutex<T>);

impl<T: Send> fmt::Debug for SimMutex<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl<T: Send> SimMutex<T> {
    fn addr(&self) -> usize {
        core::ptr::from_ref(self).addr()
    }
}

/// A held [`SimMutex`].
pub struct SimMutexGuard<'a, T: Send + 'a> {
    /// `Host`'s guard: `None` only while the guard drops.
    held: Option<<Inner as Threads>::MutexGuard<'a, T>>,
    mutex: &'a SimMutex<T>,
}

impl<T: Send> ops::Deref for SimMutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        match &self.held {
            Some(held) => held,
            None => unreachable!("a guard holds its lock until it drops"),
        }
    }
}

impl<T: Send> ops::DerefMut for SimMutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        match &mut self.held {
            Some(held) => held,
            None => unreachable!("a guard holds its lock until it drops"),
        }
    }
}

impl<T: Send> Drop for SimMutexGuard<'_, T> {
    fn drop(&mut self) {
        // `None`: handed on already, by a condition variable's wait.
        let Some(held) = self.held.take() else { return };
        let mut held = Some(held);
        let mutex = self.mutex.addr();
        // One step for whoever waits under the scheduler's lock: the lock is free, and it is told.
        run::with_core(|core, me| {
            drop(held.take());
            core.unlock(mutex);
            core.changed(Some(me), false);
        });
    }
}

/// A condition variable of a test world.
#[derive(Debug)]
pub struct SimCondvar(<Inner as Threads>::Condvar);

/// A barrier of a test world.
#[derive(Debug)]
pub struct SimBarrier {
    free: <Inner as Threads>::Barrier,
    n: usize,
}

fn already_joined() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "the thread was already joined")
}

impl SimThreads {
    /// Takes `m` for a scheduled thread: `Host`'s lock, which is free whenever no thread of
    /// the run holds it, and the scheduler is told who holds it.
    fn take<'a, T: Send + 'a>(&self, m: &'a SimMutex<T>) -> Option<SimMutexGuard<'a, T>> {
        let held = run::with_core(|core, me| {
            let held = self.free.lock(&m.0)?;
            core.locked(me, m.addr());
            Some(held)
        })??;
        Some(SimMutexGuard { held: Some(held), mutex: m })
    }
    fn result<R>(slot: &Slot<R>, real: &mut Option<thread::JoinHandle<()>>) -> Option<thread::Result<R>> {
        let said = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
        // Its body has ended and it has given the token on: what is left of it ends alone.
        if let Some(real) = real.take() {
            drop(real.join());
        }
        said
    }
}

impl Threads for SimThreads {
    type JoinHandle<R: Send + 'static> = SimJoinHandle<R>;
    type Thread = SimThread;
    type Atomic<V: worldports::Word> = SimAtomic<V>;
    type AtomicBool = SimAtomicBool;
    type AtomicPtr<T: 'static> = SimAtomicPtr<T>;
    type Mutex<T: Send> = SimMutex<T>;
    type MutexGuard<'a, T: Send + 'a> = SimMutexGuard<'a, T>;
    type Condvar = SimCondvar;
    type Barrier = SimBarrier;

    #[track_caller]
    fn spawn<F, R>(&self, name: &str, f: F) -> io::Result<SimJoinHandle<R>>
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        if self.process.refuses_stranger("threads.spawn") {
            return Err(io::Error::from_raw_os_error(libc::EPERM));
        }
        let home = Home::inherited(&self.process, &self.world);
        let at_home = home.place();
        let f = move || {
            home.settle();
            f()
        };
        if !self.scheduled() {
            return self.free.spawn(name, f).map(|h| SimJoinHandle(Handle::Free(h, SimForkGuard::of(&self.forks))));
        }
        run::point(Point::Plain, "threads.spawn");
        if name.len() > NAME_MAX || name.contains('\0') {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a thread name is at most 15 bytes, with no NUL"));
        }
        let slot: Slot<R> = Arc::new(Mutex::new(None));
        let theirs = Arc::clone(&slot);
        let body = Box::new(move || {
            let ended = std::panic::catch_unwind(core::panic::AssertUnwindSafe(f));
            match ended {
                // The run was stopped: the thread goes on unwinding.
                Err(payload) if payload.is::<Unwound>() => std::panic::resume_unwind(payload),
                ended => *theirs.lock().unwrap_or_else(PoisonError::into_inner) = Some(ended),
            }
        });
        let (thread, real) = run::spawn(name, at_home, body)?;
        run::with_core(|core, me| core.changed(Some(me), false));
        Ok(SimJoinHandle(Handle::Scheduled {
            thread,
            name: String::from(name),
            slot,
            unparker: self.free.current(),
            real: Some(real),
        }))
    }
    fn thread_of<R: Send + 'static>(&self, h: &SimJoinHandle<R>) -> SimThread {
        match &h.0 {
            Handle::Free(h, _) => SimThread {
                free: self.free.thread_of(h),
                scheduled: None,
            },
            Handle::Scheduled { thread, unparker, .. } => SimThread {
                free: unparker.clone(),
                scheduled: Some(*thread),
            },
        }
    }
    fn current(&self) -> SimThread {
        SimThread {
            free: self.free.current(),
            scheduled: run::with_core(|_, me| me),
        }
    }
    #[track_caller]
    fn join<R: Send + 'static>(&self, h: &mut SimJoinHandle<R>) -> io::Result<Option<thread::Result<R>>> {
        match &mut h.0 {
            Handle::Free(_, made) if made.is_forked() => Err(io::Error::other(Forked)),
            Handle::Free(h, _) => self.free.join(h),
            Handle::Scheduled { thread, slot, real, .. } => {
                if real.is_none() {
                    return Err(already_joined());
                }
                let ended = run::look("threads.join", || run::with_core(|core, _| core.has_ended(*thread)).unwrap_or(true).then_some(()));
                Ok(ended.and_then(|()| Self::result(slot, real)))
            }
        }
    }
    #[track_caller]
    fn join_by<R: Send + 'static>(&self, h: &mut SimJoinHandle<R>, deadline: Timestamp) -> io::Result<Option<thread::Result<R>>> {
        match &mut h.0 {
            Handle::Free(_, made) if made.is_forked() => Err(io::Error::other(Forked)),
            Handle::Free(h, _) => self.free.join_by(h, deadline),
            Handle::Scheduled { thread, slot, real, .. } => {
                if real.is_none() {
                    return Err(already_joined());
                }
                run::point(Point::Plain, "threads.join_by");
                let ended = run::with_core(|core, _| core.has_ended(*thread)).unwrap_or(true);
                if !ended && run::block_if(Wait::Join(*thread), self.clock.run_time(deadline), "threads.join_by", |core, _| !core.has_ended(*thread)) == Woke::TimedOut {
                    return Ok(None);
                }
                Ok(Self::result(slot, real))
            }
        }
    }
    #[track_caller]
    fn park_by(&self, deadline: Timestamp) -> Option<()> {
        if !self.scheduled() {
            return self.free.park_by(deadline);
        }
        run::point(Point::Plain, "threads.park_by");
        if run::with_core(|core, me| core.take_token(me)) == Some(true) {
            return Some(());
        }
        (run::block_if(Wait::Park, self.clock.run_time(deadline), "threads.park_by", |core, me| !core.take_token(me)) == Woke::Granted).then_some(())
    }
    #[track_caller]
    fn unpark(&self, t: &SimThread) {
        match t.scheduled {
            Some(thread) if self.scheduled() => {
                run::point(Point::Plain, "threads.unpark");
                run::with_core(|core, me| {
                    core.unpark(thread);
                    core.changed(Some(me), false);
                });
            }
            _ => self.free.unpark(&t.free),
        }
    }
    #[track_caller]
    fn yield_now(&self) {
        if self.scheduled() {
            run::point(Point::Spin, "threads.yield_now");
        } else {
            self.cards.spin();
            self.free.yield_now();
        }
    }
    fn spin_hint(&self) {
        if self.scheduled() {
            run::point(Point::Spin, "threads.spin_hint");
        } else {
            self.cards.spin();
            self.free.spin_hint();
        }
    }
    fn idle_hint(&self) {
        if self.scheduled() {
            run::point(Point::Spin, "threads.idle_hint");
        } else {
            self.cards.idle();
            self.free.idle_hint();
        }
    }
    fn mutex<T: Send>(&self, value: T) -> SimMutex<T> {
        SimMutex(self.free.mutex(value))
    }
    #[track_caller]
    fn lock<'a, T: Send + 'a>(&self, m: &'a SimMutex<T>) -> Option<SimMutexGuard<'a, T>> {
        if !self.scheduled() {
            return self.free.lock(&m.0).map(|held| SimMutexGuard { held: Some(held), mutex: m });
        }
        run::look("threads.lock", || self.take(m))
    }
    #[track_caller]
    fn lock_by<'a, T: Send + 'a>(&self, m: &'a SimMutex<T>, deadline: Timestamp) -> Option<SimMutexGuard<'a, T>> {
        if !self.scheduled() {
            return self.free.lock_by(&m.0, deadline).map(|held| SimMutexGuard { held: Some(held), mutex: m });
        }
        run::point(Point::Plain, "threads.lock_by");
        loop {
            if let Some(guard) = self.take(m) {
                return Some(guard);
            }
            if run::block_if(Wait::Lock(m.addr()), self.clock.run_time(deadline), "threads.lock_by", |core, _| core.is_locked(m.addr())) == Woke::TimedOut {
                // A lock freed as the wait timed out is taken.
                return self.take(m);
            }
        }
    }
    fn condvar(&self) -> SimCondvar {
        SimCondvar(self.free.condvar())
    }
    #[track_caller]
    fn condvar_wait_by<'a, T: Send + 'a>(&self, cv: &SimCondvar, mut guard: SimMutexGuard<'a, T>, deadline: Timestamp) -> Option<SimMutexGuard<'a, T>> {
        let mutex = guard.mutex;
        if !self.scheduled() {
            let held = guard.held.take()?;
            // The guard holds nothing now: its drop tells no scheduler, off a run.
            drop(guard);
            return self.free.condvar_wait_by(&cv.0, held, deadline).map(|held| SimMutexGuard { held: Some(held), mutex });
        }
        run::point(Point::Plain, "threads.condvar_wait_by");
        let woke = run::block_if(Wait::Condvar(core::ptr::from_ref(cv).addr()), self.clock.run_time(deadline), "threads.condvar_wait_by", |core, me| {
            drop(guard.held.take());
            core.unlock(mutex.addr());
            core.changed(Some(me), false);
            true
        });
        drop(guard);
        if woke == Woke::TimedOut {
            return None;
        }
        self.lock_by(mutex, deadline)
    }
    #[track_caller]
    fn condvar_notify_one(&self, cv: &SimCondvar) {
        if !self.scheduled() {
            return self.free.condvar_notify_one(&cv.0);
        }
        run::point(Point::Plain, "threads.condvar_notify_one");
        run::with_core(|core, me| {
            core.notify(core::ptr::from_ref(cv).addr(), false);
            core.changed(Some(me), false);
        });
    }
    #[track_caller]
    fn condvar_notify_all(&self, cv: &SimCondvar) {
        if !self.scheduled() {
            return self.free.condvar_notify_all(&cv.0);
        }
        run::point(Point::Plain, "threads.condvar_notify_all");
        run::with_core(|core, me| {
            core.notify(core::ptr::from_ref(cv).addr(), true);
            core.changed(Some(me), false);
        });
    }
    fn barrier(&self, n: NonZeroUsize) -> SimBarrier {
        SimBarrier {
            free: self.free.barrier(n),
            n: n.get(),
        }
    }
    #[track_caller]
    fn barrier_wait_by(&self, b: &SimBarrier, deadline: Timestamp) -> Option<bool> {
        if !self.scheduled() {
            return self.free.barrier_wait_by(&b.free, deadline);
        }
        run::point(Point::Plain, "threads.barrier_wait_by");
        let barrier = core::ptr::from_ref(b).addr();
        let mut last = false;
        let arrives = |core: &mut Core, me: Tid| {
            last = core.arrive(barrier, b.n);
            if last {
                core.changed(Some(me), false);
            }
            !last
        };
        let woke = run::block_if(Wait::Barrier(barrier), self.clock.run_time(deadline), "threads.barrier_wait_by", arrives);
        (woke == Woke::Granted).then_some(last)
    }
}
