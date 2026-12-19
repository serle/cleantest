//! The test world: [`SimWorld`], every part present and simulated, its [`TestId`], its
//! [`Journal`], the [`DeclinedCall`]s it records, and the test's clock, [`SimClock`]. A test build
//! only: `cleantest-contract` re-exports it under its `sim` feature, which `cleantest` turns on,
//! and a world SUT's scripted impls are for `X<SimWorld>`, so a test names no world:
//! `Desk::scenario(..)`.

#![no_std]

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest-sim (the test world) builds on Linux only");

extern crate alloc;
// The name `catalogue!` writes, inside this crate as well as outside it.
extern crate self as cleantest_contract;
extern crate std;

pub(crate) mod alloc_depth;
mod capability;
mod catalogue;
mod clock;
mod decl;
mod declined_call;
mod descriptor;
pub mod device;
pub(crate) mod dirs;
mod env;
mod error;
pub mod fabric;
pub(crate) mod fs;
mod gate;
mod hits;
pub(crate) mod host_decl;
mod journal;
mod link_map;
mod loader;
mod machine;
mod net;
mod network;
mod os;
pub(crate) mod points;
mod processes;
pub mod provider;
mod reported_leak;
mod runner;
mod sched;
pub mod scheduled;
pub mod several;
mod shm;
mod signals;
mod site;
mod sockets;
pub(crate) mod test_id;
mod threads;
pub(crate) mod world;

/// What the macros' expansions name. Not public API.
#[doc(hidden)]
pub mod __private;

#[cfg(test)]
mod tests;

#[doc(hidden)]
pub use capability::{LATER_CAPABILITIES, reserved_capability, with_host_root};
/// Writes a catalogue: one `key: value` row per call, each documented error condition
/// classified as environmental, misuse or excluded, compiled through the gate it names.
pub(crate) use cleantest_macros::catalogue;
pub use clock::{ClockJoin, RealClock, SimClock};
#[doc(hidden)]
pub use decl::{KEYS, LATER_ENV, LATER_WORLD_SUBKEYS, WorldDecl, later_env, later_world_subkey};
pub use declined_call::DeclinedCall;
#[doc(hidden)]
pub use declined_call::{ANSWERED_LATER, is_answered_later};
pub use env::SimEnv;
pub use error::WorldError;
pub use fs::{SimDir, SimFile, SimFs};
pub(crate) use gate::__sim;
pub use host_decl::HostDeclError;
#[doc(hidden)]
pub use host_decl::{HOST_KEYS, HostDecl, LATER_HOST_KEYS};
pub use journal::Journal;
pub use loader::SimLoader;
pub use machine::{DirSync, PoolCounters, SimMachine};
pub use net::{SimEndpoint, SimStore};
pub use network::{Arrival, PortProgram, SimNetwork, SimXdpRx, SimXdpTx, Way, XdpPort, XskId};
pub(crate) use os::children::verb_entry;
pub use os::children::verb_test_name;
pub use os::children::{Child, ChildBuilder, ChildOutcome, ChildState, ChildValue, IntoPoint, Verb};
#[cfg(test)]
pub(crate) use os::fork::{ANY_THREADS, FAIL_GO, LAST_PID};
pub(crate) use os::region_tie;
pub use os::{LiveMapping, MappingBacking, SimCompletion, SimForkGuard, SimKernel, SimOs, SimRing};
pub use processes::SimProcesses;
pub use reported_leak::ReportedLeak;
#[doc(hidden)]
pub use runner::RunnerWorld;
#[cfg(test)]
pub(crate) use shm::Window;
pub use shm::{ShmView, SimShm};
pub use signals::{SimSignals, SimSubscription};
pub use sockets::SimNet;
pub use test_id::TestId;
pub use threads::{SimAtomic, SimAtomicBool, SimAtomicPtr, SimBarrier, SimCondvar, SimJoinHandle, SimMutex, SimMutexGuard, SimThread, SimThreads};
#[cfg(test)]
pub(crate) use world::both_kernels;
pub(crate) use world::{Machine, Process, keep_for_process, machine_seed, running_threads};
pub use world::{SimWorld, real::RealClockWorld};
