//! Where the parts of a run belong: the machine of a thread, and the machines an event reached.
//!
//! ```text
//!   a run with no declared machine     every thread and event is of `MachineId::NONE`
//!   a run of `a` and `b`               `a` is 1, `b` is 2; the run's own thread is of none
//! ```

/// A machine of a run: its place in the run's list, from 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct MachineId(u8);

impl MachineId {
    /// No machine: the run's own thread, and everything in a run that lists none.
    pub(crate) const NONE: Self = Self(0);
    /// The most machines a run has: each is a bit of [`Fired::machines`], beside the one for all.
    pub(crate) const MOST: usize = 63;

    /// The machine at `place` in the run's list, from 0.
    ///
    /// # Panics
    ///
    /// Past [`MOST`](Self::MOST) machines.
    pub(crate) fn at(place: usize) -> Self {
        assert!(place < Self::MOST, "a run has at most {} machines", Self::MOST);
        Self(u8::try_from(place + 1).expect("invariant: the most fits"))
    }
    /// Its number: 0 for none.
    pub(crate) const fn number(self) -> usize {
        self.0 as usize
    }
    /// The machine of number `n`, or none.
    pub(crate) const fn numbered(n: u8) -> Self {
        Self(n)
    }
    /// Its place in the run's list, from 0.
    pub(crate) fn place(self) -> Option<usize> {
        usize::from(self.0).checked_sub(1)
    }
}

/// Where a thread is at home.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Home {
    /// The number of its process; 0 for none.
    pub(crate) process: u64,
    pub(crate) machine: MachineId,
}

impl Home {
    pub(crate) const NONE: Self = Self { process: 0, machine: MachineId::NONE };
}

/// What a source of events did when time reached an instant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Fired {
    /// How many events were due.
    pub(crate) events: u64,
    /// The machines they reached, a bit each by their number; bit 0 is every machine.
    pub(crate) machines: u64,
}

impl Fired {
    /// `events` events of `machine`; of every machine when it is none. None of them reaches
    /// nobody.
    pub(crate) const fn on(machine: MachineId, events: u64) -> Self {
        Self {
            events,
            machines: if events == 0 { 0 } else { 1 << machine.0 },
        }
    }
    /// What both did.
    pub(crate) const fn and(self, other: Self) -> Self {
        Self {
            events: self.events + other.events,
            machines: self.machines | other.machines,
        }
    }
}

/// Some of a run's machines. The run's own thread is on none, and may wait for any: so whatever
/// reaches a machine reaches it too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MachineSet(u64);

impl MachineSet {
    pub(crate) const ALL: Self = Self(1);

    /// The machines that something done on `machine` reaches: every one, when it is none.
    pub(crate) const fn of(machine: MachineId) -> Self {
        Self(1 << machine.0)
    }
    /// `machine` by itself, also when it is none.
    pub(crate) const fn only(machine: MachineId) -> Self {
        Self((1 << machine.0) & !1)
    }
    /// Whether `machine` is one of them, or is none.
    pub(crate) const fn reach(self, machine: MachineId) -> bool {
        machine.0 == 0 || self.names(machine)
    }
    /// Whether `machine` is one of them.
    pub(crate) const fn names(self, machine: MachineId) -> bool {
        self.0 & (1 | 1 << machine.0) != 0
    }
}

impl From<Fired> for MachineSet {
    fn from(fired: Fired) -> Self {
        Self(fired.machines)
    }
}
