//! The machines of a run, as the thread that drives them holds them.

use core::{
    fmt,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use std::{
    format,
    string::{String, ToString as _},
    sync::{Arc, Mutex},
    vec::Vec,
};

use super::{ClusterDecl, WallStep, decl::ClockDecl, fill, machine::Address};
use crate::{
    RunnerWorld as _, SimClock, SimWorld, TestId, WorldError,
    clock::RunTime,
    dirs::Dirs,
    error::refused,
    fabric::{Fabric, MachineLinks, SimLinks},
    host_decl::wiring,
    later_env,
    os::children::Resident,
    sched::{place::MachineId, run},
    scheduled::attach_several,
    world::build::{Plan, Site},
};

/// All machines of one run, in the hands of the test: it starts programs on them, cuts their links
/// and their power, and waits.
///
/// A sweep builds one for each seed and gives it to the test's steps. A clone is the same machines.
///
/// ```
/// use std::time::Duration;
///
/// use cleantest_sim::several::{ClusterDecl, LinkDecl, MachineDecl, each_seed};
/// use worldports::{Clock, Net, World};
///
/// const MS: Duration = Duration::from_millis(1);
///
/// fn pair() -> ClusterDecl {
///     ClusterDecl {
///         machines: vec![MachineDecl::named("feed"), MachineDecl::named("desk")],
///         links: vec![LinkDecl::cable("feed", "desk")],
///         ..ClusterDecl::default()
///     }
/// }
///
/// each_seed(20, pair, |c| {
///     let desk = c.machine("desk").at(7000);
///     let hears = c.start("desk", "main", move |w| {
///         let (socket, mut quote) = (w.net().udp_bind(desk, &[])?, [0; 8]);
///         let heard = w.net().recv_from_by(&socket, &mut quote, w.clock().now() + 5 * MS)?;
///         std::io::Result::Ok(heard.is_some())
///     });
///     c.wait_until_listening(desk, MS);
///     // Nobody hears the feed now, and nobody tells it so.
///     c.partition(&["feed"]);
///     c.start("feed", "main", move |w| {
///         let socket = w.net().udp_bind("0.0.0.0:0".parse().expect("an address"), &[])?;
///         w.net().send_to(&socket, b"SPX 6000", desk).map(drop)
///     });
///     assert_eq!(hears.value().ok().and_then(|heard| heard.as_bool()), Some(false));
/// });
/// ```
#[derive(Clone)]
pub struct SimCluster {
    pub(super) names: Arc<[String]>,
    /// The leading world of each.
    pub(super) worlds: Arc<[SimWorld]>,
    /// The addresses of each, port by port.
    pub(super) addresses: Arc<[Vec<Address>]>,
    clocks: Arc<[ClockDecl]>,
    pub(super) fabric: Arc<Fabric>,
    pub(super) attached: Arc<AtomicBool>,
    /// The programs started on each since it was built or booted: what nobody holds could not be
    /// ended with its machine.
    pub(super) programs: Arc<[Mutex<Vec<Arc<Resident>>>]>,
    /// How each program that failed did, in their order.
    pub(super) failures: Arc<Mutex<Vec<String>>>,
}

impl fmt::Debug for SimCluster {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimCluster").field("names", &self.names).finish_non_exhaustive()
    }
}

impl SimCluster {
    /// Builds the machines `decl` declares for test `id`, with every port, address and card's
    /// address that is left out filled in. Nothing runs yet.
    ///
    /// # Errors
    ///
    /// The refusal of a machine's world, naming the machine; a link that joins what it cannot; one
    /// address at two ends of a link, unless the declaration allows it.
    #[doc(hidden)]
    pub fn build(decl: ClusterDecl, id: &TestId) -> Result<Self, WorldError> {
        if let Some(e) = later_env() {
            return Err(e);
        }
        decl.check()?;
        let of = |name: &str| {
            let machine = name.to_string();
            move |error: WorldError| WorldError::Machine { machine, error: error.into() }
        };
        let (mut names, mut plans, mut clocks) = (Vec::new(), Vec::new(), Vec::new());
        for mut m in decl.machines {
            m.world.host.fill_ports().map_err(WorldError::from).map_err(of(&m.name))?;
            m.world.host.fill_gpus(&m.name).map_err(WorldError::from).map_err(of(&m.name))?;
            plans.push(Plan::read(m.world).map_err(of(&m.name))?);
            names.push(m.name);
            clocks.push(m.clock);
        }
        let sides: Vec<_> = plans.iter().zip(&names).map(|(plan, name)| plan.side(name)).collect();
        let (ends, joins) = wiring("links", &decl.links, &sides)?;
        // The cables between two ports of one machine come first.
        fill::addresses(&mut plans, &ends, &joins[joins.len() - decl.links.len()..])?;
        let addresses = plans
            .iter()
            .map(|plan| plan.ports.iter().filter_map(|p| p.address).map(|a| (a.ip.into(), a.prefix)).collect())
            .collect();
        let fabric = Fabric::new(ends, joins, id.seed(), names.len());
        let ordinal = Dirs::next_ordinal(id);
        let numbers = Arc::default();
        let mut worlds = Vec::new();
        for (at, plan) in plans.into_iter().enumerate() {
            let clock = SimClock::at_wall(clocks[at].offset.applied(decl.at));
            for (at, step) in &clocks[at].steps {
                clock.step_wall(*at, *step);
            }
            let site = Site {
                name: names[at].as_str(),
                number: MachineId::at(at),
                links: MachineLinks::new(&fabric, at, &clock),
                clock,
                dirs: Dirs::of_machine(id, ordinal, &names[at]),
            };
            let world = SimWorld::on_machine(plan, site, id.clone()).map_err(of(&names[at]))?;
            world.process().journal.number_by(&numbers);
            worlds.push(world);
        }
        if let Some((key, address, [a, b])) = fabric.twice().filter(|_| !decl.duplicate_identity) {
            return Err(refused(
                key,
                format!("`{a}` and `{b}` both have the address {address}; `duplicate_identity: allowed` says that they are meant to"),
            ));
        }
        Ok(Self {
            programs: names.iter().map(|_| Mutex::default()).collect(),
            names: names.into(),
            worlds: worlds.into(),
            addresses,
            clocks: clocks.into(),
            fabric,
            attached: Arc::default(),
            failures: Arc::default(),
        })
    }

    /// Joins every machine to the calling thread's run. Their random bytes, and how far their clocks
    /// are off, are the run's seed's from here.
    ///
    /// # Panics
    ///
    /// On a thread of no scheduled run, or of one that does not list these machines; the second
    /// time.
    #[doc(hidden)]
    pub fn attach(&self) {
        assert!(!self.attached.swap(true, Ordering::Relaxed), "the machines have joined a run already: build others for the next");
        let listed = run::with_core(|core, _| core.machines() == &*self.names);
        assert_eq!(listed, Some(true), "the calling thread's run lists the machines {:?}: give `run_one` their names", self.names);
        attach_several(&self.worlds, &self.clocks, &self.fabric);
    }

    /// Returns the machines' names, in their order.
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    #[track_caller]
    pub(super) fn place(&self, machine: &str) -> usize {
        let at = self.names.iter().position(|n| n == machine);
        at.unwrap_or_else(|| panic!("`{machine}` is none of the machines {:?}", self.names))
    }

    /// Returns the links between the machines, whose ends are named `<machine>.<port or card>`.
    #[must_use]
    pub fn links(&self) -> SimLinks<'_> {
        SimLinks::of(&self.fabric)
    }

    /// Steps `machine`'s date, now. No wait feels it.
    ///
    /// # Panics
    ///
    /// When there is no such machine.
    #[track_caller]
    pub fn step_wall(&self, machine: &str, by: WallStep) {
        let machine = &self.machine(machine).world().process().machine;
        machine.clock.step_wall(machine.since_run_began(), by);
    }

    /// Returns the journals of all machines as one, in the order their lines were written in.
    #[must_use]
    pub fn journal(&self) -> Vec<Told> {
        let of = |(machine, world): (&String, &SimWorld)| {
            let lines = world.process().journal.lines_in_run();
            let told = |(at, line): ((RunTime, u64), String)| {
                let told = Told {
                    run_at: Duration::from_nanos(at.0.as_nanos()),
                    machine: machine.clone(),
                    line,
                };
                (at, told)
            };
            lines.into_iter().map(told).collect::<Vec<_>>()
        };
        let mut all: Vec<_> = self.names.iter().zip(&*self.worlds).flat_map(of).collect();
        all.sort_by_key(|(at, _)| *at);
        all.into_iter().map(|(_, told)| told).collect()
    }

    /// Ends every machine, once the run is over, and returns what their end checks found: each
    /// machine's under its name, and what concerns the links under an empty one. Their evidence is
    /// kept when one found something, or when the test has `failed`.
    #[must_use = "what the end checks found fails the test"]
    #[doc(hidden)]
    pub fn end(&self, failed: bool) -> Vec<(String, Vec<String>)> {
        let mut found = Vec::from([(String::new(), self.fabric.unmet())]);
        found.extend(self.names.iter().cloned().zip(self.worlds.iter().map(SimWorld::end_checks)));
        found.retain(|(_, late)| !late.is_empty());
        for world in &*self.worlds {
            world.finalise(failed || !found.is_empty());
        }
        found
    }
}

/// A line of one machine's journal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Told {
    /// When it was written, of the run's time, which no machine can read.
    pub run_at: Duration,
    /// The machine's name.
    pub machine: String,
    /// The line, whose own time is the machine's.
    pub line: String,
}
