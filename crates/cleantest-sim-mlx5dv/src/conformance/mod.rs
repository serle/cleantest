//! The conformance cases of queues the program drives itself, judged by the same code on a real
//! `ConnectX` and on a simulated one.
//!
//! A [`Suite`] is given the [`Rig`] of the verbs suite, two ports to run between, and an
//! [`Armed`](cleantest_conformance::Armed) world, through which it binds both libraries.
//!
//! ```no_run
//! use cleantest_conformance::{Armed, RigError};
//! use cleantest_sim_mlx5dv::conformance::{Rig, Suite};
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
//! Side `a` drives its queues itself, through `devlib-mlx5dv`; side `b` is verbs' own.
//!
//! # What real cards have passed
//!
//! A case counts once a real card has passed it. All 14 passed three times on a `ConnectX`-6 Lx
//! (part 4127, firmware 26.38.1002), between its two ports over their cable, and three times on
//! one port looped back on itself.
//!
//! What the card does that the simulated one does not: where a send that finds no receive comes
//! close behind a request the peer refuses (0.3 ms later is far enough), the refusal is lost. The refused request then ends with `TRANSPORT_RETRY_EXC_ERR` after every retry,
//! some 3.7 s at the usual timer, and not with `REMOTE_ACCESS_ERR`. The simulated card always
//! says the refusal.

mod cases;
mod link;
mod suite;

pub use cleantest_sim_ibverbs::conformance::{Identity, Port, Rig, simulated};
pub use suite::Suite;
