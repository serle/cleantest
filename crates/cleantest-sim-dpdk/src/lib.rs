//! Simulated Ethernet cards and the DPDK that drives them: `librte_eal.so.26` and the three
//! files beside it.
//!
//! A test that uses the crate declares the cards and the library's files in its world, and the
//! program under test starts the EAL and runs its ports as it does on real cards:
//!
//! ```yaml
//! world:
//!   host:
//!     devices:
//!       - nic: { name: wire0, driver: mlx5_pci, pci: "0000:01:00.0" }
//!       - nic: { name: wire1, driver: mlx5_pci, pci: "0000:01:00.1" }
//!   links: [ { cable: [wire0, wire1], mtu: 9000 } ]
//!   libraries:
//!     librte_eal.so.26: {}
//!     librte_mempool.so.26: {}
//!     librte_mbuf.so.26: {}
//!     librte_ethdev.so.26: {}
//!   faults: { wire1.rx: { nth: 3, drop: true } }
//! ```
//!
//! ```text
//!  the program ──tx_burst──► the transmit queue
//!                               │ after `latency`, in order: the card reads the packet's bytes now
//!                               ▼
//!                            the link ──► the other end's card: its addresses, its rules, a descriptor
//!                                             │ the bytes land piece by piece in the buffers
//!                                             ▼
//!  the program ◄──rx_burst─────────────── the receive queue, once the last piece is there
//! ```
//!
//! # What a card does
//!
//! It is a ConnectX-6 Lx (`driver: mlx5_pci`) or an E810 (`driver: net_ice`), and each differs
//! from the other where the two were measured to: how a frame is split or scattered over
//! buffers, when buffers are taken from a pool and sent packets given back to it, what is
//! counted, and which call is refused with what. The cases that say the simulated card does
//! what the real one does are in `conformance` (the feature of that name). One difference a
//! program should expect: an E810 gets its link anew at a start, so it may receive nothing for a
//! tenth of a second, or work for a moment and then lose the link for two seconds.
//!
//! A pool's packets are real ones, in pages of the world's, that the header's inline code works
//! on. A card reads a packet as it sends it and not at the call, so a program that writes to a
//! packet it has handed over sends what it wrote; a packet given back twice fails the test.
//! Memory of the program's own is reached once it is mapped for the port's device, and never
//! after it is unmapped.
//!
//! A card of which the entry names a port shares that port with the kernel of the world: a frame
//! for none of the card's addresses, or that comes while the program's port is stopped, goes to the
//! port's `AF_XDP` program and the kernel's stack.
//!
//! # What is not there
//!
//! Hashing over queues (a flow rule to a queue is there), interrupts, time stamps on frames,
//! checksum and segmentation offloads, rules on anything but the Ethernet header, splits by
//! protocol, secondary processes, and DPDK's own software ports (`--vdev`). A call that asks for
//! one is refused as a driver that lacks it refuses.

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest-sim-dpdk simulates a Linux library for a worldports world, which is Linux's");

#[cfg(feature = "conformance")]
pub mod conformance;
#[cfg(feature = "conformance")]
mod exports;
mod library;
mod model;
mod nic;
mod pool;

pub use library::{PROVIDERS, shared as eal};
pub use nic::{DpdkNic, Keys, Link, Rx, Tx, Work};
