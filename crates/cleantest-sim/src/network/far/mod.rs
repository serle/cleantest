//! TCP between machines: the connections of one machine whose far end is on another.
//!
//! A program's descriptor is one end of a real pair of sockets, and the other end, the *half*, is
//! kept here with two small stores: bytes the peer has not acknowledged yet, and bytes the pair
//! had no room for. Between two such ends travel segments.
//!
//! Nothing here knows a world, a clock, a thread or a link. A [`Far`] is told what the program
//! did, which segment arrived and what time it is. It hands segments to the [`Line`], leaves
//! readiness to the pair, and answers when it next wants to be asked.

mod conn;
mod error;
mod half;
mod program;
mod segment;
mod store;
// No unsafe code is here, and its thousands of runs are too slow for Miri.
#[cfg(all(test, not(miri)))]
mod tests;
mod timer;
mod wards;

pub(crate) use self::{
    conn::{KeepAlive, Options},
    error::CallError,
    half::{Door, Got, Half, Line, Put},
    segment::{Pair, Segment, What},
    store::{ConnId, Far, ListenerId, Told},
};

/// The bytes each of a connection's two stores holds.
const STORE: usize = 64 * 1024;
/// The most bytes of one segment.
pub(crate) const TRAIN: usize = 16 * 1024;
