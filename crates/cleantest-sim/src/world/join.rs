//! A child process's world: joined from the test process's world directory, by a spawned
//! child at its start or by a fork before `fork()`.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
use std::{
    boxed::Box,
    format,
    path::Path,
    string::String,
    sync::{Arc, Mutex, OnceLock},
    vec::Vec,
};

use worldports::{Timestamp, WallTime};

use super::{Machine, Process, SimWorld, process::Parts, running_threads};
use crate::{
    Journal, SimClock, SimEnv, SimFs, TestId, WorldError,
    device::{Cards, Memories, Rules},
    dirs::Dirs,
    error::refused,
    fabric::{Fabric, MachineLinks},
    fs::Files,
    host_decl::{HostDecl, Side, wiring},
    network::{NetTiming, Network},
    os::children::{ChildSide, Descriptor, Record, clock_refusal},
    os::fork::WorldGeneration,
    os::{
        Addresses, Objects,
        host::Host,
        process::ProcessState,
        ring::{RingModel, RingTiming},
    },
    points::{Faults, Participant, WireFaults},
    provider::{Libraries, LibrariesDecl, LibraryState},
    sched::place::MachineId,
};

impl SimWorld {
    /// A child's world: the parent's world directory `dir` joined, its journal lines sent to the
    /// test process, its clock read from the clock block, its declared points from `desc`.
    pub(crate) fn join(dir: &Path, desc: &Descriptor, side: ChildSide) -> Result<Self, WorldError> {
        let w = Self::join_guarded(dir, desc, side, WorldGeneration::here(), None)?;
        w.bind_process();
        w.record_threads_at_join(running_threads().unwrap_or(0));
        Ok(w)
    }
    /// The world a fork prepares for its child, before `fork()`: as [`SimWorld::join`]'s, of the
    /// fork generation the child moves to, so in the parent it is never used and in the child
    /// the parent's world is refused. It binds no fake: the child binds them after the fork
    /// ([`SimWorld::bind_process`]), since a binding made here would rebind the parent.
    ///
    /// The child keeps what a real fork's child keeps of `parent`, its process-wide state: the
    /// loader's identity and open record, so the tokens the parent holds stay valid, and the
    /// values `cached` made.
    pub(crate) fn join_forked(dir: &Path, desc: &Descriptor, side: ChildSide, parent: &SimWorld) -> Result<Self, WorldError> {
        let library = LibraryState::forked_from(&parent.inner.process.library);
        let w = Self::join_guarded(dir, desc, side, WorldGeneration::for_child(), Some((parent, library)))?;
        w.share_cells(parent);
        Ok(w)
    }
    /// A child's world of fork generation `guard`, its loader taken from `parent`'s when it is
    /// a forked child's.
    fn join_guarded(dir: &Path, desc: &Descriptor, side: ChildSide, guard: WorldGeneration, parent: Option<(&SimWorld, LibraryState)>) -> Result<Self, WorldError> {
        let now = Timestamp::from_nanos(side.now_ns());
        let clock = SimClock::unadvanced(now, WallTime::from_unix_nanos(desc.wall), clock_refusal());
        let journal = Journal::new_guarded(clock.clone(), guard);
        let (parent, library) = parent.unzip();
        let default = HostDecl::default();
        let host = parent.and_then(|p| p.inner.process.machine.fork_host.as_ref()).unwrap_or(&default);
        let machine = host.machine()?;
        let cards_declared = host.cards()?;
        let ports = host.ports(NetTiming::ADVERSARIAL)?;
        let here = Side {
            machine: "",
            cards: &cards_declared,
            ports: &ports,
        };
        let (ends, joins) = wiring("world.links", &[], &[here])?;
        let host_gpus = host.gpus(Rules::ADVERSARIAL)?;
        let id = TestId::new(&desc.test, None);
        let seed = id.seed();
        let side = Arc::new(side);
        let forward = Arc::clone(&side);
        journal.forward_to(Box::new(move |part, op, detail| forward.send(Record::Journal, &format!("{part}\t{op}\t{detail}"))));
        let declared = LibrariesDecl::from_lines(desc.libraries.iter().map(String::as_str)).ok_or_else(|| {
            refused(
                "world.libraries",
                "the child's descriptor carries a library line it cannot read: the test and the child are different builds",
            )
        })?;
        let libraries = Arc::new(Libraries::new(&declared)?);
        let state = ProcessState::child(desc.pid, desc.slot, &machine);
        let host = Arc::new(Host::new(machine, false));
        // The child has the GPUs of the world it was forked from, and none of that world's memory.
        let memories = Memories::new(journal.clone(), clock.clone(), seed, Rules::ADVERSARIAL, host_gpus);
        let links = MachineLinks::new(&Fabric::new(ends, joins, seed, 1), 0, &clock);
        let network = Network::new(&[], WireFaults::default(), seed, links.clone(), false);
        let cards = Cards::new(journal.clone(), clock.clone(), Arc::clone(&host), links.clone());
        links.serve(MachineId::NONE, &cards, &network, &journal);
        if !cards_declared.is_empty() {
            cards.plug(cards_declared, Vec::new(), seed)?;
            clock.step_cards(&cards);
        }
        let signals = parent.map_or_else(Default::default, |p| {
            let me = p.inner.process.state().gettid().as_raw();
            p.inner.process.signals.forked(me, desc.pid.cast_signed())
        });
        let machine = Arc::new(Machine {
            name: String::new(),
            id: MachineId::NONE,
            journal: journal.clone(),
            start: now,
            clock,
            seed: AtomicU64::new(seed),
            life: AtomicU32::new(1),
            starts: Mutex::default(),
            faults: Faults::for_child(desc.faults.clone()),
            dirs: Dirs::joined(dir),
            files: Files::default(),
            ring_model: RingModel::new(RingTiming::ADVERSARIAL),
            host,
            blocks: OnceLock::new(),
            memories,
            cards,
            network,
            commands: Default::default(),
            unseen_host: None,
            fork_host: None,
            objects: Objects::default(),
            addresses: Addresses::default(),
            listeners: Mutex::default(),
            pairs: Mutex::default(),
            processes: Mutex::default(),
            failed: AtomicBool::new(false),
        });
        let process = Process::new(
            &machine,
            Parts {
                name: "",
                leads: true,
                journal,
                state,
                participant: Participant::child(side, desc.declared.clone(), desc.kill_at.clone()),
                libraries,
                library,
                signals,
            },
        );
        let env = SimEnv::new(Default::default(), process.journal.clone());
        let fs = SimFs::new(Default::default(), Arc::clone(&process))?;
        Ok(Self::assemble(process, env, fs, id, parent.map(|p| &p.inner.loader)))
    }
}
