//! The scheduler's state for one run, with no thread, lock or clock of the machine in it: the
//! thread that holds the token tells it what it does, and is told which thread runs next.
//!
//! ```text
//!   holder ── point / block / end / unlock / wake .. ──► Core ──► Next::Run(thread) | Next::Stop
//!                                                         │
//!                 the timing rule (when time moves) ◄─────┤
//!                 the seed, or a recorded schedule  ◄─────┘  every choice is drawn or replayed
//! ```
//!
//! Everything here is a function of the calls made on it and the seed, so two runs that make
//! the same calls make the same choices.

mod death;
mod moves;
mod pause;
mod real;
mod waits;

use core::mem;
use std::{boxed::Box, collections::BTreeMap, format, string::String, sync::Arc, vec::Vec};

pub(crate) use self::moves::{Stalled, Stop, StopKind};
use self::{
    death::Doom,
    pause::Still,
    real::{Door, Guest},
};
use super::{
    place::{Fired, Home, MachineId, MachineSet},
    rule::TimeRule,
    schedule::{Rng, put_choice, take_choice},
    signal::Signal,
    tids::Tids,
    timing::{Call, Cause, Edge, Timing},
    words::Words,
};
use crate::clock::machine;
use cleantest_process::kernel::FutexKey;
use worldports::Timestamp;

/// A thread's place in the run, in the order the threads started; the run's own thread is 0.
pub(crate) type Tid = usize;

/// What a blocked thread waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wait {
    /// The mutex at this address.
    Lock(usize),
    /// This thread's end.
    Join(Tid),
    /// A wake on this word.
    Futex(FutexKey),
    /// An unpark.
    Park,
    /// Its deadline alone.
    Sleep,
    /// A notify on the condition variable at this address.
    Condvar(usize),
    /// The last arrival at the barrier at this address.
    Barrier(usize),
    /// A condition only the thread itself can look at: it is given the token to look again
    /// whenever a part's state changed.
    Recheck,
    /// A change of one of the words it watches, which the scheduler compares with what it saw.
    Words,
    /// Its deadline, woken last at that instant: an advance of the clock.
    Advance,
    /// The end of every other thread: the run's own thread, at the world's end.
    WorldEnd,
    /// The door of the real libraries: one thread at a time is inside their code.
    Door,
    /// Something of the machine, waited for outside the scheduler: a real descriptor.
    Machine,
}

/// How a wait ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Woke {
    /// What it waited for happened.
    Granted,
    /// Its deadline came first.
    TimedOut,
}

/// What the holder does at a scheduling point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Point {
    /// A call that is neither of the others.
    Plain,
    /// A call only a waiting loop makes, or a look that answered "nothing yet".
    Spin,
    /// A read of the clock.
    ClockRead,
    /// A call that answered with something, on an object.
    Call(Call),
}

/// Who runs next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// This thread: it holds the token from here.
    Run(Tid),
    /// Nobody can run now, on the machine's clock: the token is free until a deadline comes
    /// or a library's own thread changes something.
    Idle,
    /// Nobody: the run is over, and [`Core::stop`] says why.
    Stop,
}

/// What a machine's clock shows.
pub(crate) enum Shown {
    /// The machine's time.
    At(Timestamp),
    /// Nothing: the machine has had no power since this instant of the run.
    OffSince(u64),
}

/// The parts' events the scheduler does not hold itself: timers and declared deliveries.
pub(crate) trait Events: Send {
    /// The earliest pending event.
    fn next(&self) -> Option<u64>;
    /// Time is now `now`: applies everything due, in the order registered, and returns how many
    /// events that was, and whose.
    fn fire(&mut self, now: u64) -> Fired;
    /// The machine it is a part of, and what that machine's clock shows, for a report; `None` for
    /// what is of no one machine, or of one that is alone.
    fn clock(&self) -> Option<(MachineId, Shown)> {
        None
    }
    /// What a report of a stopped run says of it.
    fn says(&self) -> Option<String> {
        None
    }
}

/// One run's settings.
pub(crate) struct Config {
    pub(crate) seed: u64,
    pub(crate) rule: TimeRule,
    /// The clock's time at the run's start.
    pub(crate) start: u64,
    /// End the run at any cycle of waits, also one a deadline would break.
    pub(crate) cycles_fail: bool,
    /// The recording to replay.
    pub(crate) replay: Option<Recording>,
    /// The names of the run's machines, in their order; empty when a world is alone in it.
    pub(crate) machines: Vec<String>,
    /// Time is the machine's: deadlines are real, nothing moves time, and a library's own
    /// threads may make the world's calls.
    pub(crate) real: bool,
}

/// A recorded run, as a replay follows it.
pub(crate) struct Recording {
    /// The recorded choices.
    pub(crate) entries: Vec<u8>,
    /// The recording has no end: its run was cut off.
    pub(crate) cut_off: bool,
    /// The recorded run was stopped by the watchdog, at a moment of real time no schedule
    /// holds: the replay stops where the recording ends, with the recorded report.
    pub(crate) watchdog: Option<Stop>,
    /// The threads the watchdog's stop found, and the call each was in.
    pub(crate) threads: Vec<(String, String)>,
}

impl Recording {
    /// A recording of `entries` that ended in the schedule's own way.
    #[cfg(test)]
    pub(crate) const fn of(entries: Vec<u8>) -> Self {
        Self {
            entries,
            cut_off: false,
            watchdog: None,
            threads: Vec::new(),
        }
    }
}

#[derive(Debug)]
enum State {
    Runnable,
    Blocked { wait: Wait, deadline: u64, seq: u64 },
    Ended,
}

#[derive(Debug)]
struct Thread {
    name: String,
    home: Home,
    /// The world call it is in, or made last.
    call: String,
    state: State,
    /// How its last wait ended, until it reads it.
    woke: Option<Woke>,
    /// The threads that run before it does again: it gave way to them.
    behind: Tids,
    /// An unpark came while it was not parked.
    token: bool,
    /// The deadline of the spin it is in: an event, though the thread is runnable.
    spin_until: Option<u64>,
    /// Blocked in [`Wait::Recheck`], and due to look again.
    recheck: bool,
    /// Blocked in [`Wait::Words`]: the words, which its frame borrows until it is let go.
    words: Option<Words<'static>>,
    /// The bits of its futex wait: a wake reaches it only through a mask that shares one.
    futex_mask: u32,
    /// A library's thread between two steps, and what raises it: the run does not wait for it.
    idle: Option<Arc<Signal>>,
    /// The entry whose callback of the program's it is running.
    within: Option<&'static str>,
    /// A library's own thread, which the run neither started nor picks.
    guest: Option<Guest>,
    /// Its number in a schedule, from 1: guests have none, so that one's arrival changes no
    /// recorded choice.
    number: u64,
}

/// The scheduler's state.
pub(crate) struct Core {
    rng: Rng,
    /// The run's seed, which a world's own streams (a ring's draws) mix into theirs.
    seed: u64,
    rule: TimeRule,
    timing: Timing,
    threads: Vec<Thread>,
    machines: Vec<String>,
    /// Each held mutex's holder, by the mutex's address.
    locks: BTreeMap<usize, Tid>,
    /// Each object a thread waited on or took, numbered from 1 in the order the run first met
    /// it: a report names an object by its number, which is the same in every run of a seed,
    /// as its address is not.
    objects: BTreeMap<FutexKey, usize>,
    /// Each cell being made: its word's address, the thread running its `init`, its value's type.
    cells: BTreeMap<usize, (Tid, &'static str)>,
    /// The events of every part joined to the run, in the order they fire.
    events: Vec<Box<dyn Events>>,
    /// The time the run started at.
    start: u64,
    /// The order waits were registered in.
    seq: u64,
    /// Choices made.
    points: u64,
    /// Points and applied events since time last moved.
    since_move: u64,
    /// The point of the last change.
    last_change: u64,
    choices: Vec<u8>,
    replay: Option<Replay>,
    cycles_fail: bool,
    stop: Option<Stop>,
    /// The thread that holds the token.
    running: Option<Tid>,
    /// The threads a replayed watchdog stop found, in place of the ones alive now.
    found: Option<Vec<(String, String)>>,
    /// What the run says of itself: cycles, forced moves beside a clock reader.
    notes: Vec<String>,
    forced_moves: u64,
    forced_beside_reader: u64,
    /// Time is the machine's.
    real: bool,
    /// The thread inside a real library's code.
    door: Option<Door>,
    /// How often the threads in a part's wait were told to look again.
    looks: u64,
    /// Whom the last choice was among: kept for its room.
    among: Vec<Tid>,
    /// The processes that die at a scheduling point of theirs still to come.
    dooms: Vec<Doom>,
    /// The machines whose software stands still.
    still: BTreeMap<MachineId, Still>,
}

struct Replay {
    recording: Recording,
    at: usize,
}

impl Core {
    /// The run's seed.
    pub(crate) const fn seed(&self) -> u64 {
        self.seed
    }
    pub(crate) fn new(config: Config) -> Self {
        Self {
            rng: Rng::new(config.seed),
            seed: config.seed,
            timing: Timing::new(&config.rule, config.start),
            rule: config.rule,
            threads: Vec::new(),
            machines: config.machines,
            locks: BTreeMap::new(),
            objects: BTreeMap::new(),
            cells: BTreeMap::new(),
            events: Vec::new(),
            start: config.start,
            seq: 0,
            points: 0,
            since_move: 0,
            last_change: 0,
            choices: Vec::new(),
            replay: config.replay.map(|recording| Replay { recording, at: 0 }),
            running: None,
            found: None,
            cycles_fail: config.cycles_fail,
            stop: None,
            notes: Vec::new(),
            forced_moves: 0,
            forced_beside_reader: 0,
            real: config.real,
            door: None,
            looks: 0,
            among: Vec::new(),
            dooms: Vec::new(),
            still: BTreeMap::new(),
        }
    }
    /// Joins a world's events to the run. The world's clock reads `clock_now`: a run that has
    /// not moved time yet starts there; after that the clock is brought to the run's time.
    pub(crate) fn add_events(&mut self, mut events: Box<dyn Events>, clock_now: u64) {
        if self.real {
            self.start = self.start.max(clock_now);
        } else if clock_now > self.now() && self.now() == self.start {
            self.timing = Timing::new(&self.rule, clock_now);
            for thread in &self.threads {
                self.timing.start(thread.home.machine);
            }
            self.mark_still();
            self.start = clock_now;
        }
        events.fire(self.now());
        self.events.push(events);
    }
    /// The names of the run's machines; none when a world is alone in it.
    pub(crate) fn machines(&self) -> &[String] {
        &self.machines
    }
    /// The holder was told something that depends on the time: it has read the clock.
    pub(crate) fn told_time(&mut self, me: Tid) {
        self.timing.read(me);
    }
    /// The time the run started at.
    pub(crate) fn started_at(&self) -> u64 {
        self.start
    }
    /// The time.
    pub(crate) fn now(&self) -> u64 {
        if self.real { machine::now() } else { self.timing.now() }
    }
    /// The latest instant time reaches.
    pub(crate) fn horizon(&self) -> u64 {
        if self.real { u64::MAX - 1 } else { self.timing.horizon() }
    }
    /// The choices made so far.
    pub(crate) fn points(&self) -> u64 {
        self.points
    }
    /// The choices made so far, as a schedule's entries.
    pub(crate) fn choices(&self) -> &[u8] {
        &self.choices
    }
    /// Why the run was stopped, if it was.
    pub(crate) fn stopped(&self) -> Option<&Stop> {
        self.stop.as_ref()
    }
    /// What the run noted of itself.
    pub(crate) fn notes(&self) -> &[String] {
        &self.notes
    }
    /// Each thread that has not ended and the call it is in, in the order they started.
    pub(crate) fn threads(&self) -> Vec<(String, String)> {
        if let Some(found) = &self.found {
            return found.clone();
        }
        let live = self.threads.iter().filter(|t| !matches!(t.state, State::Ended) && t.idle.is_none());
        let call = |t: &Thread| t.within.map_or_else(|| t.call.clone(), |entry| format!("{}, in a callback of {entry}", t.call));
        live.map(|t| (self.named(t), call(t))).collect()
    }

    /// A thread's name in what the run says: after its machine's, when the run lists them.
    fn named(&self, thread: &Thread) -> String {
        match thread.home.machine.place().and_then(|at| self.machines.get(at)) {
            Some(machine) => format!("{machine}/{}", thread.name),
            None => thread.name.clone(),
        }
    }

    /// A thread starts, runnable. The run's own thread is the first.
    pub(crate) fn spawn(&mut self, name: &str, home: Home) -> Tid {
        let t = self.timing.start(home.machine);
        self.threads.push(Thread {
            name: String::from(name),
            home,
            call: String::from("outside"),
            state: State::Runnable,
            woke: None,
            behind: Tids::default(),
            token: false,
            spin_until: None,
            recheck: false,
            words: None,
            futex_mask: u32::MAX,
            idle: None,
            within: None,
            guest: None,
            number: self.threads.iter().filter(|t| t.guest.is_none()).count() as u64 + 1,
        });
        debug_assert_eq!(t + 1, self.threads.len(), "the rule and the scheduler number threads alike");
        t
    }
    /// The first thread to hold the token: the run's own.
    #[cfg(test)]
    pub(crate) fn first(&mut self) -> Next {
        self.next()
    }
    /// The holder is in `call` from here.
    pub(crate) fn enter(&mut self, me: Tid, call: &str) {
        let shown = &mut self.threads[me].call;
        shown.clear();
        shown.push_str(call);
    }
    /// The holder reaches a scheduling point.
    pub(crate) fn point(&mut self, me: Tid, point: Point) -> Next {
        match point {
            Point::Plain => {}
            // It gives way: every thread that could run now runs before it does again.
            Point::Spin => self.nothing_yet(me),
            Point::ClockRead => self.timing.read(me),
            Point::Call(call) => self.timing.call(me, call),
        }
        self.next()
    }
    /// The holder looked and found nothing yet: a spin point, with the token kept.
    pub(crate) fn nothing_yet(&mut self, me: Tid) {
        self.timing.spin(me);
        let mut others = self.candidates();
        others.remove(me);
        self.threads[me].behind = others;
    }
    /// Whether the holder, blocked on a condition of its own, was chosen to look again.
    pub(crate) fn due_to_look(&self, me: Tid) -> bool {
        self.threads[me].recheck
    }
    /// A thread the machine never started has ended.
    pub(crate) fn abandon(&mut self, t: Tid) {
        self.threads[t].state = State::Ended;
        self.enter(t, "ended");
        self.timing.end(t);
    }
    /// The holder spins towards `deadline`, which is an event while it does; `None` ends the
    /// spin.
    pub(crate) fn spinning(&mut self, me: Tid, deadline: Option<u64>) {
        self.threads[me].spin_until = deadline.filter(|d| *d != u64::MAX);
    }
    /// The holder changed something another thread's next call could see: a word's value, or
    /// (`part`) a part's state.
    pub(crate) fn changed(&mut self, me: Option<Tid>, part: bool) {
        match me {
            Some(me) => self.timing.change(me),
            None => self.timing.happened(MachineSet::ALL),
        }
        self.last_change = self.points;
        if part {
            self.recheck(me.map_or(MachineSet::ALL, |me| self.reach(me)));
        }
    }
    /// The machines that what `t` does reaches.
    pub(crate) fn reach(&self, t: Tid) -> MachineSet {
        MachineSet::of(self.threads[t].home.machine)
    }
    /// Every thread on the machines of `on` that is blocked on a condition of its own looks again.
    pub(crate) fn recheck(&mut self, on: MachineSet) {
        self.looks += 1;
        for t in 0..self.threads.len() {
            let thread = &mut self.threads[t];
            if !on.reach(thread.home.machine) {
                continue;
            }
            let wanted = thread.idle.as_ref().is_none_or(|s| s.is_up());
            if matches!(thread.state, State::Blocked { wait: Wait::Recheck, .. }) && !thread.recheck && wanted {
                thread.recheck = true;
                thread.let_go();
                self.timing.look(t, true);
            }
        }
    }
    /// Wakes every thread on the machines of `on` that waits on a word which has changed.
    fn compare(&mut self, on: MachineSet, cause: Cause) {
        for t in 0..self.threads.len() {
            let thread = &self.threads[t];
            let Some(words) = &thread.words else { continue };
            let waits = matches!(thread.state, State::Blocked { wait: Wait::Words, .. });
            if waits && on.reach(thread.home.machine) && words.differ() {
                self.wake(t, Woke::Granted, cause);
            }
        }
    }
    /// The holder is about to wait for a change of `words`. `false` when one has changed already.
    ///
    /// # Safety
    ///
    /// [`Core::unwatch`] or the thread's end comes before the words' borrow ends.
    pub(crate) unsafe fn watch(&mut self, me: Tid, words: Words<'_>) -> bool {
        let same = !words.differ();
        // SAFETY: the caller's contract: either of the two drops what is kept here.
        self.threads[me].words = same.then(|| unsafe { words.kept() });
        same
    }
    /// The holder's wait on words is over.
    pub(crate) fn unwatch(&mut self, me: Tid) {
        self.threads[me].words = None;
    }
    /// The holder blocks until `deadline`.
    pub(crate) fn block(&mut self, me: Tid, wait: Wait, deadline: u64) -> Next {
        self.seq += 1;
        match wait {
            Wait::Lock(at) | Wait::Condvar(at) | Wait::Barrier(at) => self.met(FutexKey::Private(at)),
            Wait::Futex(word) => self.met(word),
            _ => {}
        }
        self.threads[me].state = State::Blocked { wait, deadline, seq: self.seq };
        self.threads[me].woke = None;
        self.unyield(me);
        let edge = if self.holder(wait).is_some() { Edge::Named } else { Edge::Unnamed };
        self.timing.block(me, edge);
        self.cycle_through(me);
        if wait == Wait::WorldEnd {
            self.wake_world_end();
        }
        self.next()
    }
    /// The run meets the object at `at`: it is numbered, if it was not.
    pub(super) fn met(&mut self, at: FutexKey) {
        let next = self.objects.len() + 1;
        self.objects.entry(at).or_insert(next);
    }
    /// The holder looked again and its condition does not hold: it stays blocked.
    pub(crate) fn recheck_failed(&mut self, me: Tid) -> Next {
        if self.threads[me].recheck {
            self.threads[me].recheck = false;
            self.timing.look(me, false);
        }
        self.next()
    }
    /// The holder looked again and its condition holds: its wait is over.
    pub(crate) fn recheck_held(&mut self, me: Tid) {
        self.threads[me].recheck = false;
        self.threads[me].state = State::Runnable;
        self.threads[me].woke = Some(Woke::Granted);
        self.timing.wake(me, Cause::Thread);
    }
    /// How the holder's last wait ended.
    pub(crate) fn woke(&mut self, me: Tid) -> Woke {
        self.threads[me].woke.take().unwrap_or(Woke::Granted)
    }
    /// The holder ends.
    pub(crate) fn end(&mut self, me: Tid) -> Next {
        self.gone(me);
        if self.threads.iter().all(Thread::is_gone) {
            // The run is over, with no report: every thread ended.
            return Next::Stop;
        }
        self.next()
    }

    /// Thread `me` has ended: what it held is free, and who waited for its end goes on.
    fn gone(&mut self, me: Tid) {
        self.threads[me].state = State::Ended;
        self.threads[me].words = None;
        self.enter(me, "ended");
        self.unyield(me);
        self.timing.end(me);
        self.locks.retain(|_, holder| *holder != me);
        self.cells.retain(|_, (maker, _)| *maker != me);
        for t in 0..self.threads.len() {
            if matches!(self.threads[t].state, State::Blocked { wait: Wait::Join(of), .. } if of == me) {
                self.wake(t, Woke::Granted, Cause::Thread);
            }
        }
        self.wake_world_end();
    }
    /// The threads the next choice is among: the runnable ones, and those due to look again, on a
    /// machine that does not stand still; not those at rest, unless everybody is.
    fn candidates(&self) -> Tids {
        let resting = self.timing.resting();
        let (mut all, mut awake) = (Tids::default(), Tids::default());
        for (t, thread) in self.threads.iter().enumerate() {
            let can = thread.guest.is_none() && (matches!(thread.state, State::Runnable) || thread.recheck);
            if can && !self.timing.is_still(t) {
                all.insert(t);
                if !self.timing.at_rest(resting, t) {
                    awake.insert(t);
                }
            }
        }
        if self.real || awake.is_empty() { all } else { awake }
    }
    /// No thread waits behind `t` any more: it was chosen, or cannot run.
    fn unyield(&mut self, t: Tid) {
        for thread in &mut self.threads {
            thread.behind.remove(t);
        }
    }
    /// A blocked thread becomes runnable.
    fn wake(&mut self, t: Tid, woke: Woke, cause: Cause) {
        let thread = &mut self.threads[t];
        thread.recheck = false;
        thread.words = None;
        thread.state = State::Runnable;
        thread.woke = Some(woke);
        thread.let_go();
        self.timing.wake(t, cause);
    }
    /// Draws one of `among`, or reads it from the recording; `None` when the recording names a
    /// thread that is not among them, or has ended: the run is stopped. On the machine's clock
    /// the run goes on from its seed there, and says so once.
    ///
    /// `None` too once the run is stopped: a thread that unwinds lets go of its locks, and whom
    /// they go to is no part of the run. It would be in the recording only if the thread came to
    /// it before the recording was read, and a replay would stop short of it or not, by chance.
    fn choose(&mut self, among: &[Tid]) -> Option<Tid> {
        if self.stop.is_some() {
            return None;
        }
        if self.real {
            return Some(self.choose_real(among));
        }
        let chosen = match &mut self.replay {
            None => among[self.rng.below(among.len())],
            Some(replay) => match take_choice(&replay.recording.entries, replay.at) {
                Some((number, next)) => {
                    replay.at = next;
                    match among.iter().copied().find(|t| self.threads[*t].number == number) {
                        Some(t) => t,
                        None => {
                            self.stop_with(StopKind::Departed, format!("the replay departed after point {}", self.points));
                            return None;
                        }
                    }
                }
                None => {
                    let why = if replay.recording.cut_off {
                        "the recording was cut off"
                    } else {
                        "the replay ran past the recording's last point"
                    };
                    self.stop_with(StopKind::RecordingEnded, format!("{why} after point {}", self.points));
                    return None;
                }
            },
        };
        put_choice(&mut self.choices, self.threads[chosen].number);
        self.points += 1;
        self.since_move += 1;
        // The last choice of a run the watchdog stopped: the replay stops here, as it did.
        if let Some(replay) = &mut self.replay
            && replay.at == replay.recording.entries.len()
            && replay.recording.watchdog.as_ref().is_some_and(|stop| stop.point == self.points)
        {
            self.found = Some(mem::take(&mut replay.recording.threads));
            self.stop = replay.recording.watchdog.take();
            return None;
        }
        Some(chosen)
    }
    /// Moves time as far as the rule says, then chooses the next thread.
    fn next(&mut self) -> Next {
        if let Some(gives) = self.running {
            self.compare(self.reach(gives), Cause::Thread);
        }
        if !self.settle() {
            return Next::Stop;
        }
        let candidates = self.candidates();
        if self.real && candidates.is_empty() {
            self.running = None;
            return Next::Idle;
        }
        debug_assert!(!candidates.is_empty(), "time stays where it is only for somebody who can run");
        // A thread behind one that has come to rest since does not wait for it.
        let mut among = mem::take(&mut self.among);
        among.clear();
        among.extend(candidates.iter().filter(|t| !self.threads[*t].behind.meets(&candidates)));
        if among.is_empty() {
            among.extend(candidates.iter());
        }
        let chosen = self.choose(&among);
        self.among = among;
        match chosen {
            Some(t) => {
                self.running = Some(t);
                self.unyield(t);
                Next::Run(t)
            }
            None => Next::Stop,
        }
    }
}

#[cfg(test)]
mod tests;
