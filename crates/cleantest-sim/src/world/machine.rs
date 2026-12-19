//! The machine a world's process runs on: what every process of it shares.

use core::{
    sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    time::Duration,
};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    path::Path,
    string::String,
    sync::{Arc, Mutex, OnceLock, PoisonError, Weak},
    vec::Vec,
};

use worldports::{Pid, Timestamp};

use super::Process;
use crate::{
    HostDecl, Journal, SimClock,
    device::{Cards, Memories},
    dirs::Dirs,
    fs::Files,
    network::Network,
    os::{Addresses, Objects, children::Blocks, host::Host, ring::RingModel},
    points::Faults,
    processes::scripts::Commands,
    sched::place::MachineId,
};

/// One machine: its kernel's state, its devices and its record. Every process on it holds it.
pub(crate) struct Machine {
    /// Its name in a test of several machines; empty when it is the only one.
    pub(crate) name: String,
    /// Which of its run's machines it is.
    pub(crate) id: MachineId,
    /// The machine's own handle of the record: what is no one process's doing is written by it.
    pub(crate) journal: Journal,
    pub(crate) clock: SimClock,
    pub(crate) start: Timestamp,
    /// The seed its files' and its processes' draws start from: the test's, with its name; in a run
    /// of several machines with the run's seed too.
    pub(super) seed: AtomicU64,
    /// Which of its lives it is in: 1 until it has lost its power and booted.
    pub(super) life: AtomicU32,
    /// How often a program of each name was started on it, in a run of several machines.
    pub(super) starts: Mutex<BTreeMap<String, u32>>,
    /// Every part's faults (`world.faults`), one list.
    pub(crate) faults: Faults,
    pub(crate) dirs: Dirs,
    pub(crate) files: Files,
    /// What every ring of the machine is served by.
    pub(crate) ring_model: RingModel,
    /// The host model the modelled calls answer from.
    pub(crate) host: Arc<Host>,
    /// The blocks every participant maps, made at the first child, or in a child at its join.
    pub(crate) blocks: OnceLock<Blocks>,
    /// The machine's device memory and its visibility log.
    pub(crate) memories: Arc<Memories>,
    /// The simulated cards.
    pub(crate) cards: Arc<Cards>,
    /// The interfaces, queues and `AF_XDP` sockets.
    pub(crate) network: Arc<Network>,
    /// The commands a process may start (`world.host.commands`).
    pub(crate) commands: Commands,
    /// The first `world.host` key a child's world would not see, which refuses a spawn or a fork;
    /// `None` in a child.
    pub(crate) unseen_host: Option<String>,
    /// The devices a forked child has cards of its own for, where it would miss nothing else.
    pub(crate) fork_host: Option<HostDecl>,
    /// The kernel objects its descriptors name: device nodes, dma-bufs, sockets, pidfds.
    pub(crate) objects: Objects,
    /// Its processes' addresses.
    pub(crate) addresses: Addresses,
    /// The processes that listen and dial on its Unix sockets, by the socket's path.
    pub(crate) listeners: Mutex<BTreeMap<Arc<Path>, UnixListener>>,
    /// The process that made each end of a pair of Unix sockets, by the socket's inode, whose
    /// numbers the kernel only counts up.
    pub(crate) pairs: Mutex<BTreeMap<u64, Pid>>,
    /// The processes on it in this test process, in the order they were made.
    pub(super) processes: Mutex<Vec<Weak<Process>>>,
    /// A process found something at its end, or its test failed: the directory is kept.
    pub(super) failed: AtomicBool,
}

/// A Unix socket processes of the machine listen and dial on.
pub(crate) struct UnixListener {
    /// The PID of the process that listens.
    pub(crate) listener: Pid,
    /// Those of the processes whose connections wait to be accepted, in the order they dialled.
    pub(crate) dialled: VecDeque<Pid>,
}

/// The seed of machine `name`'s draws in a test of seed `test`. The empty name's is `test`: a
/// machine that is alone draws as the test does, and one more changes nothing in the draws of
/// the others.
pub(crate) fn machine_seed(test: u64, name: &str) -> u64 {
    named(test, 0, name)
}

/// The seed of the draws of process `name` on a machine of seed `machine`, at its `start`th start;
/// `machine` itself for the empty name.
pub(super) fn process_seed(machine: u64, name: &str, start: u32) -> u64 {
    numbered(named(machine, 1, name), 3, start)
}

/// `seed` with `name` mixed in; `seed` itself for an empty name.
fn named(seed: u64, tag: u8, name: &str) -> u64 {
    if name.is_empty() { seed } else { mixed(seed, tag, name.as_bytes()) }
}

/// `seed` with `n` mixed in; `seed` itself for the first.
fn numbered(seed: u64, tag: u8, n: u32) -> u64 {
    if n < 2 { seed } else { mixed(seed, tag, &n.to_le_bytes()) }
}

/// FNV-1a on from `seed`, over `tag` and `bytes`. The tag keeps a machine's name from being read as
/// a process's, and a life's number as a start's.
fn mixed(seed: u64, tag: u8, bytes: &[u8]) -> u64 {
    [tag].iter().chain(bytes).fold(seed, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

impl Machine {
    /// The seed its draws start from in this life of it: after a boot it draws other numbers.
    pub(crate) fn seed(&self) -> u64 {
        // Relaxed, both: they change while no program of the machine runs.
        numbered(self.seed.load(Ordering::Relaxed), 2, self.life.load(Ordering::Relaxed))
    }
    /// Its next life begins.
    pub(crate) fn begins_anew(&self) {
        self.life.fetch_add(1, Ordering::Relaxed);
    }
    /// Counts one more start of the program `name`, and frees the name and the PID of the one
    /// before, if that has ended.
    pub(crate) fn starts(&self, name: &str) {
        if !self.processes().iter().any(|p| p.name == name) {
            self.pid_forget(name);
        }
        let mut starts = self.starts.lock().unwrap_or_else(PoisonError::into_inner);
        *starts.entry(name.into()).or_default() += 1;
    }
    /// How often the program `name` was started: 0 where nobody counts.
    pub(super) fn start_of(&self, name: &str) -> u32 {
        let starts = self.starts.lock().unwrap_or_else(PoisonError::into_inner);
        starts.get(name).copied().unwrap_or(0)
    }
    /// Mixes the seed of the run it joins into its own: the machine was made before there was one.
    pub(crate) fn joins_run_of(&self, run: u64) {
        let seed = run.to_le_bytes().iter().fold(self.seed(), |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3));
        self.seed.store(seed, Ordering::Relaxed);
    }
    /// How long its clock has counted since the world was made, or since its run began: a fault's
    /// window is measured from there, and no boot starts it again.
    pub(crate) fn since_run_began(&self) -> Duration {
        self.clock.before_boot() + (self.clock.now_unobserved() - self.start)
    }
    /// The processes on the machine that have not ended.
    pub(crate) fn processes(&self) -> Vec<Arc<Process>> {
        self.all().into_iter().filter(|p| !p.journal.is_closed()).collect()
    }
    /// Every process made on it that something still holds.
    pub(crate) fn all(&self) -> Vec<Arc<Process>> {
        let processes = self.processes.lock().unwrap_or_else(PoisonError::into_inner);
        processes.iter().filter_map(Weak::upgrade).collect()
    }
    /// The process on it whose model PID is `pid`: until its end was seen, when the PID is free.
    pub(crate) fn process(&self, pid: i32) -> Option<Arc<Process>> {
        self.all().into_iter().find(|p| !p.participant.was_reaped() && p.state().getpid().as_raw() == pid)
    }
    /// The process it was made with: the test's own.
    pub(crate) fn leader(&self) -> Option<Arc<Process>> {
        self.all().into_iter().find(|p| p.leads)
    }
    /// Forgets who listens on its Unix sockets and who made its pairs: none is left.
    pub(crate) fn forget_sockets(&self) {
        self.listeners.lock().unwrap_or_else(PoisonError::into_inner).clear();
        self.pairs.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }
    /// Whether a process was started on it under `name`.
    pub(crate) fn is_named(&self, name: &str) -> bool {
        self.host.lock().names.contains_key(name)
    }
    /// The machine's directory, made on first use; from then on the journal is written there as
    /// it grows, so a killed test leaves its record.
    pub(crate) fn run(&self) -> io::Result<&Path> {
        let first = self.dirs.made().is_none();
        let p = self.dirs.run()?;
        if first {
            self.journal.write_to(&p.join("journal.txt"));
        }
        Ok(p)
    }
}
