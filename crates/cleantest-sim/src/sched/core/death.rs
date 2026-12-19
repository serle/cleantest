//! A process of the run dies: its threads end wherever they stand, and one doomed to die at a
//! point is told when it comes.

use std::{sync::Arc, vec::Vec};

use super::{Core, State, Tid};

/// What a doomed process's thread does at its last point.
type Act = Arc<dyn Fn() + Send + Sync>;

/// A process that dies at a scheduling point of its threads.
pub(super) struct Doom {
    process: u64,
    /// How many of its points are left, the last included.
    left: u64,
    act: Act,
}

impl Core {
    /// Ends every thread at home in `process` but `me`, and answers which.
    pub(crate) fn kill(&mut self, process: u64, me: Tid) -> Vec<Tid> {
        self.dooms.retain(|d| d.process != process);
        let theirs = |t: &Tid| *t != me && self.threads[*t].home.process == process && !matches!(self.threads[*t].state, State::Ended);
        let killed: Vec<Tid> = (0..self.threads.len()).filter(theirs).collect();
        for t in &killed {
            self.gone(*t);
            let thread = &mut self.threads[*t];
            (thread.recheck, thread.spin_until, thread.idle) = (false, None, None);
        }
        killed
    }
    /// Makes `process` run `act` at the `nth` point its threads pass from here.
    pub(crate) fn doom(&mut self, process: u64, nth: u64, act: Act) {
        self.dooms.push(Doom { process, left: nth, act });
    }
    /// Counts a point `me` is about to pass: what its process does there, when it is its last.
    pub(crate) fn due(&mut self, me: Tid) -> Option<Act> {
        if self.dooms.is_empty() {
            return None;
        }
        let process = self.threads[me].home.process;
        let i = self.dooms.iter().position(|d| d.process == process)?;
        self.dooms[i].left = self.dooms[i].left.saturating_sub(1);
        (self.dooms[i].left == 0).then(|| self.dooms.remove(i).act)
    }
    /// Lets go of the parts' events: the run has ended.
    pub(crate) fn drop_events(&mut self) {
        self.events.clear();
    }
}
