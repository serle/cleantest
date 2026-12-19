//! When a scheduled world's time moves: the one module that decides it.
//!
//! The scheduler tells this module what each thread does (a spin point, a clock read, a change,
//! a call, a block, a wake, a start, an end) and asks, at every point, whether time moves now
//! and to which instant. Nothing here picks a thread, wakes one or touches a clock: the caller
//! applies the move it is handed and reports what the move woke.
//!
//! ```text
//!   spin / read / change / call / block / wake / start / end ──► Timing ──► decide(next event)
//!                                                                              │
//!        Stay · Quiet { to } · Forced { to, left, .. } · Dead · PastHorizon · Livelock
//! ```
//!
//! Time moves when every machine rests (`machine`). Then each thread that polls has one *glance*, a
//! turn up to its next spin point, and those of a machine that something reached go on:
//!
//! ```text
//!   looks in vain, twice idle_after ─► rests ─► time moves ─► one glance ─► rests …
//!            ▲                                                     │
//!            └── an event, a change, a deadline, its clock's step, ┘
//!                or a call the thread did not make in its loop
//! ```
//!
//! The parts of the rule that may yet change are each one function at the end of the file
//! ([`step_len`], [`is_new`], [`time_moved`]), and the forced moves (their
//! length, what is kept of a cut one, and the set of threads it waits for) are one object,
//! `forced::Forced`, which a simpler rule for forced moves would replace whole.

mod forced;
mod machine;

use core::mem;
use std::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};

pub(crate) use self::forced::forced_len;
use self::forced::{Forced, Standing};
use self::machine::Clocks;
pub(crate) use self::machine::Resting;
use super::{
    place::{MachineId, MachineSet},
    rule::{TimeRule, nanos},
};

/// The longest step: it only ever shortens one.
const LONGEST_STEP: u64 = 1_000_000_000;

/// How a blocked thread waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edge {
    /// On a lock, a join or a cell: the scheduler knows which thread ends the wait.
    Named,
    /// In a park, a sleep, a condition variable's wait or a part's wait: no thread is named.
    Unnamed,
}

/// Why a thread became runnable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    /// A move of time reached its deadline or its event.
    Event,
    /// Another thread woke it: an unpark, a notify, a join that ended, a cell that was set,
    /// bytes sent to it.
    Thread,
    /// A lock was handed over to it.
    LockHandOver,
    /// It was started.
    Started,
}

/// A world call as the rule tells one from another: its kind and the object it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Call {
    /// The call's kind: a number the caller keeps one of per call.
    pub(crate) kind: u32,
    /// The object: a descriptor, or an address.
    pub(crate) object: usize,
}

/// What time does now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Move {
    /// Nothing.
    Stay,
    /// A quiet move to this instant; one of no length delivers what is due now.
    Quiet {
        /// The instant.
        to: u64,
    },
    /// A forced move, or what was left of one an event cut.
    Forced {
        /// The instant.
        to: u64,
        /// How much of the move is kept for later: an event cut it.
        left: u64,
        /// It stopped one tick short of an event, beside a clock reader.
        short: bool,
        /// A clock reader counted when it was made.
        beside_reader: bool,
    },
    /// No thread is runnable and nothing is pending: nothing will ever happen.
    Dead,
    /// No thread is runnable and the next event lies past the horizon.
    PastHorizon,
    /// Every runnable thread polls, and nothing can move time.
    Livelock {
        /// Time stands at the horizon.
        at_horizon: bool,
    },
}

/// The kinds of call a thread made lately: since its machine last woke, and in the stretch before in
/// which it made any. The stretch before is kept, since a loop that goes on over a wake does nothing
/// new; one before that is not, so what a thread does now and then is new each time.
#[derive(Debug, Default)]
struct Kinds {
    made: BTreeSet<u32>,
    before: BTreeSet<u32>,
}

impl Kinds {
    /// Notes `kind`, and says whether it is new.
    fn make(&mut self, kind: u32) -> bool {
        self.made.insert(kind) && !self.before.contains(&kind)
    }
    /// The machine woke: another stretch begins.
    fn woke(&mut self) {
        if !self.made.is_empty() {
            self.before = mem::take(&mut self.made);
        }
    }
}

#[derive(Debug)]
struct Thread {
    machine: MachineId,
    live: bool,
    blocked: Option<Edge>,
    /// Its machine stands still. What else is kept of it goes on beneath: a wait that ends, a look
    /// that is due.
    still: bool,
    /// Blocked on a condition of its own, and told to look again.
    due: bool,
    /// Time moved, and it has passed no spin point since.
    glance: bool,
    /// The kinds of call it makes in its loop.
    kinds: Kinds,
    /// Spin points in a row with no change: `idle_after` of them is waiting.
    spins: u32,
    /// Spin points since it was waiting and the second look last started.
    second: u32,
    /// Spin points since time last moved.
    since_move: u32,
    /// It has read the clock, and the mark has not lapsed.
    reader: bool,
    /// It has read the clock since time last moved.
    looked: bool,
    /// And passed a spin point since that read.
    hinted: bool,
    /// Spin points since time last moved or it last read the clock.
    unread: u32,
    /// Spin points the other threads passed while this one was blocked, since time last moved.
    others: u32,
    /// The calls of this stretch and of the last, each with its count.
    this: BTreeMap<Call, u32>,
    last: BTreeMap<Call, u32>,
}

impl Thread {
    fn new(machine: MachineId, still: bool) -> Self {
        Self {
            machine,
            still,
            live: true,
            blocked: None,
            due: false,
            glance: false,
            kinds: Kinds::default(),
            spins: 0,
            second: 0,
            since_move: 0,
            reader: false,
            looked: false,
            hinted: false,
            unread: 0,
            others: 0,
            this: BTreeMap::new(),
            last: BTreeMap::new(),
        }
    }
    fn runnable(&self) -> bool {
        self.live && self.blocked.is_none()
    }
    /// Whether it can be given the token to go on.
    fn moves(&self) -> bool {
        self.runnable() && !self.still
    }
    /// Whether it can be given the token to look at its condition.
    fn looks(&self) -> bool {
        self.live && self.due && !self.still
    }
    /// Whether it has looked in vain, and again since anything else moved on its machine.
    fn in_vain(&self, idle_after: u32) -> bool {
        waiting(self, idle_after) && self.second >= idle_after
    }
}

/// The rule's whole state for one run.
#[derive(Debug)]
pub(crate) struct Timing {
    idle_after: u32,
    force_after: u32,
    stuck_after: u64,
    horizon: u64,
    now: u64,
    clocks: Clocks,
    /// The forced moves: their length, what is kept of a cut one, who it waits for.
    forced: Forced,
    /// Quiet spin points with nothing able to move time.
    stuck: u64,
    /// The last decision found every runnable thread waiting and nothing able to move time.
    idle: bool,
    threads: Vec<Thread>,
}

impl Timing {
    /// A run that starts at `now` under `rule`, whose horizon counts from there.
    pub(crate) fn new(rule: &TimeRule, now: u64) -> Self {
        Self::with_forced_len(rule, now, forced_len())
    }
    /// As [`Timing::new`], with a forced move of `forced` ticks: a trace test states every
    /// number of the rule as a plain number.
    pub(crate) fn with_forced_len(rule: &TimeRule, now: u64, forced: u64) -> Self {
        Self {
            idle_after: rule.idle_after,
            force_after: rule.force_after,
            stuck_after: rule.stuck_after,
            horizon: now.saturating_add(nanos(rule.horizon)),
            now,
            clocks: Clocks::new(nanos(rule.first_step), rule.step_growth.shift()),
            forced: Forced::new(forced, rule.force_after),
            stuck: 0,
            idle: false,
            threads: Vec::new(),
        }
    }
    /// The time.
    pub(crate) fn now(&self) -> u64 {
        self.now
    }
    /// The latest instant time reaches.
    pub(crate) fn horizon(&self) -> u64 {
        self.horizon
    }
    /// Whether `t` carries the clock reader's mark.
    pub(crate) fn is_reader(&self, t: usize) -> bool {
        self.threads[t].reader
    }

    /// The machines that rest now.
    pub(crate) fn resting(&self) -> Resting {
        machine::resting(&self.threads, self.idle_after)
    }
    /// Whether `t` is at rest, with its machine: it is no candidate for the token.
    pub(crate) fn at_rest(&self, resting: Resting, t: usize) -> bool {
        resting.holds(&self.threads[t])
    }

    /// Whether the machine of `t` stands still: it is no candidate, whatever else is so of it. Who
    /// picks a thread asks this here, so that the pick and the rule never disagree.
    pub(crate) fn is_still(&self, t: usize) -> bool {
        self.threads[t].still
    }
    /// The software of `machine` stands still from here, or goes on: then all there look again, and
    /// its steps start again, which would go on as long as the pause had made them.
    pub(crate) fn stand_still(&mut self, machine: MachineId, still: bool) {
        self.clocks.meet(machine, self.now);
        self.clocks.set_still(machine, still);
        for thread in self.threads.iter_mut().filter(|t| t.machine == machine) {
            thread.still = still;
        }
        if !still {
            let on = MachineSet::of(machine);
            self.happened(on);
            self.clocks.start_again(on, self.now);
        }
    }

    /// A thread starts on `machine`, runnable; its number is the count of threads before it.
    pub(crate) fn start(&mut self, machine: MachineId) -> usize {
        self.clocks.meet(machine, self.now);
        self.threads.push(Thread::new(machine, self.clocks.is_still(machine)));
        self.forced.started();
        self.stir(self.threads.len() - 1);
        self.threads.len() - 1
    }
    /// A thread ends.
    pub(crate) fn end(&mut self, t: usize) {
        let thread = &mut self.threads[t];
        thread.live = false;
        thread.blocked = None;
        thread.due = false;
        self.forced.ended(t);
        self.stir(t);
    }
    /// A thread blocks.
    pub(crate) fn block(&mut self, t: usize, edge: Edge) {
        let thread = &mut self.threads[t];
        thread.blocked = Some(edge);
        thread.others = 0;
        thread.glance = false;
        self.forced.blocked(t, edge);
        self.stir(t);
    }
    /// A blocked thread's wait ended, and it is runnable.
    pub(crate) fn wake(&mut self, t: usize, cause: Cause) {
        let thread = &mut self.threads[t];
        thread.blocked = None;
        thread.due = false;
        self.forced.wait_ended(t, cause);
        self.stir(t);
    }
    /// A thread blocked on a condition of its own is `due` to look again, or has looked in vain.
    /// Neither is a wake or a block: else a poller beside it would start afresh at each of its looks.
    pub(crate) fn look(&mut self, t: usize, due: bool) {
        self.threads[t].due = due;
    }
    /// A runnable thread's spin has reached its deadline: its machine wakes, as by a blocked one's.
    /// Its glance alone may go to a point of its loop that does not look at the deadline.
    pub(crate) fn spin_over(&mut self, t: usize) {
        self.stir(t);
    }
    /// A thread passes a spin point.
    pub(crate) fn spin(&mut self, t: usize) {
        let (idle_after, force_after) = (self.idle_after, self.force_after);
        let thread = &mut self.threads[t];
        if waiting(thread, idle_after) {
            thread.second = thread.second.saturating_add(1);
        }
        thread.spins = thread.spins.saturating_add(1);
        thread.since_move = thread.since_move.saturating_add(1);
        thread.unread = thread.unread.saturating_add(1);
        thread.glance = false;
        if thread.looked {
            thread.hinted = true;
        }
        if thread.reader && thread.unread >= force_after {
            thread.reader = false;
        }
        self.forced.spun(t);
        for (i, other) in self.threads.iter_mut().enumerate() {
            if i != t && other.blocked == Some(Edge::Named) {
                other.others = other.others.saturating_add(1);
            }
        }
        if self.idle {
            self.stuck += 1;
        }
    }
    /// A thread reads the clock.
    pub(crate) fn read(&mut self, t: usize) {
        let thread = &mut self.threads[t];
        let machine = thread.machine;
        let became = !thread.reader;
        thread.reader = true;
        thread.looked = true;
        thread.unread = 0;
        self.forced.read(t);
        if became {
            self.clocks.start_own(machine, self.now);
        }
    }
    /// Thread `by` changed something that could make the next call of a thread on its machine
    /// answer differently.
    pub(crate) fn change(&mut self, by: usize) {
        self.changed(MachineSet::of(self.threads[by].machine), Some(by));
    }
    /// Something changed on the machines of `on`, by no thread: an event.
    pub(crate) fn happened(&mut self, on: MachineSet) {
        self.changed(on, None);
    }
    fn changed(&mut self, on: MachineSet, by: Option<usize>) {
        let mut any = false;
        for (i, thread) in self.threads.iter_mut().enumerate() {
            if !thread.live || !on.reach(thread.machine) || (by == Some(i) && thread.reader) {
                continue;
            }
            thread.spins = 0;
            any = true;
        }
        if any {
            self.look_again(on);
        }
    }
    /// A thread makes a call that tells the scheduler which it is.
    ///
    /// One whose first count is full was in a loop; a call of a kind it did not make there says
    /// that it left it. What it does next may be told to nobody, so its machine looks again.
    /// Waiting for both its counts would be too late: it could act with the second almost full, go
    /// back to spinning, and time would move before the others had looked.
    pub(crate) fn call(&mut self, t: usize, call: Call) {
        let thread = &mut self.threads[t];
        if thread.kinds.make(call.kind) && thread.spins >= self.idle_after {
            thread.spins = 0;
            self.stir(t);
        }
        let thread = &mut self.threads[t];
        if !thread.reader {
            return;
        }
        *thread.this.entry(call).or_insert(0) += 1;
        if is_new(&thread.last, call) {
            let machine = thread.machine;
            self.clocks.start_own(machine, self.now);
        }
    }

    /// Whether time moves now, and where to. `next` is the earliest pending event of any
    /// thread or part.
    pub(crate) fn decide(&mut self, next: Option<u64>) -> Move {
        if self.threads.iter().any(Thread::looks) {
            return Move::Stay;
        }
        if !self.threads.iter().any(Thread::moves) {
            // Nobody to wait for: from event to event.
            return match next {
                Some(event) if event <= self.horizon => Move::Quiet { to: event.max(self.now) },
                Some(_) => Move::PastHorizon,
                None => Move::Dead,
            };
        }
        // A blocked thread is no reader: time stops at whatever ends its wait. Nor is a still one.
        let readers = || self.threads.iter().filter(|t| t.reader && t.moves());
        let resting = self.resting();
        if let Some(left) = self.forced.rest() {
            let standing = |t: usize| {
                let thread = &self.threads[t];
                match thread.blocked {
                    _ if !thread.live || thread.still => Standing::Gone,
                    None if resting.holds(thread) => Standing::Gone,
                    None => Standing::Runnable,
                    Some(_) => Standing::Blocked { others: thread.others },
                }
            };
            if self.forced.goes_on(standing) {
                return self.forced(left, next, readers().next().is_some());
            }
        }
        if self.threads.iter().filter(|t| t.moves()).all(|t| resting.holds(t)) {
            let step = readers().map(|t| self.clocks.next_step(t.machine)).min();
            let to = match step {
                Some(step) => short_of(self.now, step.max(self.now.saturating_add(1)), next),
                None => next.unwrap_or(self.now),
            }
            .min(self.horizon);
            let due_now = next.is_some_and(|event| event <= self.now);
            if time_moved(self.now, to) || due_now {
                return Move::Quiet { to: to.max(self.now) };
            }
            // Nothing is due and nothing can move time.
            self.idle = true;
            if self.stuck >= self.stuck_after {
                return Move::Livelock { at_horizon: self.now >= self.horizon };
            }
            return Move::Stay;
        }
        // A thread at rest passes no spin point, and counts as having passed them.
        let passed = |t: &Thread| t.since_move >= self.force_after || resting.holds(t);
        let forced = self.forced.rest().is_none() && self.threads.iter().filter(|t| t.moves()).all(passed);
        let beside_reader = readers().next().is_some();
        if forced && (next.is_some() || beside_reader) {
            return self.forced(self.forced.len(), next, beside_reader);
        }
        Move::Stay
    }

    /// A forced move of `len`, cut at the next event.
    fn forced(&self, len: u64, next: Option<u64>, readers: bool) -> Move {
        let whole = self.now.saturating_add(len);
        let mut to = whole;
        let mut short = false;
        if let Some(event) = next.filter(|event| *event <= whole) {
            to = if readers { short_of(self.now, whole, Some(event)) } else { event.max(self.now) };
            short = readers && to < event;
        }
        let cut_by_event = to < whole;
        to = to.min(self.horizon);
        if !time_moved(self.now, to) {
            return Move::Stay;
        }
        let left = if cut_by_event && to < self.horizon { whole - to } else { 0 };
        Move::Forced {
            to,
            left,
            short,
            beside_reader: readers,
        }
    }

    /// The caller has made `made`, a move [`Timing::decide`] answered. What the move woke is
    /// reported after it, with [`Timing::wake`].
    pub(crate) fn apply(&mut self, made: Move) {
        match made {
            Move::Quiet { to } => {
                if time_moved(self.now, to) {
                    self.now = to;
                    self.forced.dropped();
                    self.time_has_moved();
                }
            }
            Move::Forced { to, left, short, .. } => {
                self.now = to;
                self.time_has_moved();
                self.clocks.start_again(MachineSet::ALL, to);
                let threads = &self.threads;
                self.forced.moved(left, short, |t| {
                    let thread = &threads[t];
                    thread.reader && thread.moves()
                });
            }
            Move::Stay | Move::Dead | Move::PastHorizon | Move::Livelock { .. } => {}
        }
    }

    /// Everything that is counted since time last moved starts again, each thread that polls has a
    /// glance, and a machine whose clock's step has come wakes.
    fn time_has_moved(&mut self) {
        for thread in &mut self.threads {
            thread.since_move = 0;
            thread.others = 0;
            thread.unread = 0;
            thread.looked = false;
            thread.hinted = false;
            thread.glance = thread.runnable();
            thread.last = mem::take(&mut thread.this);
        }
        (self.stuck, self.idle) = (0, false);
        for t in 0..self.threads.len() {
            let Thread { machine, reader, .. } = self.threads[t];
            if reader && self.threads[t].moves() && self.clocks.next_step(machine) <= self.now {
                self.look_again(MachineSet::only(machine));
            }
        }
    }
    /// The machines of `on` wake: the second look starts again there.
    fn look_again(&mut self, on: MachineSet) {
        for thread in self.threads.iter_mut().filter(|t| on.reach(t.machine)) {
            thread.second = 0;
            thread.kinds.woke();
        }
        self.clocks.woke(on, self.now);
        self.stuck = 0;
        self.idle = false;
    }
    /// The state of `t` changed: its machine wakes, and its steps start again.
    fn stir(&mut self, t: usize) {
        let on = MachineSet::of(self.threads[t].machine);
        self.look_again(on);
        self.clocks.start_again(on, self.now);
    }
}

/// Whether a thread counts as waiting: enough spin points with no change, and for a clock
/// reader a look at the clock since time last moved, and a spin point after it.
fn waiting(thread: &Thread, idle_after: u32) -> bool {
    thread.spins >= idle_after && (!thread.reader || (thread.looked && thread.hinted))
}

/// Where a move from `now` that wants to reach `to` lands beside a clock reader: one tick
/// short of the next event, which only the move after that reaches.
fn short_of(now: u64, to: u64, next: Option<u64>) -> u64 {
    match next {
        Some(event) if to >= event => {
            if now.saturating_add(1) >= event {
                event.max(now)
            } else {
                event - 1
            }
        }
        _ => to,
    }
}

/// The length of the step that leaves `now`: the wait so far (time on the clock since the
/// steps last started) times the growth, never less than the first step or more than a second.
pub(crate) fn step_len(now: u64, steps_started: u64, first_step: u64, shift: u32) -> u64 {
    (now.saturating_sub(steps_started) >> shift).max(first_step).min(LONGEST_STEP)
}

/// Whether a call is new: the thread did not make it in the stretch before.
fn is_new(last_stretch: &BTreeMap<Call, u32>, call: Call) -> bool {
    !last_stretch.contains_key(&call)
}

/// Whether a move from `from` to `to` is a move of time: one of no length resets no count.
const fn time_moved(from: u64, to: u64) -> bool {
    to > from
}

#[cfg(test)]
mod tests;
