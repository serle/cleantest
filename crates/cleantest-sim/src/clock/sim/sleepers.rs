//! What waits on a `SimClock`: a thread in `sleep_by` or a join, a thread started through
//! the clock, and an async sleep.

use crate::sched::{
    core::{Point, Wait},
    run,
    signal::{Signal, Wanted},
};
use core::{fmt, pin::Pin};
use std::{
    boxed::Box,
    format, panic,
    string::String,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    thread,
};

use worldports::{Clock, Timestamp};

use super::SimClock;
pub(crate) use super::timeline::Joined;
use super::timeline::{HOOK, Hook, Kind, RANK, Shared, Timer, thread_label};
use crate::clock::machine;

impl SimClock {
    /// For [`ClockJoin::join`]: waits until the thread has finished. A counted joiner is
    /// parked while it waits (the exit counts it running again). Inside a sync scenario
    /// step whose clock this is, a join of a thread parked on the clock goes in flight: the
    /// runner's hook drives the script until the thread finishes. A join nothing ends waits.
    ///
    /// With a deadline, the wait also ends once the clock has reached it, the thread still
    /// running: the answer is whether the thread has finished.
    pub(crate) fn join_wait(&self, st: &Joined, name: &str, deadline: Option<Timestamp>) -> bool {
        let mut tl = self.lock();
        let counted = self.me() == Some(true);
        let mut parked = false;
        while !st.done.load(Ordering::Acquire) {
            if deadline.is_some_and(|d| tl.now >= d) {
                if parked {
                    // Still waiting at the deadline: the joiner runs again, and the exit will
                    // find no joiner to count.
                    st.joiner.store(false, Ordering::Release);
                    tl.running += 1;
                    self.set_me(true);
                }
                return false;
            }
            if !parked && !tl.advancing && self.others_running(&tl) == 0 {
                let hook = HOOK.with(|h| {
                    let mut h = h.borrow_mut();
                    match &*h {
                        Some((w, _)) if w.as_ptr() == Arc::as_ptr(&self.0) => h.take(),
                        _ => None,
                    }
                });
                if let Some((w, mut f)) = hook {
                    drop(tl);
                    struct Back(Option<(Weak<Shared>, Hook)>);
                    impl Drop for Back {
                        fn drop(&mut self) {
                            let b = self.0.take();
                            HOOK.with(|h| *h.borrow_mut() = b);
                        }
                    }
                    let mut back = Back(None);
                    f(&format!("joins thread {name}, which waits on the clock"), &st.done);
                    back.0 = Some((w, f));
                    drop(back);
                    tl = self.lock();
                    continue;
                }
            }
            if counted && !parked {
                // Parked on the join: an advance does not wait for this thread.
                tl.running -= 1;
                self.set_me(false);
                st.joiner.store(true, Ordering::Release);
                parked = true;
                self.0.cv.notify_all();
            }
            tl = self.wait(tl);
        }
        if parked {
            // The exit counted this thread running again.
            self.set_me(true);
        }
        true
    }
    /// Parks a thread the clock counts until `signal` is up: an `advance` does not wait for it
    /// meanwhile, and waits for it from the moment it is raised.
    pub(crate) fn idle(&self, signal: &Signal) -> Wanted {
        let mut tl = self.lock();
        loop {
            if let Some(wanted) = signal.take() {
                return wanted;
            }
            tl.running -= 1;
            self.set_me(false);
            signal.parked.store(true, Ordering::Release);
            self.0.cv.notify_all();
            while signal.parked.load(Ordering::Acquire) {
                tl = self.wait(tl);
            }
            self.set_me(true);
        }
    }
    /// Sets a flag of `signal` and counts the thread parked on it, if one is, running again.
    pub(crate) fn raise(&self, signal: &Signal, set: impl FnOnce(&Signal)) {
        let mut tl = self.lock();
        set(signal);
        if signal.parked.swap(false, Ordering::AcqRel) {
            tl.running += 1;
        }
        drop(tl);
        self.0.cv.notify_all();
    }
    /// Counts a thread about to start, so an `advance` waits for it to park on the clock or
    /// finish: the thread runs its body through [`Counted::run`].
    pub(crate) fn count_thread(&self) -> Counted {
        let rank = {
            let mut tl = self.lock();
            tl.running += 1;
            tl.spawned += 1;
            tl.spawned
        };
        Counted {
            clock: self.clone(),
            rank,
            done: Arc::new(Joined::default()),
        }
    }
}

/// A thread the clock counts from before it runs.
pub(crate) struct Counted {
    clock: SimClock,
    rank: u64,
    done: Arc<Joined>,
}

impl Counted {
    /// What the thread's joiner waits on.
    pub(crate) fn joined(&self) -> Arc<Joined> {
        Arc::clone(&self.done)
    }
    /// The thread's name in a message: its own, else its rank among the clock's threads.
    pub(crate) fn label(&self, name: Option<&str>) -> String {
        thread_label(name, self.rank)
    }
    /// The thread was never started: it stops counting.
    pub(crate) fn abandon(self) {
        let mut tl = self.clock.lock();
        tl.running -= 1;
        self.done.done.store(true, Ordering::Release);
        drop(tl);
        self.clock.0.cv.notify_all();
    }
    /// Runs the thread's body, on the thread itself: counted running until it parks on the
    /// clock or the body ends, when a joiner parked on it runs again.
    pub(crate) fn run<T>(self, f: impl FnOnce() -> T) -> T {
        RANK.set(self.rank);
        self.clock.set_me(true);
        struct Exit(SimClock, Arc<Joined>);
        impl Drop for Exit {
            fn drop(&mut self) {
                let running = self.0.me() == Some(true);
                self.0.forget_me();
                let mut tl = self.0.lock();
                if running {
                    tl.running -= 1;
                }
                // A counted joiner parked on this thread runs again.
                if self.1.joiner.swap(false, Ordering::AcqRel) {
                    tl.running += 1;
                }
                self.1.done.store(true, Ordering::Release);
                drop(tl);
                self.0.0.cv.notify_all();
            }
        }
        let _exit = Exit(self.clock, self.done);
        f()
    }
}

/// A thread started with [`SimClock::spawn`], to be joined: the joiner parks on the clock until
/// the thread has finished, so an `advance` does not wait for it.
#[must_use = "join it, or a panic in the thread is never seen"]
pub struct ClockJoin<T> {
    join: Box<dyn FnOnce() -> thread::Result<T> + Send>,
}

impl<T> ClockJoin<T> {
    /// Waits for the thread to finish and returns its value.
    ///
    /// # Panics
    ///
    /// Resumes the thread's panic when the thread panicked.
    pub fn join(self) -> T {
        match (self.join)() {
            Ok(value) => value,
            Err(payload) => panic::resume_unwind(payload),
        }
    }
}

impl<T> fmt::Debug for ClockJoin<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClockJoin").finish_non_exhaustive()
    }
}

impl SimClock {
    /// Starts a thread the clock counts from before it runs, so an `advance` waits for it to
    /// park on the clock or finish.
    pub fn spawn<T: Send + 'static>(&self, f: impl FnOnce() -> T + Send + 'static) -> ClockJoin<T> {
        let counted = self.count_thread();
        let done = counted.joined();
        let unnamed = counted.label(None);
        let h = thread::spawn(move || counted.run(f));
        let c = self.clone();
        // The joiner parks on the clock until the thread has finished, then joins it.
        ClockJoin {
            join: Box::new(move || {
                let label = h.thread().name().map_or(unnamed, |n| format!("`{n}`"));
                c.join_wait(&done, &label, None);
                h.join()
            }),
        }
    }
}

impl Clock for SimClock {
    fn now(&self) -> Timestamp {
        self.adopt();
        // On a scheduled run's thread, a scheduling point and a look at the clock.
        run::point(Point::ClockRead, "clock.now");
        self.lock().now
    }
    /// The world's `CLOCK_MONOTONIC` is this clock: what reads it reads `now`.
    fn at_monotonic(&self, nanos: u64) -> Option<Timestamp> {
        Some(Timestamp::from_nanos(if self.is_machine() { machine::of_monotonic(nanos) } else { nanos }))
    }
    fn sleep_by_async(&self, t: Timestamp) -> impl Future<Output = ()> + Send + use<> {
        SimSleep {
            clock: self.clone(),
            at: t,
            fired: None,
        }
    }
    fn sleep_by(&self, t: Timestamp) {
        self.adopt();
        if run::scheduled() {
            // The scheduler's wait: time moves to the deadline when nothing else can run.
            run::block(Wait::Sleep, self.run_time(t), "clock.sleep_by");
            return;
        }
        if self.is_machine() {
            // Off any run: the machine's time passes by itself.
            thread::sleep(t.saturating_since(self.now_unobserved()));
            return;
        }
        // The scenario runner's thread, in a sync step: drive the script from here.
        let hook = HOOK.with(|h| {
            let mut h = h.borrow_mut();
            match &*h {
                Some((w, _)) if w.as_ptr() == Arc::as_ptr(&self.0) => h.take(),
                _ => None,
            }
        });
        if let Some((w, mut f)) = hook {
            let fired = {
                let mut tl = self.lock();
                if tl.now >= t {
                    drop(tl);
                    HOOK.with(|h| *h.borrow_mut() = Some((w, f)));
                    return;
                }
                let fired = Arc::new(AtomicBool::new(false));
                tl.seq += 1;
                let seq = tl.seq;
                tl.timers.push(Timer {
                    at: t,
                    rank: RANK.get(),
                    seq,
                    kind: Kind::Hooked(self.step()),
                    fired: fired.clone(),
                });
                fired
            };
            struct Back(Option<(Weak<Shared>, Hook)>);
            impl Drop for Back {
                fn drop(&mut self) {
                    let b = self.0.take();
                    HOOK.with(|h| *h.borrow_mut() = b);
                }
            }
            let mut back = Back(None);
            f(&format!("waits on the clock until {t}"), &fired);
            back.0 = Some((w, f));
            return;
        }
        let mut tl = self.lock();
        if tl.now >= t {
            return;
        }
        if let Some(why) = &self.0.unadvanced
            && thread::current().id() == self.0.driver
            && !self.is_owned()
        {
            drop(tl);
            panic!("{why}");
        }
        match self.me() {
            None => {
                // Counted from its first wait: it is running until it parks just below.
                tl.running += 1;
                self.set_me(true);
            }
            Some(false) => unreachable!("a parked thread does not run"),
            Some(true) => {}
        }
        let fired = Arc::new(AtomicBool::new(false));
        tl.seq += 1;
        let seq = tl.seq;
        tl.timers.push(Timer {
            at: t,
            rank: RANK.get(),
            seq,
            kind: Kind::Thread,
            fired: fired.clone(),
        });
        tl.running -= 1;
        self.set_me(false);
        self.0.cv.notify_all();
        while !fired.load(Ordering::Acquire) {
            tl = self.wait(tl);
        }
        // `fire_next` counted it running again.
        self.set_me(true);
    }
}

struct SimSleep {
    clock: SimClock,
    at: Timestamp,
    fired: Option<Arc<AtomicBool>>,
}

impl Future for SimSleep {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if let Some(f) = &self.fired {
            if f.load(Ordering::Acquire) {
                return Poll::Ready(());
            }
            // Re-polled before firing: refresh the waker (and the step, when polled inside one).
            let step = self.clock.step();
            let mut tl = self.clock.lock();
            if let Some(t) = tl.timers.iter_mut().find(|t| Arc::ptr_eq(&t.fired, f)) {
                let keep = match &t.kind {
                    Kind::Task(_, s) if step == 0 => *s,
                    _ => step,
                };
                t.kind = Kind::Task(Some(cx.waker().clone()), keep);
            }
            return Poll::Pending;
        }
        let mut tl = self.clock.lock();
        if tl.now >= self.at {
            return Poll::Ready(());
        }
        let fired = Arc::new(AtomicBool::new(false));
        tl.seq += 1;
        let seq = tl.seq;
        let at = self.at;
        let step = self.clock.step();
        tl.timers.push(Timer {
            at,
            rank: u64::MAX,
            seq,
            kind: Kind::Task(Some(cx.waker().clone()), step),
            fired: fired.clone(),
        });
        drop(tl);
        self.fired = Some(fired);
        Poll::Pending
    }
}

impl Drop for SimSleep {
    fn drop(&mut self) {
        if let Some(f) = &self.fired {
            self.clock.lock().timers.retain(|t| !Arc::ptr_eq(&t.fired, f));
        }
    }
}
