//! The verbs conformance cases: what a reliable connection, its completions, its events and its
//! memory windows must do, judged by the same code on a real card and on a simulated one.
//!
//! A [`Suite`] is given a [`Rig`], the two ports to run between, and an
//! [`Armed`](cleantest_conformance::Armed) world. It binds `libibverbs.so.1` through that world, so
//! whoever supplies the world supplies the library.
//!
//! ```no_run
//! use cleantest_conformance::{Armed, RigError};
//! use cleantest_sim_ibverbs::conformance::{Rig, Suite};
//!
//! fn judge(world: &impl Armed) -> Result<(), RigError> {
//!     let rig = Rig::from_yaml(
//!         "
//!         a: { device: mlx5_0, gid: 3 }
//!         b: { device: mlx5_1, gid: 3 }
//!         identity: { vendor: 0x02c9, part: 4127 }
//!         ",
//!     )?;
//!     Suite::new(rig).run(world).assert_passed();
//!     Ok(())
//! }
//! # fn main() {}
//! ```
//!
//! Each case makes its own queue pairs, states what every provider must do, and compares the
//! rest with the provider's [`ProviderFacts`](devlib_ibverbs::ProviderFacts): a simulated card
//! that is driven by the same facts and passes is one a test can rely on. A card with no facts
//! fails those cases, saying what it was seen to do.
//!
//! # What real cards have passed
//!
//! A case counts once a real card has passed it. Each was run three times on each card, with
//! its code as it stands here: between the two ports over their cable, and on either port
//! looped back on itself.
//!
//! | case | ConnectX-6 Lx (part 4127, firmware 26.38.1002) | E810 (part 5531, firmware 1.71) |
//! |---|---|---|
//! | every case not named below (24) | passed | passed |
//! | `verbs_window`, `verbs_window_outlives_memory` | passed | absent: it allocates no type 2 window |
//! | `verbs_device_fatal` | not yet run | not yet run |
//!
//! Nothing brings a real card's fatal error about on request, so what the simulated card does
//! there is the verbs' own text and no measurement.
//!
//! The layout of the C types is not a case: the simulated card uses the driver crate's own,
//! which that crate checks against the installed header.
//!
//! Every wait has a deadline on the world's clock, and spins through
//! [`World::spin_poll_by`](worldports::World::spin_poll_by) or parks in the world's `poll_by`,
//! so a simulated world moves its own time.

mod cases;
mod link;
mod memory;
mod rig;
mod simulated;
mod suite;
mod tables;

pub use rig::{Identity, Port, Rig};
pub use simulated::simulated;
pub use suite::{DEVICE_FATAL, PORT_DOWN, PORT_UP, Suite};
