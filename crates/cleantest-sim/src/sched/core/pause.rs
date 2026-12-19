//! A machine whose software stands still: its threads have no turn, and the run goes on without
//! them.
//!
//! ```text
//!   its threads    no candidates, and nobody that time waits for
//!   their waits    end as any do, by an event or a deadline: who is let go is chosen afterwards
//!   its events     its clock's, its network's, its cards': come when they are due
//!   the end        an event of the run
//! ```
//!
//! Who may move is one mark a thread, which the rule of time keeps and [`Core::candidates`] asks.

use core::time::Duration;
use std::{format, string::String};

use cleantest_report::duration::show;

use super::Core;
use crate::sched::place::MachineId;

/// A machine that stands still.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Still {
    since: u64,
    /// When it goes on by itself; `None`: when it is told to.
    until: Option<u64>,
}

impl Core {
    /// The software of `machine` stands still from here until `until`, or until
    /// [`go_on`](Self::go_on). One that stands still already goes on at the later of the two ends.
    ///
    /// The holder, when it is at home there, has the rest of its turn.
    pub(crate) fn stand_still(&mut self, machine: MachineId, until: Option<u64>) {
        let now = self.now();
        let still = self.still.entry(machine).or_insert(Still { since: now, until: Some(now) });
        still.until = still.until.zip(until).map(|(one, other)| one.max(other));
        self.timing.stand_still(machine, true);
    }
    /// The software of `machine` goes on, if it stood still.
    pub(crate) fn go_on(&mut self, machine: MachineId) {
        if self.still.remove(&machine).is_some() {
            self.timing.stand_still(machine, false);
        }
    }
    /// The earliest instant at which a machine goes on by itself.
    pub(super) fn next_to_go_on(&self) -> Option<u64> {
        self.still.values().filter_map(|still| still.until).min()
    }
    /// Lets every machine go on whose time to stand still is up at `now`, and says whether one was.
    pub(super) fn go_on_by(&mut self, now: u64) -> bool {
        let mut any = false;
        while let Some(machine) = self.still.iter().find(|(_, still)| still.until.is_some_and(|until| until <= now)).map(|(machine, _)| *machine) {
            self.go_on(machine);
            any = true;
        }
        any
    }
    /// Marks the threads of every still machine again, for a rule of time that was made anew.
    pub(super) fn mark_still(&mut self) {
        for machine in self.still.keys() {
            self.timing.stand_still(*machine, true);
        }
    }
    /// What a report says of `machine`, when it stands still.
    pub(super) fn says_still(&self, machine: MachineId) -> String {
        let Some(Still { since, until }) = self.still.get(&machine) else { return String::new() };
        let end = until.map_or_else(|| String::from("nothing lets it go on"), |until| format!("until {}", show(Duration::from_nanos(until))));
        format!(", standing still since {}, {end}", show(Duration::from_nanos(*since)))
    }
}
