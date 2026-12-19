//! A machine whose software stands still: a page fault that takes a second, a debugger, a virtual
//! machine that is being moved.
//!
//! ```text
//!   its programs   have no turn, and wake to everything at once
//!   its clock      goes on, and so do its kernel and its cards: sockets fill, TCP acknowledges
//! ```

use core::time::Duration;
use std::string::String;

use super::SimCluster;
use crate::sched::{
    core::Point,
    place::MachineId,
    run::{self, with_core},
};

impl SimCluster {
    /// Makes the programs of `machine` stand still for `lasts` of the run's time, or until it is
    /// [resumed](Self::resume). A machine that stands still already goes on at the later of the two
    /// ends; one that is down does nothing as it is.
    ///
    /// A thread of the machine itself stands still before this returns.
    ///
    /// # Panics
    ///
    /// When there is no such machine, and on a thread of no run.
    #[track_caller]
    pub fn pause(&self, machine: &str, lasts: Option<Duration>) {
        let id = MachineId::at(self.place(machine));
        if self.machine(machine).world().process().machine.clock.off_since().is_some() {
            return;
        }
        let nanos = |lasts: Duration| u64::try_from(lasts.as_nanos()).unwrap_or(u64::MAX);
        let done = with_core(|core, _| {
            // An end further off than any run reaches is none.
            core.stand_still(id, lasts.and_then(|lasts| core.now().checked_add(nanos(lasts))));
        });
        assert!(done.is_some(), "`pause` of `{machine}` on a thread of no run");
        self.noted(machine, "pause");
        run::point(Point::Plain, "cluster.pause");
    }

    /// Lets the programs of `machine` go on, if they stood still.
    ///
    /// # Panics
    ///
    /// When there is no such machine, and on a thread of no run.
    #[track_caller]
    pub fn resume(&self, machine: &str) {
        let id = MachineId::at(self.place(machine));
        let done = with_core(|core, _| core.go_on(id));
        assert!(done.is_some(), "`resume` of `{machine}` on a thread of no run");
        self.noted(machine, "resume");
        run::point(Point::Plain, "cluster.resume");
    }

    fn noted(&self, machine: &str, what: &str) {
        self.machine(machine).world().process().journal.record_text("machine", what, String::new());
    }
}
