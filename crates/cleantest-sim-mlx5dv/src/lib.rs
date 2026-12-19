//! A simulated `libmlx5.so.1` over the cards of [`cleantest_sim_ibverbs`]: a queue pair's send
//! queue and a completion queue in memory, which the program writes and reads itself.
//!
//! A test declares both libraries and its cards, and the program under test asks
//! `mlx5dv_init_obj` where its queues are, as it does on a real `ConnectX`:
//!
//! ```yaml
//! world:
//!   host:
//!     devices:
//!       - nic: { name: mlx5_0, driver: mlx5_core, address: 192.168.10.1 }
//!       - nic: { name: mlx5_1, driver: mlx5_core, address: 192.168.10.2 }
//!   links: [ { cable: [mlx5_0, mlx5_1] } ]
//!   libraries: { libibverbs.so.1: {}, libmlx5.so.1: {} }
//!   faults: { mlx5_0.wc: { nth: 3, ends: RETRY_EXC_ERR } }
//! ```
//!
//! ```text
//!  the program ── writes a request, the record, the doorbell ──► memory
//!                                          │ the card looks: a call of any library ended,
//!                                          │ or the program polled and found nothing
//!                                          ▼
//!                                   the card of cleantest-sim-ibverbs: keys, the peer, time
//!                                          │
//!  the program ◄── reads a completion ──── memory ──► the channel, if it was armed
//! ```
//!
//! The card is one for both libraries, so a fault armed on it meets a request whichever way it
//! was posted.
//!
//! # What fails the test
//!
//! A real card carries out something else, or nothing, and says little of it. Here the test
//! fails and is told:
//!
//! - a doorbell for a request the record does not count, and a request with another pair's
//!   number, or another index than its place;
//! - a request written over one the card had not done;
//! - `ibv_post_send` on a send queue the program has written to, and `ibv_poll_cq` or
//!   `ibv_req_notify_cq` on a completion queue it was handed.
//!
//! A request whose doorbell is never rung is never sent, and that says nothing: the program waits
//! for its completion in vain, as on the card.
//!
//! # What is not there
//!
//! Receives stay the library's: a receive queue written directly, and receives that complete to
//! a queue the program was handed, fail the test. So do the other objects `mlx5dv_init_obj`
//! knows, signed requests (`MLX5_QP_SIGNATURE`), and operations other than those of
//! [`devlib_mlx5dv::abi::mlx5_opcode`].
//!
//! Each pair has a register of its own. A real context gives its first four pairs one each, and
//! later ones share.

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest-sim-mlx5dv simulates a Linux library for a worldports world, which is Linux's");

mod completions;
#[cfg(feature = "conformance")]
pub mod conformance;
mod library;
mod sends;

pub use library::PROVIDERS;
