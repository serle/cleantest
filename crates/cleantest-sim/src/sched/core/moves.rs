//! Moving time: asking the rule, applying a move, waking what is due, and the reports that end
//! a run that cannot go on.

use core::time::Duration;
use std::{format, string::String, vec::Vec};

use cleantest_report::duration::show;
use worldports::Timestamp;

use super::{Core, Shown, State, Wait, Woke};
use crate::sched::{
    place::{Fired, MachineId, MachineSet},
    timing::{Cause, Move},
};

/// Why the scheduler ended a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopKind {
    /// A cycle of waits none of which can end, or no runnable thread and nothing pending.
    Deadlock,
    /// Every runnable thread polls and nothing can move time.
    Livelock,
    /// Too many points since time last moved.
    Budget,
    /// No runnable thread, and the next event lies past the horizon.
    Horizon,
    /// A cycle of waits, in a run that ends at any.
    Cycle,
    /// The thread that held the token made no world call for the watchdog's bound of real
    /// time: it is blocked outside the world, or computes.
    Outside,
    /// Scheduling points passed for the watchdog's bound of real time and time never moved.
    Stalled,
    /// The sweep's wall limit of real time was spent while the run went on.
    WallLimit,
    /// One call stayed inside a real library for the run's `call_limit`.
    CallLimit,
    /// A replay's recorded choice could not be made.
    Departed,
    /// A replay reached the end of its recording.
    RecordingEnded,
}

/// A run the scheduler ended, with its report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stop {
    pub(crate) kind: StopKind,
    pub(crate) report: String,
    /// The point it was stopped at.
    pub(crate) point: u64,
}

/// Points with no change before the budget's report says "no change".
const NO_CHANGE_WINDOW: u64 = 10_000;
/// Notes kept of forced moves beside a clock reader; the rest are counted.
const NOTES_KEPT: usize = 64;

/// What the watchdog saw of a run over its bound of real time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stalled {
    /// No scheduling point passed.
    NoPoint,
    /// Points passed, and time did not move.
    NoMove,
    /// The sweep's wall limit was spent.
    WallLimit,
    /// The token's holder stayed inside a real library.
    InCall,
}

/// A bound of the watchdog's, as its report says it: `10 s`, `300 ms`.
fn shown(bound: Duration) -> String {
    if bound.subsec_nanos() == 0 {
        format!("{} s", bound.as_secs())
    } else {
        format!("{} ms", bound.as_millis())
    }
}

impl Core {
    /// The watchdog ends the run: `after` of real time passed as `saw` says.
    pub(crate) fn stall(&mut self, saw: Stalled, after: Duration) {
        let after = shown(after);
        match (saw, self.running) {
            (Stalled::NoPoint, Some(t)) => {
                let name = self.named(&self.threads[t]);
                self.enter(t, "outside");
                self.stop_with(
                    StopKind::Outside,
                    format!("`{name}` made no world call for {after} of real time: it is blocked outside the world (a lock, a channel or a call the world does not own), or computes without a scheduling point"),
                );
            }
            (Stalled::InCall, Some(t)) => {
                let what = self.call_too_long(t, &after);
                self.stop_with(StopKind::CallLimit, what);
            }
            (Stalled::WallLimit, _) => self.stop_with(StopKind::WallLimit, format!("the sweep's wall limit of real time was spent at point {}", self.points)),
            _ => self.stop_with(
                StopKind::Stalled,
                format!(
                    "time has not moved for {after} of real time, over {} scheduling points: threads that work or store on every pass with nothing due (a `spin_hint` in a waiting loop lets time move)",
                    self.since_move
                ),
            ),
        }
    }
    /// Ends the run with a report: the kind's text, then every thread and what it waits on.
    pub(super) fn stop_with(&mut self, kind: StopKind, what: String) {
        if self.stop.is_some() {
            return;
        }
        let mut report = what;
        for at in (0..=self.machines().len()).map(|n| n.checked_sub(1)) {
            if let Some(at) = at {
                report.push_str(&self.machine_line(at));
            }
            self.threads_of(at, &mut report);
        }
        for said in self.events.iter().filter_map(|e| e.says()) {
            report.push_str(&format!("\n  links: {said}"));
        }
        for note in self.notes.iter().filter(|note| note.starts_with("cycle")) {
            report.push_str(&format!("\n  {note}"));
        }
        if self.real {
            report.push_str(&format!("\n  clock: the machine's, {} ns into the run", self.now().saturating_sub(self.start)));
        } else {
            report.push_str(&format!("\n  clock: t+{} ns; {}", self.now(), self.rule));
        }
        if self.forced_moves > 0 {
            report.push_str(&format!("\n  forced moves: {}, of them {} beside a clock reader", self.forced_moves, self.forced_beside_reader));
        }
        self.stop = Some(Stop { kind, report, point: self.points });
    }
    /// Every thread of the machine at place `at`, and what it waits on; with `None`, every thread
    /// of no machine.
    fn threads_of(&self, at: Option<usize>, report: &mut String) {
        let its = |(_, thread): &(usize, &super::Thread)| thread.home.machine.place() == at;
        for (t, thread) in self.threads.iter().enumerate().filter(its) {
            let reads = if self.timing.is_reader(t) { ", a clock reader" } else { "" };
            let state = match thread.state {
                State::Ended => continue,
                State::Runnable if thread.guest.is_some() => format!("a library's own thread, in `{}`", thread.call),
                State::Runnable => format!("runnable, in `{}`{reads}", thread.call),
                State::Blocked { wait, deadline, .. } => {
                    let until = if deadline > self.horizon() {
                        String::from("no deadline before the horizon")
                    } else {
                        format!("deadline {deadline} ns")
                    };
                    format!("in `{}`, waiting for {} ({until})", thread.call, self.waits_on(wait))
                }
            };
            report.push_str(&format!("\n  `{}`: {state}", self.named(thread)));
        }
    }
    /// The machine at place `at`, with what its clock shows now.
    fn machine_line(&self, at: usize) -> String {
        let shown = self.events.iter().find_map(|e| e.clock().filter(|(machine, _)| machine.place() == Some(at)));
        let its = match shown {
            Some((_, Shown::At(t))) => format!(", at {} of its clock", show(t - Timestamp::ZERO)),
            Some((_, Shown::OffSince(t))) => format!(", without power since {}", show(Duration::from_nanos(t))),
            None => String::new(),
        };
        format!("\n  machine `{}`{its}{}", self.machines()[at], self.says_still(MachineId::at(at)))
    }
    /// The earliest pending event: a blocked thread's deadline, a spin's, a part's, the end of
    /// a machine's pause. `of_parts` is the parts' earliest.
    fn next_event(&self, of_parts: Option<u64>) -> Option<u64> {
        let now = self.now();
        let of_thread = |thread: &super::Thread| match thread.state {
            State::Blocked { deadline, .. } if deadline != u64::MAX => Some(deadline),
            State::Runnable => thread.spin_until.filter(|d| *d > now),
            _ => None,
        };
        let threads = self.threads.iter().filter_map(of_thread).min();
        [threads, of_parts, self.next_to_go_on()].into_iter().flatten().min()
    }
    /// Asks every part to apply what is due by `now`, in their order; returns how many events that
    /// was. Who waits on a machine one of them reached looks again.
    fn fire(&mut self, now: u64) -> u64 {
        let fired = self.events.iter_mut().map(|e| e.fire(now)).fold(Fired::default(), Fired::and);
        if fired.events > 0 {
            let on = MachineSet::from(fired);
            self.since_move += fired.events;
            self.timing.happened(on);
            self.recheck(on);
            self.compare(on, Cause::Event);
        }
        fired.events
    }
    /// Applies the parts' events that are due at the present instant: an event a thread's own
    /// call registered for now is delivered at that call's end, by no move of time. Returns the
    /// parts' earliest event from there.
    fn deliver_due(&mut self) -> Option<u64> {
        let next = self.next_of_parts();
        if next.is_none_or(|at| at > self.now()) {
            return next;
        }
        self.fire(self.now());
        self.next_of_parts()
    }
    /// Moves time while the rule says so. `false`: the run is stopped.
    pub(super) fn settle(&mut self) -> bool {
        loop {
            if self.stop.is_some() {
                return false;
            }
            let of_parts = self.deliver_due();
            if self.real {
                // Nothing moves the machine's clock, and no count of points bounds a run on it.
                return true;
            }
            if self.since_move >= self.rule.max_unyielding {
                let kind = if self.points.saturating_sub(self.last_change) >= NO_CHANGE_WINDOW.min(self.rule.max_unyielding) {
                    "no change in the last 10,000 points: a loop that passes no spin point (a `spin_hint` in it lets time move), or a lone loop on the clock (`clock.sleep_by`, or `spin_until_by` for a latency spin)"
                } else {
                    "changes without the clock moving: threads that store on every pass with nothing due, or work longer than the budget (raise `threads: { max_unyielding: .. }` if the work is real)"
                };
                self.stop_with(StopKind::Budget, format!("the budget: {} points since time last moved. {kind}", self.since_move));
                return false;
            }
            let made = self.timing.decide(self.next_event(of_parts));
            match made {
                Move::Stay => return true,
                Move::Quiet { .. } | Move::Forced { .. } => {
                    if !self.apply(made) {
                        return true;
                    }
                }
                Move::Dead => self.stop_with(StopKind::Deadlock, String::from("deadlock: no thread is runnable and nothing is pending")),
                Move::PastHorizon => {
                    let next = self.next_event(of_parts).unwrap_or(u64::MAX);
                    self.stop_with(
                        StopKind::Horizon,
                        format!("the horizon: no thread is runnable, and the next event (at {next} ns) lies past it. Raise `clock: {{ horizon: .. }}` if the wait is real"),
                    );
                }
                Move::Livelock { at_horizon } => {
                    let why = if at_horizon { "time has reached the horizon, and" } else { "nothing is due, and" };
                    self.stop_with(
                        StopKind::Livelock,
                        format!(
                            "livelock: every runnable thread polls, {why} nothing changed for {} spin points. Raise `clock: {{ stuck_after: .. }}` for a longer spin",
                            self.rule.stuck_after
                        ),
                    );
                }
            }
        }
    }
    /// Makes a move the rule answered: sets the time, applies the parts' events and wakes every
    /// wait that is due. `false` when the move had no length and found nothing to do.
    fn apply(&mut self, made: Move) -> bool {
        let from = self.now();
        self.timing.apply(made);
        let now = self.now();
        let mut did = now > from;
        if did {
            self.since_move = 0;
        }
        if let Move::Forced { left, beside_reader, .. } = made {
            self.forced_moves += 1;
            if beside_reader {
                self.forced_beside_reader += 1;
                if self.notes.len() < NOTES_KEPT {
                    self.notes.push(format!(
                        "a forced move to {now} ns beside a clock reader ({left} ns of it kept): deadlines in variables inside it were all seen at its end"
                    ));
                }
            }
        }
        let fired = self.fire(now);
        did |= fired > 0;
        did |= self.go_on_by(now);
        for t in 0..self.threads.len() {
            let thread = &self.threads[t];
            if matches!(thread.state, State::Runnable) && thread.spin_until.is_some_and(|until| from < until && until <= now) {
                self.timing.spin_over(t);
            }
        }
        let mut due: Vec<(u64, usize, bool)> = self
            .threads
            .iter()
            .enumerate()
            .filter_map(|(t, thread)| match thread.state {
                State::Blocked { wait, deadline, seq } if deadline <= now => Some((seq, t, wait == Wait::Advance)),
                _ => None,
            })
            .collect();
        due.sort_unstable();
        let mut woken = 0;
        for (_, t, _) in due.iter().filter(|(.., advance)| !advance) {
            self.wake(*t, Woke::TimedOut, Cause::Event);
            woken += 1;
        }
        // An advance is woken last at its instant: only by a move that wakes nothing else.
        if woken == 0 && fired == 0 {
            for (_, t, _) in due.iter().filter(|(.., advance)| *advance) {
                self.wake(*t, Woke::Granted, Cause::Event);
                woken += 1;
            }
        }
        did || woken > 0
    }
}
