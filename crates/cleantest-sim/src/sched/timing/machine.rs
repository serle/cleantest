//! One machine of a run, as the rule of time sees it: it rests as a whole, and steps a clock of
//! its own.
//!
//! ```text
//!      ┌───────┐  every thread of it is blocked, or looked in vain twice over  ┌─────────┐
//!      │ AWAKE │ ────────────────────────────────────────────────────────────► │ RESTING │
//!      └───────┘ ◄──────────────────────────────────────────────────────────── └─────────┘
//!                  something happened on it · its clock's next step came ·
//!                  a thread of it left its loop
//! ```
//!
//! A run that lists no machine is one of them, [`MachineId::NONE`].

use std::vec::Vec;

use super::{Thread, step_len};
use crate::sched::place::{MachineId, MachineSet};

/// What the rule keeps of one machine.
#[derive(Clone, Copy, Debug)]
struct Machine {
    /// The instant its steps last started.
    steps_started: u64,
    /// The instant it last woke, or its steps last started: its next step is counted from there.
    woke: u64,
    /// Its software stands still: none of its threads moves.
    still: bool,
}

impl Machine {
    const fn at(now: u64) -> Self {
        Self {
            steps_started: now,
            woke: now,
            still: false,
        }
    }
}

/// The machines of a run.
#[derive(Debug)]
pub(super) struct Clocks {
    first_step: u64,
    shift: u32,
    /// By their number; [`MachineId::NONE`] is the first.
    machines: Vec<Machine>,
}

impl Clocks {
    pub(super) const fn new(first_step: u64, shift: u32) -> Self {
        Self {
            first_step,
            shift,
            machines: Vec::new(),
        }
    }
    /// Makes room for machine `id`, which starts at `now`.
    pub(super) fn meet(&mut self, id: MachineId, now: u64) {
        while self.machines.len() <= id.number() {
            self.machines.push(Machine::at(now));
        }
    }
    /// The machines of `on` woke at `now`.
    pub(super) fn woke(&mut self, on: MachineSet, now: u64) {
        for machine in self.machines.iter_mut().zip(0..).filter(|(_, n)| on.reach(MachineId::numbered(*n))).map(|(machine, _)| machine) {
            machine.woke = now;
        }
    }
    /// The steps of the machines of `on` start again at `now`.
    pub(super) fn start_again(&mut self, on: MachineSet, now: u64) {
        for machine in self.machines.iter_mut().zip(0..).filter(|(_, n)| on.names(MachineId::numbered(*n))).map(|(machine, _)| machine) {
            (machine.steps_started, machine.woke) = (now, now);
        }
    }
    /// The steps of `id` alone start again at `now`.
    pub(super) fn start_own(&mut self, id: MachineId, now: u64) {
        let machine = &mut self.machines[id.number()];
        (machine.steps_started, machine.woke) = (now, now);
    }
    /// Whether the software of `id` stands still.
    pub(super) fn is_still(&self, id: MachineId) -> bool {
        self.machines[id.number()].still
    }
    pub(super) fn set_still(&mut self, id: MachineId, still: bool) {
        self.machines[id.number()].still = still;
    }
    /// The instant of `id`'s next step: the wait so far times the growth after it last woke.
    pub(super) fn next_step(&self, id: MachineId) -> u64 {
        let Machine { steps_started, woke, .. } = self.machines[id.number()];
        woke.saturating_add(step_len(woke, steps_started, self.first_step, self.shift))
    }
}

/// The machines that rest, given every thread of the run: those where nobody is due to look, and
/// each thread that may move has looked in vain twice over.
pub(super) fn resting(threads: &[Thread], idle_after: u32) -> Resting {
    let busy = |t: &&Thread| t.looks() || t.moves() && !t.in_vain(idle_after);
    Resting {
        awake: threads.iter().filter(busy).fold(0, |awake, t| awake | 1 << t.machine.number()),
    }
}

/// Which machines rest, at one point of the run.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Resting {
    awake: u64,
}

impl Resting {
    /// Whether `t` is no candidate for the token: its machine rests, and it has had its glance.
    pub(super) fn holds(self, t: &Thread) -> bool {
        self.awake & 1 << t.machine.number() == 0 && !t.glance
    }
}
