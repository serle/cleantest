//! Simulated RDMA cards and `libibverbs.so.1`, the library that drives them.
//!
//! A test that uses the crate declares the cards and the library in its world, and the program
//! under test binds and calls the verbs as it does on a real card:
//!
//! ```yaml
//! world:
//!   host:
//!     devices:
//!       - nic: { name: mlx5_0, driver: mlx5_core, address: 192.168.10.1 }
//!       - nic: { name: mlx5_1, driver: mlx5_core, address: 192.168.10.2 }
//!   links: [ { cable: [mlx5_0, mlx5_1] } ]
//!   libraries: { libibverbs.so.1: {} }
//!   faults: { mlx5_0.wc: { nth: 3, ends: RETRY_EXC_ERR } }
//! ```
//!
//! ```text
//!  the program ──ibv_post_send──► fake ──► the pair's send queue
//!                                             │ trains of packets, once the line is free
//!                                             ▼
//!                                       the link: loses, delays, is cut
//!                                             │
//!                                             ▼
//!                                       the peer card: keys, access, a receive ──► its memory
//!                                             │ its word: done, refused, not ready, the bytes read
//!                                             ▼ over the same link
//!  the program ◄──ibv_poll_cq──── fake ◄── the completion queue ──► the channel, if armed
//! ```
//!
//! # What a card does
//!
//! It is a ConnectX-6 Lx (`driver: mlx5_core`) or an E810 (`driver: ice`), and each differs from
//! the other where the two were measured to: [`ProviderFacts`](devlib_ibverbs::ProviderFacts)
//! holds the measurements, and the card is driven by them. The cases that say the simulated card
//! does what the real one does are in `conformance` (the feature of that name).
//!
//! Two cards reach each other over the links the world declares, and a pair does not connect
//! (`ETIMEDOUT`) to an address none leads to. A card's own addresses are reached inside it. The
//! port's active MTU is the largest whose packets fit the link.
//!
//! The two halves of a pair know only what the link brought them:
//!
//! - A lost request is sent again, from the first byte the peer misses, until the tries run out. So
//!   `RETRY_EXC_ERR` does not say that the peer did nothing: where its answer was lost, the bytes
//!   are there, and a link cut on the way leaves a write half done.
//! - In a scheduled run the bytes of a write, a message or a read land in pieces of whole 64-byte
//!   lines, in any order, with the program running between. A program that takes a flag at the end
//!   of a write for its end, with no completion, finds it before the data under some seed. Lines are
//!   counted from the start of the registration, and never end inside an aligned word of 8 bytes.
//! - Atomics are atomic among one card's own. A store of the program's may fall between the read
//!   and the write of one, and is lost. One whose answer is lost is answered again, and done once.
//!
//! Where the verbs leave something open and nobody has measured it, the card does the stricter
//! thing, so a program that passes here relies on nothing a real card was not seen to give: an
//! E810 is given no more sends than the depth it reports, though the real one takes more.
//!
//! An E810 whose peer is silent and whose `retry_cnt` is 0 was seen to wait for good. The card does
//! so after one lost packet too, which is *unproven*: nobody has measured it.
//!
//! # What is not there
//!
//! A read and a write behind it are done in their order, so a missing `IBV_SEND_FENCE` is not
//! caught. The link has no congestion control: a card sends at the line's rate.
//!
//! Reliable connections only. Datagrams and address handles (`ibv_create_ah`), device memory,
//! `ibv_advise_mr` and type 1 windows are absent, and a table that asks for one is told so, as by
//! a library that lacks it.

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest-sim-ibverbs simulates a Linux library for a worldports world, which is Linux's");

#[cfg(feature = "conformance")]
pub mod conformance;
#[cfg(feature = "conformance")]
mod exports;
mod library;
mod measured;
mod model;
mod nic;
mod object;

pub use library::{PROVIDERS, card_of_device};
pub use nic::{Device, Keys, Port, RdmaNic, Wc, Work};

/// Queues the program writes and reads itself: what the crate of a library that hands them over
/// gives the card it found with [`card_of_device`] or asked by a queue's address.
pub mod driven {
    pub use crate::nic::{Arming, CompletionsAt, DrivenCompletion, DrivenCompletions, DrivenData, DrivenRequest, DrivenSends, DrivenVerb, Piece, Rung, SendsAt};
}
