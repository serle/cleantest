//! What every device family's conformance suite shares. It names no family and no host crate.
//!
//! A **conformance suite** is one set of cases that a library and its device must pass. It is
//! generic over the [`World`](worldports::World), so the same code judges the real library on a
//! real device and a simulated library in a simulated world: what passes on the card is what a
//! test with no card may rely on.
//!
//! - [`Armed`] is the world a suite runs in: one that can refuse a call by name and say what it
//!   was told. Whoever runs a suite implements it, once for all families; for a test world it is
//!   `Simulated` (the `sim` feature).
//! - [`Stop`] is how a case ends early, and [`CaseEnd`] how it ended.
//! - [`SuiteReport`] is every case with its end; [`SuiteReport::assert_passed`] fails the test.
//!
//! The cases are in each family's own crate, `cleantest-sim-<family>`.

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest-conformance runs its cases in a worldports world, which is Linux's");

mod armed;
mod report;
mod rig;
#[cfg(feature = "sim")]
mod simulated;

pub use armed::{Armed, Told};
pub use report::{CaseEnd, CaseReport, Stop, SuiteReport};
pub use rig::{RigError, from_yaml};
#[cfg(feature = "sim")]
pub use simulated::{Provoke, Simulated};
