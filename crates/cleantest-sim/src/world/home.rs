//! Which world a thread is at home in: the one whose process started it, set as the thread starts
//! and inherited by every thread it starts.
//!
//! ```text
//!  the test's own thread          no home: it may reach every world
//!    └─ w.threads().spawn ──▶     at home in `w`
//!         └─ any spawn ──▶        at home in `w` too
//! ```
//!
//! A call that names no world (a C library's) is its thread's home's, and a thread at home in one
//! world reaches no other: two processes share no handle.

use core::{
    cell::{Cell, RefCell},
    panic::Location,
};
use std::{
    format,
    string::ToString as _,
    sync::{Arc, Weak},
    thread_local,
};

use cleantest_machine::CpuList;

use super::{Inner, Process, keys};
use crate::{
    os::declined_panic,
    sched::place::{self, MachineId},
};

/// Set in [`STANCE`] while the thread is inside a fake's own call.
const QUIET: u64 = 1 << 63;

/// Set in [`STANCE`] of a thread that has cut a machine's power: its calls may be of one that is
/// still without.
const WARY: u64 = 1 << 62;

/// The rest of a stance: a process's number.
const NUMBER: u64 = !(QUIET | WARY);

thread_local! {
    /// What a call asks first, in one word: the number of the process the thread is at home in, 0
    /// for none, with [`QUIET`] and [`WARY`].
    static STANCE: Cell<u64> = const { Cell::new(0) };
    /// The affinity the thread started with, when the one that started it had set or inherited one.
    static AFFINITY: RefCell<Option<CpuList>> = const { RefCell::new(None) };
    static HOME: RefCell<Weak<Inner>> = const { RefCell::new(Weak::new()) };
    static MACHINE: Cell<MachineId> = const { Cell::new(MachineId::NONE) };
}

/// Whether a call of process `number` is not an ordinary one: the thread is inside a fake's own
/// call, or at home elsewhere.
pub(super) fn is_unusual(number: u64) -> bool {
    let stance = STANCE.get();
    // Not `&&`: one branch for the caller, whatever the stance.
    (stance != 0) & (stance != number)
}

/// The number of the process the calling thread is at home in, 0 for none.
pub(crate) fn number() -> u64 {
    STANCE.get() & NUMBER
}

/// The calling thread has cut a machine's power: each call it makes from here asks whether its
/// machine has any.
pub(crate) fn is_wary_now() {
    STANCE.set(STANCE.get() | WARY);
}

/// Whether the calling thread is inside a fake's own call.
pub(crate) fn is_quiet() -> bool {
    STANCE.get() & QUIET != 0
}

/// Records whether the calling thread is inside a fake's own call.
pub(crate) fn set_quiet(quiet: bool) {
    let rest = STANCE.get() & !QUIET;
    STANCE.set(if quiet { rest | QUIET } else { rest });
}

/// The world the calling thread is at home in, while anything holds it; `None` also on a thread
/// whose locals are gone.
pub(crate) fn home() -> Option<Arc<Inner>> {
    HOME.try_with(|h| h.borrow().upgrade()).ok().flatten()
}

/// The affinity the calling thread started with, when what started it had set or inherited one.
pub(crate) fn started_affinity() -> Option<CpuList> {
    AFFINITY.try_with(|a| a.borrow().clone()).ok().flatten()
}

/// A home to settle a thread in. The number goes along, so a thread that starts holds no handle
/// of the world, not for a moment: a world's end counts them.
pub(crate) struct Home {
    number: u64,
    machine: MachineId,
    world: Weak<Inner>,
    /// The affinity of the thread that starts the new one.
    affinity: Option<CpuList>,
}

impl Home {
    /// The home of a thread the calling one starts through the threads of `world`, whose process
    /// is `of`: its own, or `world`.
    pub(crate) fn inherited(of: &Process, world: &Weak<Inner>) -> Self {
        let affinity = of.state().own_affinity();
        match number() {
            0 => Self {
                number: of.number,
                machine: of.machine.id,
                world: Weak::clone(world),
                affinity,
            },
            number => Self {
                number,
                affinity,
                machine: MACHINE.get(),
                world: HOME.try_with(|h| h.borrow().clone()).unwrap_or_default(),
            },
        }
    }
    /// The home of the first thread of process `of`, whose world is `world`.
    pub(crate) fn of(of: &Process, world: &Arc<Inner>) -> Self {
        Self {
            number: of.number,
            machine: of.machine.id,
            world: Arc::downgrade(world),
            affinity: None,
        }
    }
    /// Whether the calling thread is at home in `process`.
    pub(crate) fn is_in(process: &Process) -> bool {
        number() == process.number
    }
    /// What the scheduler keeps of it.
    pub(crate) const fn place(&self) -> place::Home {
        place::Home {
            process: self.number,
            machine: self.machine,
        }
    }
    /// No home: a forked child's one thread, whatever its parent's was.
    pub(crate) const fn none() -> Self {
        Self {
            number: 0,
            machine: MachineId::NONE,
            world: Weak::new(),
            affinity: None,
        }
    }
    /// Makes it the calling thread's.
    pub(crate) fn settle(self) {
        STANCE.set((STANCE.get() & QUIET) | self.number);
        MACHINE.set(self.machine);
        // A thread whose locals are gone makes no unannounced call.
        let _ = AFFINITY.try_with(|a| a.replace(self.affinity));
        let _ = HOME.try_with(|h| h.replace(self.world));
        keys::keep_to_own();
    }
}

impl Process {
    /// Declines `entry` of this process when the calling thread is at home in another, or at home
    /// nowhere while the machine is down, and says whether it did.
    ///
    /// # Panics
    ///
    /// When it did, unless the thread is panicking already: the test fails, naming both.
    #[cold]
    #[track_caller]
    pub(crate) fn refuses_stranger(&self, entry: &str) -> bool {
        let number = number();
        if number == 0 && self.machine.clock.off_since().is_some() {
            let why = format!("`{entry}` of `{}`: the machine is down", self.machine.name);
            declined_panic(self.journal.decline("world", entry.into(), why, Location::caller()));
            return true;
        }
        if number == 0 || number == self.number {
            return false;
        }
        let home = home().map_or_else(|| "a process that has ended".to_string(), |w| w.process.shown());
        let why = format!(
            "`{entry}` of {} was called on a thread at home in {home}: a thread uses only the world of the process that started it. Give the thread its own world's handles; the test's own thread may reach every world",
            self.shown()
        );
        declined_panic(self.journal.decline("world", entry.into(), why, Location::caller()));
        true
    }
}
