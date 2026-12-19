//! One scheduled run's threads: real threads that pass one token between them through their
//! gates, with the scheduler's state behind one lock only the token's holder takes.
//!
//! ```text
//!   holder: point ─► Core says "thread 3 next" ─► post gate[3] ─► pass own gate (waits)
//!   thread 3:        passes its gate ─► runs until its next point, block or end
//!   a stop:          every gate is posted; each thread unwinds, one at a time
//! ```
//!
//! A run's end in a run process is the process's exit, so nothing unwinds there; a run inside
//! a test's own process ends by unwinding every thread from the point it stands at.

mod death;
mod held;
mod own_time;
mod real;
mod watch;

use core::{any::Any, cell::RefCell, mem, panic::AssertUnwindSafe, sync::atomic::AtomicBool, sync::atomic::Ordering, time::Duration};
use std::{
    boxed::Box,
    io, panic,
    string::String,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread, thread_local,
    time::Instant,
    vec,
    vec::Vec,
};

use cleantest_process::gate::Gate;
use worldports::{CellId, Scheduler, Timestamp, set_scheduler};

pub(crate) use self::death::{doom, kill_process, leave, now_several};
pub(crate) use self::real::{Entered, adopt, go_in, go_out, going_real, outside, stranger_changed};
pub(crate) use self::watch::await_change;
use self::{death::Several, held::Held, own_time::Suspect};
use super::{
    core::{Config, Core, Events, Next, Point, Stalled, Stop, Tid, Wait, Woke},
    signal::{Signal, Wanted},
    timing::Call,
};
use crate::{clock::RunTime, provider::in_library, sched::place::Home};

/// One run, as its threads share it.
pub(crate) struct Shared {
    core: Mutex<Core>,
    gates: Mutex<Vec<Arc<Gate>>>,
    /// Each thread's number in the kernel.
    kernel_ids: Mutex<Vec<(Tid, i32)>>,
    /// The run is stopped: no thread runs program code from here.
    over: AtomicBool,
    /// The run's own thread stands in a C function, which nothing can unwind.
    stuck: AtomicBool,
    /// Held by the one thread that unwinds.
    unwinding: Mutex<()>,
    /// Time is the machine's: the token may be free, and deadlines are real.
    real: bool,
    /// What the run's caller waits at between two looks: posted when the token is free while a
    /// part may have an event to come.
    alarm: Gate,
    /// The run's own thread has returned, and is about to end.
    returned: AtomicBool,
    /// The test whose sweep the run is one of, as a failure names it.
    swept: Option<String>,
    several: Several,
}

/// The payload a stopped run unwinds its threads with.
pub(crate) struct Unwound;

/// A thread's place in its run, kept in a thread-local made before the thread's body runs:
/// so it is destroyed after every thread-local the body made, and the thread's end, which is
/// its drop, comes after their destructors. A destructor's world calls are the thread's.
struct Ctx {
    /// This thread holds [`Shared::unwinding`]. Declared first: it is dropped before the
    /// `Arc` whose lock it borrows.
    unwinds: Option<MutexGuard<'static, ()>>,
    shared: Arc<Shared>,
    me: Tid,
    /// A library's own thread: the run did not start it and never picks it.
    guest: bool,
}

impl Drop for Ctx {
    fn drop(&mut self) {
        set_scheduler(None);
        if self.guest {
            self.shared.core().guest_gone(self.me);
        } else if !self.shared.over.load(Ordering::Acquire) {
            let next = self.shared.core().end(self.me);
            match next {
                Next::Run(t) => self.shared.gate(t).post(),
                Next::Idle => self.shared.idled(),
                Next::Stop => self.shared.stop(),
            }
        }
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Ctx>> = const { RefCell::new(None) };
    /// The scheduler is firing a part's events on this thread, with its state locked.
    static FIRING: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// Runs `f`, a part's event, from inside the scheduler: a [`nudge`] in it is the scheduler's own
/// look after the events, not one of its own.
pub(crate) fn firing<T>(f: impl FnOnce() -> T) -> T {
    struct Back(bool);
    impl Drop for Back {
        fn drop(&mut self) {
            FIRING.with(|c| c.set(self.0));
        }
    }
    let _back = Back(FIRING.with(|c| c.replace(true)));
    f()
}

/// Tells the scheduler that something a wait looks at changed outside a part's call (a task
/// woken by a world thread): every thread in a part's wait looks again. Nothing off a run.
pub(crate) fn nudge() {
    if FIRING.with(core::cell::Cell::get) {
        return;
    }
    with_core(|core, me| core.recheck(core.reach(me)));
}

/// The calling thread's run and its place in it; `None` on a thread no run started.
fn here() -> Option<(Arc<Shared>, Tid)> {
    CURRENT.with(|c| c.borrow().as_ref().map(|ctx| (Arc::clone(&ctx.shared), ctx.me)))
}

/// Whether the calling thread is a library's own, told to a run on the machine's clock.
fn guest() -> bool {
    CURRENT.with(|c| c.borrow().as_ref().is_some_and(|ctx| ctx.guest))
}

/// Whether the calling thread is a thread of a run on simulated time.
pub(crate) fn simulated() -> bool {
    CURRENT.with(|c| c.borrow().as_ref().is_some_and(|ctx| !ctx.shared.real))
}

/// Whether the calling thread is a thread of a scheduled run, or makes calls of one's world.
pub(crate) fn scheduled() -> bool {
    CURRENT.with(|c| c.borrow().is_some())
}

/// The test whose sweep the calling thread's run is one of: `None` off a run, and on a run no
/// sweep made.
pub(crate) fn swept() -> Option<String> {
    CURRENT.with(|c| c.borrow().as_ref()?.shared.swept.clone())
}

/// Whether the calling thread is a run's own, the one that runs its body.
pub(crate) fn in_steps() -> bool {
    CURRENT.with(|c| c.borrow().as_ref().is_some_and(|ctx| ctx.me == 0 && !ctx.guest))
}

impl Shared {
    fn core(&self) -> Held<'_> {
        Held::new(self.core.lock().unwrap_or_else(PoisonError::into_inner))
    }
    fn gate(&self, t: Tid) -> Arc<Gate> {
        Arc::clone(&self.gates.lock().unwrap_or_else(PoisonError::into_inner)[t])
    }
    /// Gives the token to whoever is next, and waits for it to come back: on the machine's clock
    /// until `deadline` at most, when the thread asks for it itself.
    fn hand(self: &Arc<Self>, me: Tid, next: Next, deadline: u64) {
        match next {
            Next::Run(t) if t == me => {}
            Next::Run(t) => {
                self.gate(t).post();
                self.turn(me, deadline);
            }
            Next::Idle => {
                self.idled();
                self.turn(me, deadline);
            }
            Next::Stop => {
                self.stop();
                self.unwind();
            }
        }
    }
    /// Stops the run: every thread is let through its gate, to unwind.
    fn stop(&self) {
        self.over.store(true, Ordering::Release);
        for gate in self.gates.lock().unwrap_or_else(PoisonError::into_inner).iter() {
            gate.post();
        }
    }
    /// Whether the run's own thread has ended, or never will.
    fn main_is_gone<T>(&self, main: &thread::JoinHandle<T>) -> bool {
        main.is_finished() || self.stuck.load(Ordering::Acquire)
    }
    /// Keeps the calling thread for the rest of the process: the run is over, and it stands in a
    /// library's function, whose C frames cannot unwind.
    fn stay(&self) -> ! {
        if here().is_some_and(|(_, me)| me == 0) {
            self.stuck.store(true, Ordering::Release);
        }
        loop {
            thread::park();
        }
    }
    /// The run is over: the calling thread takes its turn to unwind, and unwinds, unless it
    /// already is (then it goes on, alone, through its destructors).
    fn unwind(self: &Arc<Self>) {
        if guest() {
            // A library's own thread outlives the run: it goes on, and its calls are late ones.
            return;
        }
        let held = CURRENT.with(|c| c.borrow().as_ref().is_some_and(|ctx| ctx.unwinds.is_some()));
        if !held && !thread::panicking() && in_library() {
            self.stay();
        }
        if !held {
            let guard = self.unwinding.lock().unwrap_or_else(PoisonError::into_inner);
            // SAFETY: the guard borrows `self.unwinding`, which lives as long as the `Arc` the
            // same thread-local's `Ctx` keeps beside it; `unwinds` is `Ctx`'s first field, so the
            // guard is dropped before that `Arc` when the context is.
            let guard = unsafe { mem::transmute::<MutexGuard<'_, ()>, MutexGuard<'static, ()>>(guard) };
            CURRENT.with(|c| {
                if let Some(ctx) = c.borrow_mut().as_mut() {
                    ctx.unwinds = Some(guard);
                }
            });
        }
        if !thread::panicking() && !held {
            panic::resume_unwind(Box::new(Unwound));
        }
    }
}

/// Whether the run of the calling thread is over; `None` off a run.
pub(crate) fn over() -> Option<bool> {
    CURRENT.with(|c| c.borrow().as_ref().map(|ctx| ctx.shared.over.load(Ordering::Acquire)))
}

/// A scheduling point of the calling thread, in `call`. Off a run it is nothing.
pub(crate) fn point(point: Point, call: &str) {
    let Some((shared, me)) = here() else { return };
    if shared.over.load(Ordering::Acquire) {
        shared.unwind();
        return;
    }
    if guest() {
        shared.guest_call(me, call);
        return;
    }
    let next = {
        let mut core = shared.core();
        core.enter(me, call);
        if let Some(act) = core.due(me) {
            drop(core);
            act();
            core = shared.core();
        }
        core.point(me, point)
    };
    shared.hand(me, next, u64::MAX);
}

/// A call of a part, named `entry`: a scheduling point, a call the timing rule tells from the
/// thread's others by its name, and a reason for every thread in a part's wait to look again.
pub(crate) fn part_call(entry: &str) {
    if !scheduled() {
        return;
    }
    let kind = u32::try_from(super::schedule::digest(entry.as_bytes()) & 0xffff_ffff).unwrap_or(0);
    point(Point::Call(Call { kind, object: 0 }), entry);
    with_core(|core, me| core.recheck(core.reach(me)));
}

/// Joins a part to the calling thread's run: its events are the run's. Its clock stands at `now`,
/// and follows the run's time from here. `false` off a run.
pub(crate) fn attach(events: Box<dyn Events>, now: RunTime) -> bool {
    with_core(|core, _| core.add_events(events, now.as_nanos())).is_some()
}

/// A spin towards `deadline` by the calling thread: a spin point, with the deadline an event
/// while the thread spins. `None` ends the spin.
pub(crate) fn spin(deadline: Option<RunTime>, call: &str) {
    with_core(|core, me| core.spinning(me, deadline.map(RunTime::as_nanos)));
    if deadline.is_some() {
        point(Point::Spin, call);
    }
}

/// A look: a scheduling point, then `look`; an answer of `None` is "nothing yet", a spin
/// point. Off a run it is `look` alone.
pub(crate) fn look<T>(call: &str, look: impl FnOnce() -> Option<T>) -> Option<T> {
    point(Point::Plain, call);
    let found = look();
    if found.is_none() {
        with_core(|core, me| core.nothing_yet(me));
    }
    found
}

/// A call named `call` answered that there is nothing yet: a scheduling point and a spin point,
/// as a [`look`] that found nothing is. Nothing off a run.
pub(crate) fn nothing_yet(call: &str) {
    let _: Option<()> = look(call, || None);
}

/// The answer of a call that is a scheduling point of its own already: `None` is "nothing yet",
/// a spin point.
pub(crate) fn answered<T>(answer: io::Result<Option<T>>) -> io::Result<Option<T>> {
    if matches!(answer, Ok(None)) {
        nothing_yet_here();
    }
    answer
}

/// The call being made, which is a scheduling point already, found nothing yet.
pub(crate) fn nothing_yet_here() {
    with_core(|core, me| core.nothing_yet(me));
}

/// The caller is about to be told something that depends on the time, by `call` and not by a read of
/// its world's clock: to the rule of time that is a read of the clock too.
pub(crate) fn tells_time(call: &str) {
    point(Point::ClockRead, call);
}

/// Runs `f` on the scheduler's state with the token held, with no scheduling point; `None` off
/// a run.
pub(crate) fn with_core<T>(f: impl FnOnce(&mut Core, Tid) -> T) -> Option<T> {
    let (shared, me) = here()?;
    let mut core = shared.core();
    let answer = f(&mut core, me);
    // A library's own thread may have made a thread runnable while the token was free.
    if shared.real && guest() {
        shared.pass_on(core);
    }
    Some(answer)
}

/// Blocks the calling thread in `wait` until `deadline`, and returns how the wait ended.
///
/// # Panics
///
/// On a thread no run started: the scheduler cannot wake a thread it does not know.
pub(crate) fn block(wait: Wait, deadline: RunTime, call: &str) -> Woke {
    block_if(wait, deadline, call, |_, _| true)
}

/// As [`block`], if `still` says, under the scheduler's lock, that there is something to wait
/// for: [`Woke::Granted`] at once when it does not.
///
/// What the caller saw before may have changed since, where a library's own thread runs beside
/// the token's holder. What the wait lets go of (a condition variable's mutex) it lets go of in
/// `still`, so no notify falls between.
pub(crate) fn block_if(wait: Wait, deadline: RunTime, call: &str, still: impl FnOnce(&mut Core, Tid) -> bool) -> Woke {
    let deadline = deadline.as_nanos();
    let Some((shared, me)) = here() else {
        panic!("{call}: a wait in a scheduled world from a thread the world did not start")
    };
    if shared.over.load(Ordering::Acquire) {
        shared.unwind();
        if guest() {
            return real::outwait(deadline);
        }
        real::late(&shared, deadline);
        return Woke::TimedOut;
    }
    let next = {
        let mut core = shared.core();
        core.enter(me, call);
        if !still(&mut core, me) {
            return Woke::Granted;
        }
        if deadline <= core.now() && wait != Wait::Advance {
            // A wait whose deadline has come answers at once, and is a look that found
            // nothing yet: a spin point, so a loop of such waits cannot hold time.
            None
        } else if guest() {
            core.guest_waits(me, wait, deadline);
            drop(core);
            return shared.guest_turn(me, deadline);
        } else {
            Some(core.block(me, wait, deadline))
        }
    };
    let Some(next) = next else {
        point(Point::Spin, call);
        return Woke::TimedOut;
    };
    shared.hand(me, next, deadline);
    shared.core().woke(me)
}

/// Blocks the calling thread until `ready` answers `true` or `deadline` comes, looking again
/// whenever a part's state changed; returns `ready`'s last answer.
pub(crate) fn block_until(deadline: RunTime, call: &str, ready: &dyn Fn() -> bool) -> bool {
    let deadline = deadline.as_nanos();
    let Some((shared, me)) = here() else {
        panic!("{call}: a wait in a scheduled world from a thread the world did not start")
    };
    if guest() {
        return shared.guest_until(me, deadline, call, ready);
    }
    let mut looks = shared.core().looks();
    if ready() {
        return true;
    }
    if shared.over.load(Ordering::Acquire) {
        shared.unwind();
        return false;
    }
    let next = {
        let mut core = shared.core();
        core.enter(me, call);
        if core.now() >= deadline {
            None
        } else {
            let next = core.block(me, Wait::Recheck, deadline);
            Some(if core.is_real() && core.looks() != looks { core.look_again(me, next) } else { next })
        }
    };
    let Some(next) = next else {
        // The deadline has come: a look that found nothing yet, a spin point.
        point(Point::Spin, call);
        return false;
    };
    shared.hand(me, next, deadline);
    // Chosen to look again each time round, until the condition holds or the deadline wakes it.
    loop {
        if !shared.core().due_to_look(me) {
            return ready();
        }
        looks = shared.core().looks();
        if ready() {
            shared.core().recheck_held(me);
            return true;
        }
        let next = {
            let mut core = shared.core();
            let next = core.recheck_failed(me);
            if core.is_real() && core.looks() != looks { core.look_again(me, next) } else { next }
        };
        shared.hand(me, next, deadline);
    }
}

/// Blocks a library's thread until `signal` is up. The run does not wait for a thread that is
/// here: at its end it raises the signal.
pub(crate) fn idle(signal: &Arc<Signal>, call: &str) -> Wanted {
    point(Point::Plain, call);
    with_core(|core, me| core.idle(me, Some(Arc::clone(signal))));
    let wanted = loop {
        block_until(RunTime::NEVER, call, &|| signal.is_up());
        if let Some(wanted) = signal.take() {
            break wanted;
        }
        if over() == Some(true) {
            break Wanted::Stopped;
        }
    };
    with_core(|core, me| core.idle(me, None));
    wanted
}

/// Runs `f`, a callback of the program's that it gave to `entry`: a report names both.
pub(crate) fn within<R>(entry: &'static str, f: impl FnOnce() -> R) -> R {
    struct Back(Option<Option<&'static str>>);
    impl Drop for Back {
        fn drop(&mut self) {
            if let Some(outer) = self.0 {
                with_core(|core, me| core.within(me, outer));
            }
        }
    }
    let _back = Back(with_core(|core, me| core.within(me, Some(entry))));
    f()
}

/// Starts a thread of the calling thread's run, at home in `home`; the caller keeps the
/// token.
///
/// # Errors
///
/// When the machine starts no thread.
///
/// # Panics
///
/// On a thread no run started.
pub(crate) fn spawn(name: &str, home: Home, body: Box<dyn FnOnce() + Send>) -> io::Result<(Tid, thread::JoinHandle<()>)> {
    let Some((shared, _)) = here() else {
        panic!("threads.spawn: a scheduled world starts threads from its own threads only")
    };
    let t = {
        // Its gate is there before anybody can pick it.
        let mut core = shared.core();
        shared.gates.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::new(Gate::new()));
        core.spawn(name, home)
    };
    let theirs = Arc::clone(&shared);
    let started = thread::Builder::new().name(String::from(name)).spawn(move || drop(run_thread(&theirs, t, body)));
    match started {
        Ok(handle) => Ok((t, handle)),
        Err(e) => {
            // The thread never runs: it has ended as far as the run knows. The holder keeps
            // the token, so the choice this returns is not taken up.
            shared.core().abandon(t);
            Err(e)
        }
    }
}

/// A thread of a run, from its start to its end: it waits for its first turn, runs `body`, and
/// gives the token on. Returns the panic `body` ended with, if it did.
fn run_thread(shared: &Arc<Shared>, me: Tid, body: Box<dyn FnOnce() + Send>) -> Option<Box<dyn Any + Send>> {
    CURRENT.with(|c| {
        *c.borrow_mut() = Some(Ctx {
            unwinds: None,
            shared: Arc::clone(shared),
            me,
            guest: false,
        });
    });
    set_scheduler(Some(&HOOK));
    shared.runs_as(me);
    shared.gate(me).pass();
    shared.let_through(me);
    let ended = if shared.over.load(Ordering::Acquire) {
        Ok(())
    } else {
        panic::catch_unwind(AssertUnwindSafe(body))
    };
    let panicked = matches!(&ended, Err(payload) if !payload.is::<Unwound>());
    if me == 0 && panicked {
        // A panic that escapes the run's own thread ends the run: it waits for no thread.
        shared.stop();
    }
    // The thread's end is its context's drop, after its thread-locals' destructors.
    ended.err().filter(|payload| !payload.is::<Unwound>())
}

/// How an in-process run ended.
pub(crate) struct Ran {
    /// The panic the run's own thread ended with.
    pub(crate) panic: Option<Box<dyn Any + Send>>,
    /// Why the scheduler stopped the run, if it did.
    pub(crate) stop: Option<Stop>,
    /// The choices made, as a schedule's entries.
    pub(crate) choices: Vec<u8>,
    pub(crate) points: u64,
    /// Each thread still alive at the end and its call.
    pub(crate) threads: Vec<(String, String)>,
    pub(crate) notes: Vec<String>,
    /// The time the run ended at.
    pub(crate) now: u64,
    /// The time it started at.
    pub(crate) start: u64,
}

/// A run about to start: its scheduler exists, and no thread of it does.
pub(crate) struct Prepared {
    shared: Arc<Shared>,
    replaying: bool,
}

impl Prepared {
    pub(crate) fn new(config: Config, swept: Option<String>) -> Self {
        let (replaying, real) = (config.replay.is_some(), config.real);
        let mut core = Core::new(config);
        core.spawn("main", Home::NONE);
        let shared = Arc::new(Shared {
            core: Mutex::new(core),
            gates: Mutex::new(vec![Arc::new(Gate::new())]),
            kernel_ids: Mutex::default(),
            over: AtomicBool::new(false),
            stuck: AtomicBool::new(false),
            unwinding: Mutex::new(()),
            real,
            alarm: Gate::new(),
            returned: AtomicBool::new(false),
            swept,
            several: Several::default(),
        });
        Self { shared, replaying }
    }
    /// Runs `body` as the run's own thread, on a thread started for it, and waits for the run's
    /// end: the body's return and the end of every thread it started, or a stop.
    ///
    /// # Panics
    ///
    /// When the machine starts no thread.
    pub(crate) fn run(self, bounds: Bounds, body: Box<dyn FnOnce() + Send>) -> Ran {
        let (shared, replaying) = (self.shared, self.replaying);
        let _one = shared.real.then(|| real::only(&shared));
        let theirs = Arc::clone(&shared);
        let main = thread::Builder::new()
            .name(String::from("main"))
            .spawn(move || {
                let panic = run_thread(
                    &theirs,
                    0,
                    Box::new(move || {
                        body();
                        // The world's end: the run's own thread waits for every other.
                        let alone = with_core(|core, me| core.alone(me)).unwrap_or(true);
                        if !alone {
                            block(Wait::WorldEnd, RunTime::NEVER, "the world's end");
                        }
                    }),
                );
                theirs.returned.store(true, Ordering::Release);
                theirs.alarm.post();
                panic
            })
            .expect("the run's own thread starts");
        let first = shared.core().passed();
        match first {
            Some(Next::Run(t)) => shared.gate(t).post(),
            Some(Next::Stop) => shared.stop(),
            // A library's own thread of an earlier run has passed the first turn on already.
            Some(Next::Idle) | None => {}
        }
        let stalled = watch(&shared, &main, replaying, bounds);
        // A thread the watchdog found outside the world, or one that stands in a C function, may
        // never come back: the run's own
        // thread is waited for only once it has ended.
        let panic = if main.is_finished() { main.join().unwrap_or(None) } else { None };
        // A stopped run's other threads unwind after the first; wait for each to be gone,
        // unless one of them may be outside the world for good.
        let _turn = if stalled { None } else { Some(shared.unwinding.lock().unwrap_or_else(PoisonError::into_inner)) };
        let mut core = shared.core();
        // A killed thread left what it held in memory, its handle of the run with it.
        core.drop_events();
        Ran {
            panic,
            stop: core.stopped().cloned(),
            choices: core.choices().to_vec(),
            points: core.points(),
            threads: core.threads(),
            notes: core.notes().to_vec(),
            now: core.now(),
            start: core.started_at(),
        }
    }
}

/// How long a run may go, in real time, with no scheduling point (`stall_after`) or with
/// points and no move of time (`still_after`), before the watchdog ends it with a report.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bounds {
    pub(crate) stall_after: Duration,
    pub(crate) still_after: Duration,
    /// On the machine's clock: how long the token's holder may be inside a real library.
    pub(crate) call_limit: Duration,
    /// The instant of real time the sweep's wall limit is spent at; `None`: no limit.
    pub(crate) wall_until: Option<Instant>,
}
/// How often the watchdog looks.
const LOOK: Duration = Duration::from_millis(20);
/// How long a run the watchdog stopped is given for its threads to unwind.
const UNWIND: Duration = Duration::from_secs(2);

/// Waits for the run's own thread to end, looking at the run meanwhile: a run that passes no
/// point for `bounds.stall_after`, never moves time for `bounds.still_after`, or is still
/// going when the sweep's wall limit is spent, is stopped. Returns whether it was.
///
/// A replay is bounded by its recording, so only a replay that passes no point is stopped.
fn watch(shared: &Arc<Shared>, main: &thread::JoinHandle<Option<Box<dyn Any + Send>>>, replaying: bool, bounds: Bounds) -> bool {
    let mut seen = (0, 0);
    let (mut point_at, mut move_at) = (Instant::now(), Instant::now());
    let mut suspect: Option<Suspect> = None;
    while !shared.main_is_gone(main) {
        if shared.returned.load(Ordering::Acquire) {
            thread::yield_now();
        } else if shared.real {
            shared.keep_time();
        } else {
            // Until the next look, or the run's end, which a short run reaches first.
            shared.alarm.pass_within(LOOK);
        }
        if shared.over.load(Ordering::Acquire) {
            continue;
        }
        let mut core = shared.core();
        let now = (core.points(), core.now());
        // While every thread waits for real, no point is due, so none is missing.
        if now.0 != seen.0 || core.is_free() {
            point_at = Instant::now();
            suspect = None;
        }
        if core.is_real() || now.1 != seen.1 || now.0 == seen.0 {
            move_at = Instant::now();
        }
        seen = now;
        let inside = core.is_inside();
        let (saw, after) = if inside && point_at.elapsed() >= bounds.call_limit {
            (Stalled::InCall, bounds.call_limit)
        } else if !inside && point_at.elapsed() >= bounds.stall_after && shared.is_stuck(&core, &mut suspect, bounds.stall_after) {
            (Stalled::NoPoint, bounds.stall_after)
        } else if !replaying && move_at.elapsed() >= bounds.still_after {
            (Stalled::NoMove, bounds.still_after)
        } else if !replaying && bounds.wall_until.is_some_and(|until| Instant::now() >= until) {
            (Stalled::WallLimit, Duration::ZERO)
        } else {
            continue;
        };
        core.stall(saw, after);
        drop(core);
        shared.stop();
        let since = Instant::now();
        while !shared.main_is_gone(main) && since.elapsed() < UNWIND {
            thread::sleep(LOOK);
        }
        return true;
    }
    false
}

/// The scheduler as worldports' shared code sees it: the cells and a hand-moved clock.
struct Hook;

static HOOK: Hook = Hook;

impl Scheduler for Hook {
    fn point(&self) {
        point(Point::Plain, "world.cached");
    }
    fn block(&self, until: Timestamp, ready: &dyn Fn() -> bool) {
        // The deadline is a hand-moved clock's, which the scheduler's own time never reaches:
        // only `ready` ends the wait.
        let _ = until;
        while !block_until(RunTime::NEVER, "clock.sleep_by", ready) {
            if over() != Some(false) {
                return;
            }
        }
    }
    fn advanced(&self, _to: Timestamp) {
        with_core(|core, me| core.recheck(core.reach(me)));
    }
    fn init_began(&self, cell: CellId) {
        with_core(|core, me| core.init_began(me, cell.word_addr(), cell.value_type()));
    }
    fn init_ended(&self, cell: CellId) {
        with_core(|core, _| core.init_ended(cell.word_addr()));
    }
}
