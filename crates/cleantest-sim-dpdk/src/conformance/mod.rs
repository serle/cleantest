//! The DPDK conformance cases: what a port, its queues, its pools and the program's memory must
//! do, judged by the same code on a real card and on a simulated one.
//!
//! A [`Suite`] is given a [`Rig`], the port to judge and what is at the other end of its cable,
//! and an [`Armed`](cleantest_conformance::Armed) world. It binds DPDK through that world, so
//! whoever supplies the world supplies the library.
//!
//! ```no_run
//! use cleantest_conformance::{Armed, RigError};
//! use cleantest_sim_dpdk::conformance::{Rig, Suite, Wire};
//!
//! fn judge(world: &impl Armed, far: &mut dyn Wire) -> Result<(), RigError> {
//!     let rig = Rig::from_yaml("{ port: 0000:01:00.0, driver: mlx5_pci }")?;
//!     Suite::new(rig).run_over(world, far).assert_passed();
//!     Ok(())
//! }
//! # fn main() {}
//! ```
//!
//! A case states what every driver must do, and compares the rest with what was measured of the
//! port's own: a simulated card that does the same and passes is one a test can rely on.
//!
//! # What real cards have passed
//!
//! A case counts once a real card has passed it. Each was run three times on each card with
//! DPDK 25.11, its frames going to and coming from a raw socket on the cable's other port.
//!
//! | case | ConnectX-6 Lx (`mlx5_pci`) | E810 (`net_ice`) |
//! |---|---|---|
//! | every case not named below (38) | passed | passed |
//! | `dpdk_unmapped_memory` | passed | not yet run |
//!
//! A card that is told to read memory it has no mapping for may take more than one port down
//! with it, which is why the last is left until an E810 can be spared. The suite reports it as
//! owed there, and the simulated E810 is no evidence of what a real one does.
//!
//! Every wait has a deadline on the world's clock and sleeps on that clock between two looks, so
//! a simulated world moves its own time. A [`Wire`] waits as it will.

mod bench;
mod cases;
mod far;
mod frame;
mod rig;
mod simulated;
mod suite;
mod tables;

pub use rig::{Rig, Wire};
pub use simulated::simulated;
pub use suite::Suite;
