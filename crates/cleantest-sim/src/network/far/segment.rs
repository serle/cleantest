//! What two ends of a connection tell each other.

use std::{net::SocketAddrV4, sync::Arc};

/// A connection's four numbers, as one of its ends sees them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Pair {
    pub(crate) own: SocketAddrV4,
    pub(crate) far: SocketAddrV4,
}

/// One message between two ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Segment {
    pub(crate) from: SocketAddrV4,
    pub(crate) to: SocketAddrV4,
    /// The sender's number of this connection.
    pub(crate) sender: u64,
    /// The number the sender knows of the receiver's; 0 in a `Syn`.
    pub(crate) receiver: u64,
    pub(crate) what: What,
}

/// What a segment says. Offsets count bytes from the connection's start, and the end of the bytes
/// counts as one more. A `stamp` tells one sending of the
/// sender from every other, and the answer gives it back as `echo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum What {
    /// "May I? And you may send up to `room`."
    Syn { room: u64, stamp: u64 },
    /// "Yes, and you may send up to `room`."
    SynAck { room: u64, stamp: u64, echo: Option<u64> },
    /// Bytes from offset `at`; with `end`, the last there are.
    Data { at: u64, bytes: Arc<[u8]>, end: bool, stamp: u64 },
    /// "I have everything before `upto`; send up to `room`."
    Ack { upto: u64, room: u64, echo: Option<u64> },
    /// "There is no such connection."
    Reset,
}

impl Segment {
    /// The four numbers at the end that receives this.
    pub(super) const fn pair(&self) -> Pair {
        Pair { own: self.to, far: self.from }
    }

    /// The `Reset` that answers this: it names the connection this segment's sender has in mind.
    pub(super) const fn refusal(&self) -> Self {
        Self {
            from: self.to,
            to: self.from,
            sender: self.receiver,
            receiver: self.sender,
            what: What::Reset,
        }
    }
}
