//! What a [`Far`](super::Far) asks of its surroundings.

use std::net::Ipv4Addr;

use worldports::Timestamp;

use super::segment::Segment;

/// What became of bytes put into a half.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Put {
    /// So many of them were taken; fewer than given, and the pair is full.
    Taken(usize),
    /// The program's end is closed.
    Broken,
}

/// What a half had to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Got {
    Bytes(usize),
    Nothing,
    /// The program writes no more.
    End,
    /// The program closed its end with bytes unread.
    Broken,
}

/// The network's end of the pair under a program's socket.
pub(crate) trait Half {
    /// Gives the program as many of `bytes` as the pair has room for.
    fn put(&mut self, bytes: &[u8]) -> Put;
    /// Takes what the program wrote, as much as `into` holds.
    fn get(&mut self, into: &mut [u8]) -> Got;
    /// How many bytes the program wrote that [`get`](Self::get) has yet to take.
    fn waiting(&mut self) -> usize;
    /// Whether the program closed its end with bytes unread, asked without reading what it wrote.
    fn broken(&mut self) -> bool;
    /// The program reads the end of the stream, after what it has.
    fn shut_writing(&mut self);
    /// The same, and the program can write no more.
    fn shut(&mut self);
}

/// The way into a listening program's accept queue.
pub(crate) trait Door {
    type Half: Half;
    /// Puts a connection into the queue and answers its half; `None`, if it takes none now.
    fn admit(&mut self) -> Option<Self::Half>;
}

/// The machine's way out, and its draws.
pub(crate) trait Line {
    /// Hands `segment` to the link; answers when its last byte leaves the machine.
    fn send(&mut self, segment: Segment) -> Timestamp;
    /// The most bytes of the next segment from `from` to `to`: at least 1, at most [`TRAIN`](super::TRAIN).
    fn train(&mut self, from: Ipv4Addr, to: Ipv4Addr) -> usize;
    /// A number for a new connection, never 0.
    fn number(&mut self) -> u64;
    /// Whether the machine has the address `at`.
    fn is_own(&self, at: Ipv4Addr) -> bool;
}
