//! One process of a machine: what a world's parts share that no other process sees.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::{
    collections::BTreeMap,
    format,
    os::fd::{OwnedFd, RawFd},
    path::Path,
    string::String,
    sync::{Arc, Mutex, PoisonError, Weak},
    vec::Vec,
};

use super::{Machine, home, machine::process_seed};
use crate::{
    Journal,
    device::ProcessId,
    link_map::LinkMap,
    machine::Holds,
    os::{Pollers, Region, children::Handle, memory::Maps, process::ProcessState, ring::Rings},
    points::{Hooks, Participant},
    processes::scripts::Children,
    provider::{Libraries, LibraryState},
    sched::{run, schedule::Rng},
    signals::state::SignalTable,
};

/// One process: its own descriptors, mappings, libraries, signals and draws, on its machine.
pub(crate) struct Process {
    /// Its number among every process this test process has had, from 1: what a thread's home
    /// is compared by.
    pub(crate) number: u64,
    /// Its name on its machine; empty for the test's own.
    pub(crate) name: String,
    /// Whether the machine was made with it, and ends with it.
    pub(crate) leads: bool,
    pub(crate) machine: Arc<Machine>,
    /// This process's handle of the machine's record.
    pub(crate) journal: Journal,
    /// What the model's kernel keeps for this process.
    pub(crate) state: Mutex<ProcessState>,
    /// The seed its draws start from run after run: the machine's, with its name.
    pub(crate) seed: u64,
    /// The state of `getrandom`'s stream.
    pub(super) random: Mutex<u64>,
    pub(crate) maps: Arc<Maps>,
    /// The shared-memory regions it has mapped, by address.
    pub(crate) regions: Mutex<BTreeMap<usize, Region>>,
    /// The descriptors the process holds of the machine.
    pub(crate) holds: Holds,
    /// This process as a participant: its counts at each point, and in a child its side.
    pub(crate) participant: Participant,
    /// The hooks this process registered at payload points (`w.on`).
    pub(crate) hooks: Hooks,
    /// The libraries the process's loader serves (`world.libraries`).
    pub(crate) libraries: Arc<Libraries>,
    /// Which of them are in this process.
    pub(crate) link_map: LinkMap,
    /// The fakes' state in this process (`Entry::state`).
    pub(crate) library: LibraryState,
    /// The simulated `io_uring` rings the process made.
    pub(crate) rings: Rings,
    /// The program's signals.
    pub(crate) signals: SignalTable,
    /// The children started from the machine's commands.
    pub(crate) started: Children,
    /// The readiness pollers the process made.
    pub(crate) pollers: Pollers,
    /// The process's fork generation, which a simulated fork moves on: the view a
    /// [`SimForkGuard`](crate::os::SimForkGuard) compares against.
    pub(crate) forks: Arc<AtomicU32>,
    /// The handles of the children this world started, for its waits to see one die.
    pub(crate) children: Mutex<Vec<Weak<Handle>>>,
    /// The descriptors it was started with and has not taken, by their number in it.
    pub(crate) inherited: Mutex<BTreeMap<RawFd, OwnedFd>>,
    /// The threads this process ran when it joined the world as a child, recorded at the join
    /// ([`SimWorld::record_threads_at_join`](crate::SimWorld::record_threads_at_join)): the
    /// harness's threads, none of which wakes a verb's own futex word. `0` in the test process,
    /// and when `/proc/self/status` was unreadable.
    pub(crate) threads_at_join: AtomicU32,
}

/// What tells one process from another as it is made; the rest starts empty.
pub(super) struct Parts<'n> {
    pub(super) name: &'n str,
    pub(super) leads: bool,
    pub(super) journal: Journal,
    pub(super) state: ProcessState,
    pub(super) participant: Participant,
    pub(super) libraries: Arc<Libraries>,
    /// The fakes' state a forked child has of its parent's; `None` starts with none.
    pub(super) library: Option<LibraryState>,
    pub(super) signals: SignalTable,
}

/// The processes this test process has had.
static NUMBERED: AtomicU64 = AtomicU64::new(0);

impl Process {
    /// A process of `machine`, which knows it from here.
    pub(super) fn new(machine: &Arc<Machine>, parts: Parts<'_>) -> Arc<Self> {
        let seed = process_seed(machine.seed(), parts.name, machine.start_of(parts.name));
        let process = Arc::new(Self {
            // Relaxed: the counter orders nothing but itself.
            number: NUMBERED.fetch_add(1, Ordering::Relaxed) + 1,
            name: parts.name.into(),
            leads: parts.leads,
            machine: Arc::clone(machine),
            journal: parts.journal,
            state: Mutex::new(parts.state),
            seed,
            random: Mutex::new(seed),
            maps: Arc::new(Maps::new()),
            regions: Mutex::default(),
            holds: Holds::default(),
            participant: parts.participant,
            hooks: Hooks::default(),
            link_map: LinkMap::new(&parts.libraries),
            libraries: parts.libraries,
            library: parts.library.unwrap_or_else(|| LibraryState::new(seed)),
            rings: Rings::default(),
            signals: parts.signals,
            started: Children::default(),
            pollers: Pollers::default(),
            forks: Arc::default(),
            children: Mutex::default(),
            inherited: Mutex::default(),
            threads_at_join: AtomicU32::new(0),
        });
        let mut on_machine = machine.processes.lock().unwrap_or_else(PoisonError::into_inner);
        on_machine.retain(|p| p.strong_count() > 0);
        on_machine.push(Arc::downgrade(&process));
        drop(on_machine);
        process
    }
    /// What the machine's cards know it by.
    pub(crate) const fn id(&self) -> ProcessId {
        ProcessId(self.number)
    }
    /// Whether it has memory mapped at address `at`.
    pub(crate) fn has_mapped(&self, at: usize) -> bool {
        let regions = self.regions.lock().unwrap_or_else(PoisonError::into_inner);
        let region = regions.range(..=at).next_back().is_some_and(|(from, r)| at < from + r.len);
        region || self.maps.run_at(at).is_some()
    }
    /// How a message names the process: its world's directory, then its own name when it has one.
    pub(crate) fn shown(&self) -> String {
        let world = self.machine.dirs.name();
        if self.name.is_empty() { format!("`{world}`") } else { format!("`{}` of `{world}`", self.name) }
    }
    /// Fills `buf` from the process's deterministic stream (splitmix64, seeded by the test's
    /// identity and, in a scheduled run, the run's seed), so a test's random draws repeat run to
    /// run, and the seeds of a sweep draw apart.
    pub(crate) fn random(&self, buf: &mut [u8]) {
        let mut s = self.random.lock().unwrap_or_else(PoisonError::into_inner);
        for chunk in buf.chunks_mut(8) {
            *s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = *s;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            chunk.copy_from_slice(&z.to_le_bytes()[..chunk.len()]);
        }
    }
    /// One arrival at a point: counted for this participant, then parked or killed there when
    /// armed.
    #[track_caller]
    pub(crate) fn arrive(&self, entry: &str, site: Option<&str>, path: Option<&Path>) {
        // A fake's own call of the world is the library's own: counted nowhere.
        if home::is_unusual(self.number) && (home::is_quiet() || self.refuses_stranger(entry)) {
            return;
        }
        // Before `L`, which a forked child must never take on its parent's world.
        self.journal.guard().check("a call");
        self.machine.clock.adopt();
        run::part_call(entry);
        self.participant.arrive(entry, site, path);
    }
    /// Forgets its rings and the commands it started: its machine has lost its power.
    pub(crate) fn power_off(&self) {
        self.rings.faces().clear();
        self.started.clear();
    }
    /// The process joined a scheduled run under `seed`: its random bytes are that seed's from here.
    pub(crate) fn draws_under(&self, seed: u64) {
        *self.random.lock().unwrap_or_else(PoisonError::into_inner) = Rng::new(self.seed ^ Rng::new(seed).draw()).draw();
    }
    /// The world joined a scheduled run under `seed`: its directory is labelled so. A child's is
    /// its parent's to label.
    pub(crate) fn ran_under(&self, seed: u64) {
        if self.participant.child_side().is_none() {
            self.machine.dirs.ran_under(seed);
        }
    }
}
