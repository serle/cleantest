//! Making a world: a machine with the first process on it, and another process beside that one.
//!
//! ```text
//!  on_machine(plan) ─►     Machine ◄── Process ""        leads: its end is the machine's
//!  w.beside("writer") ───────┘ ◄────── Process "writer"  its own descriptors, maps, limits, draws
//! ```

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
#[cfg(test)]
use std::vec;
use std::{
    format,
    sync::{Arc, Mutex, OnceLock},
    vec::Vec,
};

use super::{Machine, Process, SimWorld, machine_seed, process::Parts};
use crate::{
    Journal, SimClock, SimEnv, SimFs, TestId, WorldError,
    decl::WorldDecl,
    device::{CardDecl, Cards, Memories, Rules, armed},
    dirs::Dirs,
    error::refused,
    fabric::{Fabric, MachineLinks},
    fs::Files,
    host_decl::{Side, wiring},
    network::{NetTiming, Network, PortSpec},
    os::{
        Addresses, Objects,
        host::Host,
        process::ProcessState,
        ring::{RingModel, RingTiming},
    },
    points::{Faults, Participant, WireFaults},
    provider::{self, Libraries},
    sched::{place::MachineId, run},
    scheduled::{join_run, makes_a_run},
    signals::state::SignalTable,
};

/// A machine's declaration, read as far as the links need it.
pub(crate) struct Plan {
    decl: WorldDecl,
    pub(crate) cards: Vec<CardDecl>,
    pub(crate) ports: Vec<PortSpec>,
}

impl Plan {
    pub(crate) fn read(decl: WorldDecl) -> Result<Self, WorldError> {
        let timing = if decl.measured { NetTiming::MEASURED } else { NetTiming::ADVERSARIAL };
        Ok(Self {
            cards: decl.host.cards()?,
            ports: decl.host.ports(timing)?,
            decl,
        })
    }
    /// What of the machine, which is named `name`, links may join.
    pub(crate) fn side<'a>(&'a self, name: &'a str) -> Side<'a> {
        Side {
            machine: name,
            cards: &self.cards,
            ports: &self.ports,
        }
    }
}

/// Where a machine goes: its name and number in its run, its clock and its door to the links.
pub(crate) struct Site<'a> {
    /// Empty for a test's one machine, whose draws are then the test's own.
    pub(crate) name: &'a str,
    pub(crate) number: MachineId,
    pub(crate) clock: SimClock,
    pub(crate) links: MachineLinks,
    pub(crate) dirs: Dirs,
}

impl SimWorld {
    /// The world `decl` declares, on a machine that is alone.
    pub(super) fn alone(decl: WorldDecl, clock: SimClock, id: TestId) -> Result<Self, WorldError> {
        let plan = Plan::read(decl)?;
        let (ends, joins) = wiring("world.links", &plan.decl.links, &[plan.side("")])?;
        let fabric = Fabric::new(ends, joins, id.seed(), 1);
        let site = Site {
            name: "",
            number: MachineId::NONE,
            links: MachineLinks::new(&fabric, 0, &clock),
            clock,
            dirs: Dirs::new(&id),
        };
        Self::on_machine(plan, site, id)
    }
    /// The world of `plan`, on a machine made for it at `site`.
    pub(crate) fn on_machine(plan: Plan, site: Site<'_>, id: TestId) -> Result<Self, WorldError> {
        let Plan { decl, cards: cards_declared, ports } = plan;
        let Site { name, number, clock, links, dirs } = site;
        let card_faults = armed(&cards_declared, &decl.faults)?;
        let in_one = number != MachineId::NONE || (run::simulated() || makes_a_run()) && !clock.is_machine();
        let faults = Faults::new(&decl.faults, &cards_declared, in_one)?;
        let participant = Participant::test(faults.declared().to_vec());
        let journal = Journal::new(clock.clone());
        let mut model = decl.host.machine_named(name)?;
        if let Some((at, device)) = faults.devices().find(|(_, d)| model.blocks().facts(d).is_none()) {
            return Err(refused(
                format!("{at}.device"),
                format!("`{device}` is no block device of `world.host.block`, so the fault would never fire"),
            ));
        }
        let unseen_host = decl.host.unseen_by_children();
        let libraries = Arc::new(Libraries::new(&decl.libraries)?);
        let seed = machine_seed(id.seed(), name);
        // Adversarial for the code under test, measured in a family's conformance suite.
        let rules = if decl.measured { Rules::MEASURED } else { Rules::ADVERSARIAL };
        let gpus = decl.host.gpus(rules)?;
        let state = ProcessState::first(&mut model);
        let memories = Memories::new(journal.clone(), clock.clone(), seed, rules, gpus);
        let ring_model = RingModel::new(decl.host.ring_timing(if decl.measured { RingTiming::MEASURED } else { RingTiming::ADVERSARIAL })?);
        let network = Network::new(&ports, WireFaults::of(&decl.faults)?, seed, links.clone(), decl.host.own_over_links());
        let host = Arc::new(Host::new(model, true));
        let cards = Cards::new(journal.clone(), clock.clone(), Arc::clone(&host), links.clone());
        links.serve(number, &cards, &network, &journal);
        cards.plug(cards_declared, card_faults, seed)?;
        clock.step_cards(&cards);
        let machine = Arc::new(Machine {
            name: name.into(),
            id: number,
            journal: journal.clone(),
            start: clock.now_unobserved(),
            clock,
            seed: AtomicU64::new(seed),
            life: AtomicU32::new(1),
            starts: Mutex::default(),
            faults,
            dirs,
            files: Files::default(),
            ring_model,
            host,
            blocks: OnceLock::new(),
            memories,
            cards,
            network,
            commands: decl.host.commands()?,
            unseen_host,
            fork_host: decl.host.for_a_fork(),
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
                journal: journal.clone(),
                state,
                participant,
                libraries,
                library: None,
                signals: SignalTable::default(),
            },
        );
        let env = SimEnv::new(decl.env, journal);
        let fs = SimFs::new(decl.fs, Arc::clone(&process))?;
        let world = Self::assemble(process, env, fs, id, None);
        world.serve_libraries();
        Ok(world)
    }
    /// Another process of this world's machine, named `name`, and the world that is its view of
    /// it: the machine's files, devices, network, clock and journal are this world's; its PID,
    /// limits, descriptors, mappings, libraries, signals, rings, `cached` values and draws are
    /// its own. The declared environment and libraries are the same. It ends when the value
    /// drops, which the machine outlives.
    ///
    /// # Errors
    ///
    /// `EAGAIN` when the machine has no PID left; the refusal of a library that does not load.
    #[cfg(test)]
    pub(crate) fn beside(&self, name: &str) -> Result<Self, WorldError> {
        self.beside_as(name, Participant::test(vec![]))
    }
    /// [`beside`](Self::beside), the process being `participant`.
    pub(crate) fn beside_as(&self, name: &str, participant: Participant) -> Result<Self, WorldError> {
        let of = self.process();
        let io = |error| WorldError::Io {
            what: format!("world: the process `{name}`"),
            error,
        };
        let pid = of.machine.pid_reserve(name).map_err(io)?;
        let state = {
            let of = of.model();
            ProcessState::beside(pid, &of.machine, of.own.own_affinity())
        };
        let journal = of.machine.journal.of_process(name);
        let process = Process::new(
            &of.machine,
            Parts {
                name,
                leads: false,
                journal: journal.clone(),
                state,
                participant,
                libraries: Arc::new(of.libraries.again()?),
                library: None,
                signals: SignalTable::default(),
            },
        );
        join_run(&process);
        let env = self.inner.env.of_process(journal);
        let world = Self::assemble(Arc::clone(&process), env, SimFs::of_process(process), self.test_id().clone(), None);
        world.serve_libraries();
        Ok(world)
    }
    /// Makes the world one that an unannounced call of a library it simulates may belong to.
    fn serve_libraries(&self) {
        if self.inner.process.libraries.any_simulated() {
            provider::register(&self.inner);
        }
    }
}
