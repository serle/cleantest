//! Several machines in one run: a cluster is declared, and a sweep runs the test's steps over it once
//! for each seed.
//!
//! ```text
//!   each_seed(seeds, declare, steps)      new machines for each seed, joined to one scheduled run
//!     steps(c) ─► c.start("feed", "main", ..)         a process on a machine, which a report names
//!                 c.wait_until_listening(..)          `feed/main`
//!                 c.partition(&["feed"])              cut off from all others
//!                 c.machine("desk").world()           one machine: its world, its addresses
//! ```
//!
//! Each machine is a world of its own. Its first process runs no thread: it is the place programs
//! are started from, and it ends with the machine. The thread that runs the steps is at home on
//! none.

mod cluster;
mod decl;
mod fill;
pub(crate) mod last_words;
mod machine;
mod partition;
mod pause;
mod power;
mod program;
mod sweep;
mod waits;

pub(crate) use self::sweep::try_sweep;
pub use self::{
    cluster::{SimCluster, Told},
    decl::{ClockDecl, ClusterDecl, Drift, MachineDecl},
    machine::Machine,
    power::PowerOff,
    program::Program,
    sweep::{each_seed, sweep},
};
use crate::sched::run;
pub use crate::{
    clock::sim::pace::WallStep,
    decl::WorldDecl,
    fabric::{NoSuchEnd, NoSuchWay, SimLinks, Traffic},
    host_decl::{CorruptDecl, DatagramDecl, LinkDecl, SizeDecl, SpanDecl},
};

/// The run's present instant.
fn now() -> u64 {
    run::with_core(|core, _| core.now()).unwrap_or(0)
}
