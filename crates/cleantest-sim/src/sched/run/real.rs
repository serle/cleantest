//! A run on the machine's clock, as its threads make it: real waits at each thread's own gate,
//! the door of the real libraries, and the libraries' own threads.
//!
//! ```text
//!   a thread of the run      gives the token up ─► its gate, until its deadline ─► asks for it
//!   a library's own thread   its call is told ─► a thread it woke gets a free token
//!   the run's caller         an event of a part is due while the token is free ─► applies it
//! ```

use core::{sync::atomic::AtomicBool, sync::atomic::Ordering, time::Duration};
use std::{
    string::String,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    thread,
};

use cleantest_process::gate::Gate;
use worldports::set_scheduler;

use super::{CURRENT, Ctx, FIRING, HOOK, Held, LOOK, Next, Point, Shared, Tid, Wait, Woke, block_if, guest, here, point};
use crate::{
    clock::{RunTime, machine},
    sched::place::MachineSet,
};

/// How often a thread that waits for a condition only it can look at looks again by itself: a
/// library's own thread tells the scheduler of a call as it begins, before its effect.
const LOOK_AGAIN: Duration = Duration::from_millis(1);

/// The run on the machine's clock going on in this process. One at a time: a real library's
/// locks and threads are the process's, so two runs over one could stop each other where
/// neither scheduler sees it.
static GOING: Mutex<Weak<Shared>> = Mutex::new(Weak::new());
/// Whether there is one: all that an atomic's store off any run looks at without it.
static ANY: AtomicBool = AtomicBool::new(false);
static ONE: Mutex<()> = Mutex::new(());

/// Holds the process's one place for a run on the machine's clock.
pub(super) struct Only {
    _one: MutexGuard<'static, ()>,
}

pub(super) fn only(shared: &Arc<Shared>) -> Only {
    let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    *GOING.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(shared);
    ANY.store(true, Ordering::Release);
    Only { _one: one }
}

impl Drop for Only {
    fn drop(&mut self) {
        ANY.store(false, Ordering::Release);
        *GOING.lock().unwrap_or_else(PoisonError::into_inner) = Weak::new();
    }
}

/// Whether a run on the machine's clock goes on in this process.
pub(crate) fn going_real() -> bool {
    ANY.load(Ordering::Acquire)
}

fn going() -> Option<Arc<Shared>> {
    if !going_real() {
        return None;
    }
    GOING.lock().unwrap_or_else(PoisonError::into_inner).upgrade()
}

/// Time left until `deadline`.
fn left(deadline: u64) -> Duration {
    Duration::from_nanos(deadline.saturating_sub(machine::now()))
}

/// A library's own thread waits in a world whose run is over: for real, a little at a time.
pub(super) fn late(shared: &Shared, deadline: u64) {
    if shared.real {
        thread::sleep(left(deadline).min(LOOK_AGAIN));
    }
}

/// Makes the calling thread a guest of the run on the machine's clock, unless it is a thread of
/// a run already: a library's own thread, at its call of that run's world.
pub(crate) fn adopt() {
    let Some(shared) = going() else { return };
    let known = CURRENT.with(|c| c.borrow().as_ref().is_some_and(|ctx| !ctx.guest || Arc::ptr_eq(&ctx.shared, &shared)));
    if known {
        return;
    }
    // Its place in an earlier run goes first: it takes the cells' hook with it.
    drop(CURRENT.with(|c| c.borrow_mut().take()));
    let name = thread::current().name().map_or_else(|| std::format!("{:?}", thread::current().id()), String::from);
    let gate = Arc::new(Gate::new());
    let me = {
        let mut core = shared.core();
        shared.gates.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::clone(&gate));
        core.guest(&name, gate)
    };
    set_scheduler(Some(&HOOK));
    CURRENT.with(|c| {
        *c.borrow_mut() = Some(Ctx {
            unwinds: None,
            shared,
            me,
            guest: true,
        });
    });
}

/// A thread no run knows stored a new value in a world's atomic, which names no world: the run
/// on the machine's clock, if one goes on, looks again.
pub(crate) fn stranger_changed() {
    let Some(shared) = going() else { return };
    let mut core = shared.core();
    core.changed(None, true);
    shared.pass_on(core);
}

impl Shared {
    /// Waits for the token. When `deadline` comes first the thread is runnable again, takes the
    /// token if it is free and it is picked, and waits for its turn otherwise.
    pub(super) fn turn(self: &Arc<Self>, me: Tid, mut deadline: u64) {
        let gate = self.gate(me);
        loop {
            if !self.real || deadline == u64::MAX {
                gate.pass();
                break;
            }
            if gate.pass_within(left(deadline)) {
                break;
            }
            deadline = u64::MAX;
            let next = {
                let mut core = self.core();
                // Picked or woken meanwhile: the post that says so is on its way.
                if core.came(me) { core.passed() } else { None }
            };
            match next {
                Some(Next::Run(t)) if t == me => return,
                Some(Next::Run(t)) => self.gate(t).post(),
                Some(Next::Idle) => self.idled(),
                Some(Next::Stop) => self.stop(),
                None => {}
            }
        }
        self.let_through(me);
        if self.over.load(Ordering::Acquire) {
            self.unwind();
        }
    }
    /// The token is free: the run's caller keeps the parts' time from here.
    pub(super) fn idled(&self) {
        self.alarm.post();
    }
    /// Passes a free token on, after a call by a thread that does not hold it.
    pub(super) fn pass_on(&self, mut core: Held<'_>) {
        // Inside a part's event the scheduler is at work, and passes the token itself.
        if self.over.load(Ordering::Acquire) || FIRING.with(core::cell::Cell::get) {
            return;
        }
        let next = core.passed();
        drop(core);
        match next {
            Some(Next::Run(t)) => self.gate(t).post(),
            Some(Next::Idle) => self.idled(),
            Some(Next::Stop) => self.stop(),
            None => {}
        }
    }
    /// The run's caller between two looks at the run: it applies the parts' events that come
    /// while the token is free. Every thread keeps its own deadline.
    pub(super) fn keep_time(&self) {
        let until = {
            let core = self.core();
            if core.is_free() && !self.over.load(Ordering::Acquire) {
                let look = if core.any_looking() { LOOK_AGAIN } else { LOOK };
                core.next_of_parts().map_or(look, |at| left(at).min(look))
            } else {
                LOOK
            }
        };
        self.alarm.pass_within(until);
        let mut core = self.core();
        if core.is_free() {
            if core.any_looking() {
                core.recheck(MachineSet::ALL);
            }
            let next = core.passed();
            drop(core);
            match next {
                Some(Next::Run(t)) => self.gate(t).post(),
                Some(Next::Stop) => self.stop(),
                // This thread is the one that would be told.
                Some(Next::Idle) | None => {}
            }
        }
    }

    /// A guest's call: told, and never made to wait.
    pub(super) fn guest_call(&self, me: Tid, call: &str) {
        let mut core = self.core();
        core.enter(me, call);
        self.pass_on(core);
    }
    /// Waits at a guest's own gate until what it waits for happened, or `deadline`.
    pub(super) fn guest_turn(&self, me: Tid, deadline: u64) -> Woke {
        let gate = self.gate(me);
        if deadline == u64::MAX {
            gate.pass();
        } else if !gate.pass_within(left(deadline)) && !self.core().came(me) {
            // Woken as the deadline came: the post is there, or on its way.
            gate.pass();
        }
        if self.over.load(Ordering::Acquire) && self.core().came(me) {
            return outwait(deadline);
        }
        self.core().woke(me)
    }
    /// A guest's wait for a condition only it can look at: it looks again by itself.
    pub(super) fn guest_until(&self, me: Tid, deadline: u64, call: &str, ready: &dyn Fn() -> bool) -> bool {
        self.core().enter(me, call);
        loop {
            if ready() {
                return true;
            }
            if left(deadline).is_zero() {
                return false;
            }
            late(self, deadline);
        }
    }
}

/// A guest's wait once the run is over, when nobody is left to end it: it lasts until its
/// deadline, or for good. An answer that the deadline came would be false, and a panic over it
/// would meet the library's C frames and end the process before the report is written.
pub(super) fn outwait(deadline: u64) -> Woke {
    loop {
        let left = left(deadline);
        if deadline != u64::MAX && left.is_zero() {
            return Woke::TimedOut;
        }
        thread::sleep(left.min(Duration::from_secs(1)));
    }
}

/// Runs `f`, a real wait on something of the machine, without the token.
pub(crate) fn outside<T>(call: &str, f: impl FnOnce() -> T) -> T {
    let Some((shared, me)) = here().filter(|(shared, _)| shared.real && !guest() && !shared.over.load(Ordering::Acquire)) else {
        return f();
    };
    let next = {
        let mut core = shared.core();
        core.enter(me, call);
        core.block(me, Wait::Machine, u64::MAX)
    };
    match next {
        Next::Run(t) => shared.gate(t).post(),
        Next::Idle => shared.idled(),
        Next::Stop => shared.stop(),
    }
    let answer = f();
    // Back: runnable from here, and picked like any other.
    shared.turn(me, 0);
    let _ = shared.core().woke(me);
    answer
}

/// How a call into a real library found the door.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Entered {
    /// The calling thread is inside, and leaves with [`go_out`].
    Inside,
    /// There is no door for it: it is no thread of a run on the machine's clock, or a guest.
    NoDoor,
}

/// Goes through the door of the real libraries to make `entry`'s call, waiting for it as a wait
/// the scheduler sees.
pub(crate) fn go_in(entry: &'static str, may_wait: bool) -> Entered {
    let has_door = || here().is_some_and(|(s, _)| s.real && !s.over.load(Ordering::Acquire));
    while !guest() && has_door() {
        let mut inside = false;
        block_if(Wait::Door, RunTime::NEVER, entry, |core, me| {
            inside = core.go_in(me, entry, may_wait);
            !inside
        });
        if inside {
            return Entered::Inside;
        }
    }
    Entered::NoDoor
}

/// Leaves a call [`go_in`] let in; leaving the outermost opens the door, and is a scheduling
/// point unless the thread unwinds.
pub(crate) fn go_out(entry: &'static str) {
    let opened = super::with_core(|core, me| core.go_out(me)).unwrap_or(false);
    if opened && !thread::panicking() {
        point(Point::Plain, entry);
    }
}
