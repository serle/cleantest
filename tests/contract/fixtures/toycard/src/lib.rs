//! A whole simulated card and its C library, `libtoycard.so.1`, in a crate of its own: any crate
//! can simulate a device.
//!
//! ```text
//!  calls    the library's entries and their C signatures
//!  card     the card: an `Engine` with queues, doorbells, a peer, faults
//!  library  the fakes: what each C function does to the card
//!  program  the C functions, as a program that uses the library holds them
//! ```
//!
//! A fixture crate: a third-party crate that plugs a card in is what it shows.

pub mod calls;
mod card;
mod library;
mod program;

pub use card::{Completion, Cqe, FLUSHED, Link, RETRY_EXCEEDED, SLOTS, ToyNic};
pub use library::{PROVIDERS, card_of};
pub use program::{TOY, Toy, symbol};
