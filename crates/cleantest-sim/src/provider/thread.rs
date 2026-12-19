//! A thread of a simulated library's own: it sleeps until it is woken, runs its step once, and
//! sleeps again.
//!
//! ```text
//!  fake: thread.wake() ──┐
//!  card: out.wake(&t) ───┴──▶ [ asleep ] ─▶ step(&e) ─▶ [ asleep ] ─▶ ..
//!                                  │ stop, the world's end, a step that panicked
//!                                  ▼
//!                                ended
//! ```
//!
//! In a scheduled run it is a thread of the run, which its end does not wait for while it
//! sleeps; elsewhere a real thread the world's clock counts. Neither ends between a step's
//! start and its end, when the program's code may be on its stack.

use core::{fmt, panic::Location};
use std::{
    borrow::ToOwned,
    boxed::Box,
    format,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    process,
    string::String,
    sync::{Arc, Condvar, Mutex, PoisonError, Weak},
};

use worldports::Threads as _;

use super::{
    answer::ends,
    frames::{self, WorldRef},
    handle::Provider,
};
use crate::{
    SimClock, SimThreads,
    journal::Journal,
    sched::{
        run::{self, Unwound},
        signal::{Signal, Wanted},
    },
    scheduled::STALL_AFTER,
    world::Inner,
};

/// What a library's thread runs at each wake.
type Step = Box<dyn FnMut(&Provider<'_>) + Send>;

/// A thread of a simulated library's own ([`Provider::spawn`]).
///
/// A clone is the same thread, and a drop does nothing: the thread lives until
/// [`stop`](Self::stop) or the world's end. In the child of a fork it is a handle on nothing.
#[derive(Clone)]
pub struct LibraryThread(Arc<Shared>);

struct Shared {
    name: String,
    file: &'static str,
    /// The process it runs in: a fork's child has the handle and not the thread.
    process: u32,
    /// Where it sleeps when no scheduler runs it.
    clock: Option<SimClock>,
    signal: Arc<Signal>,
    /// Whether it has ended, told by `ended`.
    gone: Mutex<bool>,
    ended: Condvar,
}

impl fmt::Debug for LibraryThread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LibraryThread").field("library", &self.0.file).field("thread", &self.0.name).finish_non_exhaustive()
    }
}

impl LibraryThread {
    /// Makes the thread run its step once more. Wakes that come before a step starts are one
    /// step; one that comes while it runs is kept. Nothing after `stop` or the world's end.
    pub fn wake(&self) {
        if self.is_here() && !self.0.signal.is_over() {
            self.raise(Signal::wake);
        }
    }
    /// Starts no step from now on. It does not wait for one that is running.
    pub fn stop(&self) {
        if self.is_here() {
            self.raise(Signal::stop);
        }
    }
    fn is_here(&self) -> bool {
        self.0.process == process::id()
    }
    fn raise(&self, set: impl FnOnce(&Signal)) {
        match &self.0.clock {
            Some(clock) => clock.raise(&self.0.signal, set),
            None => {
                set(&self.0.signal);
                run::nudge();
            }
        }
    }

    /// Starts the thread `name` of `file` in `world`.
    ///
    /// # Panics
    ///
    /// When the machine starts no thread, or `name` is no thread's name.
    pub(super) fn start(world: &WorldRef, threads: &SimThreads, file: &'static str, name: &str, step: Step) -> Self {
        let scheduled = run::scheduled();
        let this = Self(Arc::new(Shared {
            name: name.to_owned(),
            file,
            process: process::id(),
            clock: (!scheduled).then(|| world.process.machine.clock.clone()),
            signal: Arc::default(),
            gone: Mutex::new(false),
            ended: Condvar::new(),
        }));
        if world.process.journal.is_closed() {
            this.0.signal.end();
            return this;
        }
        world.process.library.keep_thread(this.clone());
        let (me, journal, world) = (this.clone(), world.process.journal.clone(), Arc::downgrade(world));
        if let Err(e) = threads.spawn(name, move || me.run(&world, &journal, step)) {
            this.0.leave();
            panic!("{file}: its thread `{name}` could not be started: {e}");
        }
        this
    }

    /// The thread's body.
    fn run(&self, world: &Weak<Inner>, journal: &Journal, mut step: Step) {
        struct Leave<'a>(&'a Shared);
        impl Drop for Leave<'_> {
            fn drop(&mut self) {
                self.0.leave();
            }
        }
        let s = &*self.0;
        let _leave = Leave(s);
        loop {
            let wanted = match &s.clock {
                Some(clock) => clock.idle(&s.signal),
                None => run::idle(&s.signal, "its library's next wake"),
            };
            match wanted {
                Wanted::Woken => {}
                Wanted::Ended { woken: true } => {
                    journal.record_text("library", "thread", format!("`{}` of {} was woken, and the world ended before its step", s.name, s.file));
                    return;
                }
                Wanted::Ended { woken: false } | Wanted::Stopped => return,
            }
            let Some(world) = world.upgrade() else { return };
            let ran = catch_unwind(AssertUnwindSafe(|| frames::own(&world, s.file, || step(&Provider::new(&world, s.file)))));
            match ran {
                Ok(()) => {}
                Err(payload) if payload.is::<Unwound>() => resume_unwind(payload),
                Err(payload) => {
                    let why = format!("{}: its thread `{}` panicked in a step: {}", s.file, s.name, cleantest_process::panic_text(&*payload));
                    let _ = journal.decline("library", s.file.to_owned(), why, Location::caller());
                    return;
                }
            }
        }
    }

    /// Tells the thread that its world has ended.
    pub(super) fn end(&self) {
        self.raise(Signal::end);
    }
    /// Waits until the thread has ended. One that is still inside a step after [`STALL_AFTER`]
    /// ends the process: the program's code it runs may use what the test owned.
    ///
    /// A thread of a scheduled run was waited for by the run's own end.
    pub(super) fn wait(&self) {
        if self.0.clock.is_none() {
            return;
        }
        let gone = self.0.gone.lock().unwrap_or_else(PoisonError::into_inner);
        let (gone, _) = self.0.ended.wait_timeout_while(gone, STALL_AFTER, |gone| !*gone).unwrap_or_else(PoisonError::into_inner);
        if !*gone {
            ends(&format!(
                "{}: its thread `{}` was still inside a step {} s after its world ended; what it runs may use what the test owned, so the process ends",
                self.0.file,
                self.0.name,
                STALL_AFTER.as_secs()
            ));
        }
    }
}

impl Shared {
    fn leave(&self) {
        self.signal.stop();
        *self.gone.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.ended.notify_all();
    }
}
