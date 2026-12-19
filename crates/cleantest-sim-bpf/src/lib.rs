//! Simulated `libbpf.so.1`: a program's BPF objects opened and loaded, their maps, and its XDP
//! programs on the ports of a test world.
//!
//! The program under test opens the object it ships, and its maps and programs are read from
//! that object. No BPF instruction is run: what an XDP program does with a frame is a [`Rule`]
//! the test declares under the program's name, a Rust function that reaches the object's maps.
//!
//! ```
//! use cleantest_sim_bpf::{Rule, Verdict};
//!
//! /// What the object's `steer` does: counts the frames of one Ethernet type in `seen`, and
//! /// hands each to the socket that `xsks` holds for its queue.
//! let steer = Rule::of("steer", |frame| {
//!     if frame.bytes().get(12..14) != Some(&[0x88, 0xb5]) {
//!         return Verdict::Pass;
//!     }
//!     frame.add("seen", frame.queue(), 1);
//!     frame.redirect("xsks", frame.queue(), Verdict::Pass)
//! });
//! // steer.register(&world);
//! # let _ = steer;
//! ```
//!
//! ```yaml
//! world:
//!   host:
//!     devices:
//!       - nic: { ports: [ { name: eth0, cable: eth1 }, { name: eth1 } ] }
//!   libraries: { libbpf.so.1: {} }
//! ```
//!
//! While a program is attached to a port its rule's answer is the only thing that decides where
//! a frame goes: the frames are the world's own, sent by an `AF_XDP` socket on the other end of
//! the cable or put there by the test (`w.network().put("eth0", 0, &frame)`), and one that
//! passes is read with `w.network().taken_by_stack("eth0")`.
//!
//! A rule is the test's word for what its program does. Nothing here checks it: run the same
//! frames through the program on a real port too, as this crate's conformance cases do.
//!
//! # What is not there
//!
//! - The verifier: a program loads unless its rule says it is refused ([`Rule::refused`]).
//! - An object's own globals (`.data`, `.bss`, `.rodata`) as maps, maps of other kinds than
//!   array, hash, socket, ring buffer and arena, and every attach but XDP's.
//! - The time an attach takes, and a link's carrier while a driver rebuilds its rings.

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest-sim-bpf simulates a Linux library for a worldports world, which is Linux's");

#[cfg(feature = "conformance")]
pub mod conformance;
mod library;
mod map;
mod object;
mod rule;
mod shared;

pub use library::PROVIDERS;
pub use rule::{Frame, Rule, Socket, Verdict};
