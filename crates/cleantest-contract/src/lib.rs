//! What a system under test implements and what production code links: the production face.
//!
//! `no_std`, and no allocator unless the `alloc` feature is on. The runner is the `cleantest`
//! crate, a dev-dependency. Every comparison goes through [`Report`]: a value writes itself, as
//! [`Event`]s, into a [`Sink`].
//!
//! ```
//! use cleantest_contract::{Event, Report, Sink};
//!
//! #[derive(Report)]
//! struct Quote {
//!     bid: u32,
//!     ask: u32,
//! }
//!
//! let mut events = Vec::new();
//! Quote { bid: 1240, ask: 1245 }.report(Sink::new(&mut |e: Event<'_>| events.push(format!("{e:?}"))));
//! assert_eq!(events, ["MapStart", "Str(\"bid\")", "Uint(1240)", "Str(\"ask\")", "Uint(1245)", "MapEnd"]);
//! ```
//!
//! The crate holds no code of its own but the gates the macros expand through: its items are
//! `cleantest-report`'s, which every build compiles, and, with the `sim` feature, the test world
//! of `cleantest-sim`. The world a SUT takes is worldports' (`worldports::World`), and
//! production's is `worldports_host::Host`; this crate re-exports neither.

#![no_std]

#[cfg(all(feature = "std", not(target_os = "linux")))]
compile_error!("cleantest-contract with `std` (the world's contract) builds on Linux only; without it, on any target");

// The name the derives write inside this crate as well as outside it.
extern crate self as cleantest_contract;
#[cfg(any(feature = "std", test))]
extern crate std;

mod macros;
pub mod prelude;

/// What the macros' expansions name. Not public API.
#[cfg(feature = "alloc")]
#[doc(hidden)]
pub mod __private;

#[cfg(test)]
mod tests;

/// Named at the root, so rustc's message for an `async fn` verb of a machine not marked
/// `awaited` names `cleantest_contract::AwaitedMachine`.
#[cfg(feature = "serde")]
#[doc(hidden)]
pub use cleantest_report::AwaitedMachine;
#[cfg(feature = "alloc")]
pub use cleantest_report::duration;
#[cfg(feature = "alloc")]
#[doc(hidden)]
pub use cleantest_report::matcher_name;
pub use cleantest_report::{
    Awaited, Blocking, BrokenInvariant, Bytes, Capability, Detail, Emission, Emit, Event, Explain, GiveBack, Invariant, Invariants, JoinMode, List, Map, Mode, PodField, PodFields, PodLayout, Report,
    Sink,
};
#[cfg(feature = "alloc")]
pub use cleantest_report::{Matcher, Tree};
#[cfg(feature = "serde")]
pub use cleantest_report::{Scripted, StepFuture, Sut};
/// Device memory and who sees its bytes, for a simulated device's fakes.
#[cfg(feature = "sim")]
pub use cleantest_sim::device;
/// The links between a machine's ports and cards: what travels on one, and the test's hold on them.
#[cfg(feature = "sim")]
pub use cleantest_sim::fabric;
/// Simulated C libraries: what a crate that stands in for a library file writes, and what its
/// fakes are handed.
#[cfg(feature = "sim")]
pub use cleantest_sim::provider;
/// Scheduled runs of a test world: seeds, reports and replay.
#[cfg(feature = "sim")]
pub use cleantest_sim::scheduled;
/// Several machines in one run, each a world of its own, and the test's hold on them.
#[cfg(feature = "sim")]
pub use cleantest_sim::several;
#[cfg(feature = "sim")]
pub use cleantest_sim::{
    Arrival, Child, ChildBuilder, ChildOutcome, ChildState, ChildValue, ClockJoin, DeclinedCall, DirSync, HostDeclError, IntoPoint, Journal, LiveMapping, MappingBacking, PoolCounters, PortProgram,
    RealClock, RealClockWorld, ReportedLeak, ShmView, SimAtomic, SimAtomicBool, SimAtomicPtr, SimBarrier, SimClock, SimCondvar, SimDir, SimEndpoint, SimEnv, SimFile, SimForkGuard, SimFs,
    SimJoinHandle, SimKernel, SimLoader, SimMachine, SimMutex, SimMutexGuard, SimNet, SimNetwork, SimOs, SimProcesses, SimShm, SimSignals, SimStore, SimThread, SimThreads, SimWorld, SimXdpRx,
    SimXdpTx, TestId, Verb, Way, WorldError, XdpPort, XskId,
};

/// The proc macro `__scripted!` calls in a test build. Not public API.
#[cfg(feature = "derive")]
#[doc(hidden)]
pub use cleantest_macros::__sut_expand;
/// Writes a catalogue: one `key: value` row per call, each documented error condition
/// classified as environmental, misuse or excluded, compiled through the gate it names.
#[cfg(any(feature = "derive", feature = "sim"))]
pub use cleantest_macros::catalogue;
/// Writes a type's [`Invariants`] table from its check functions, each named after its own
/// identifier.
///
/// `invariants!(Bank: range_is_ordered, …);` is
/// `impl Invariants for Bank { const INVARIANTS = &[("range_is_ordered", range_is_ordered), …]; }`.
/// A check may be named by a path (`checks::ordered`, named `ordered`). A generic type writes
/// its parameters first, with any bounds and const parameters:
/// `invariants!(impl<T: Copy, const N: usize> Pool<T, N>: bounded);`. Each function is
/// `fn(&T, Detail<'_>) -> bool`.
#[cfg(feature = "derive")]
pub use cleantest_macros::invariants;
/// `#[isolated_test]`: a test whose body runs in a process of its own.
#[cfg(all(feature = "sim", feature = "sites"))]
pub use cleantest_macros::isolated_test;
#[cfg(feature = "derive")]
pub use cleantest_macros::{PodFields, Report, sut, verb};
