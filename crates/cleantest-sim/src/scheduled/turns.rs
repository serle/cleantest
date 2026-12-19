//! The instants of a world's parts that move only inside their caller's calls: a ring's
//! completions, and a declared program's output and end. A thread that polls such a part must
//! see time reach the next of them, so each is an event of the run's, which changes nothing by
//! itself: the next call finds what it brought.
//!
//! ```text
//!   ring_next ─► nothing yet: a spin point ─► time moves to the earliest event
//!        ▲                                    (this ring's completion, at t+4.8 us)
//!        └──────────── the completion is due ◄──────────┘
//! ```

use worldports::Timestamp;

use crate::{
    Process, SimClock,
    os::ring::Faces,
    processes::Children,
    sched::{
        core::Events,
        place::{Fired, MachineId},
    },
};

/// The instants of one world's rings and children, as events of the run it joined.
pub(super) struct Turns {
    rings: Faces,
    children: Children,
    clock: SimClock,
    /// Every instant up to here has been told.
    seen: Timestamp,
}

impl Turns {
    /// The instants of `process`'s parts past `now`.
    pub(super) fn of(process: &Process, now: Timestamp) -> Self {
        Self {
            rings: process.rings.faces().clone(),
            children: process.started.clone(),
            clock: process.machine.clock.clone(),
            seen: now,
        }
    }
    fn earliest(&self) -> Option<Timestamp> {
        // Its machine may have booted since, and its time begun again.
        let seen = self.seen.min(self.clock.now_unobserved());
        [self.rings.turns(seen), self.children.turns(seen)].into_iter().flatten().min()
    }
}

impl Events for Turns {
    fn next(&self) -> Option<u64> {
        self.earliest().map(Timestamp::as_nanos)
    }
    fn fire(&mut self, now: u64) -> Fired {
        let mut fired = 0;
        while let Some(at) = self.earliest().filter(|at| at.as_nanos() <= now) {
            self.seen = at;
            fired += 1;
        }
        Fired::on(MachineId::NONE, fired)
    }
}
