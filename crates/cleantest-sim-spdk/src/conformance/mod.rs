//! The SPDK conformance cases: what the env layer, the NVMe driver and the block devices must do,
//! judged by the same code on the real library and on the simulated one.
//!
//! A [`Suite`] is given a [`Rig`] and an [`Armed`](cleantest_conformance::Armed) world. It binds
//! SPDK through that world, so whoever supplies the world supplies the library.
//!
//! ```no_run
//! use cleantest_conformance::{Armed, RigError};
//! use cleantest_sim_spdk::conformance::{Rig, Suite};
//!
//! fn judge(world: &impl Armed) -> Result<(), RigError> {
//!     let rig = Rig::from_yaml("{ start: alone }")?;
//!     Suite::new(rig).run(world).assert_passed();
//!     Ok(())
//! }
//! # fn main() {}
//! ```
//!
//! SPDK starts once in a process, so each way to start it ([`Start`]) is a run of its own.
//!
//! Every case has passed on the installed SPDK 26.01, and these only in part of its settings:
//!
//! | Case | Passed on | Not on |
//! |---|---|---|
//! | `spdk_write`, and the writes of `spdk_bdev_of_a_drive` | a target over TCP | a drive on the bus: the rig lets nothing be written there |
//! | `spdk_gone` | a target over TCP, which the run stops | a drive on the bus, which nothing here can take away |
//! | `spdk_shared_map`, `spdk_attach_over_a_shared_map` | a drive on the bus beside a port of DPDK's | TCP, where no map is used |

mod attached;
mod bench;
mod cases;
mod rig;
mod sharing;
mod simulated;
mod stage;
mod suite;
mod tables;

/// What [`Armed::provoke`](cleantest_conformance::Armed::provoke) is asked for on a rig's
/// [`Controller`]: it answers nothing any more, as a drive pulled out of its slot, or a target
/// whose machine is dead.
pub const GONE: &str = "gone";

pub use rig::{Controller, Rig, Start};
pub use simulated::simulated;
pub use suite::Suite;
