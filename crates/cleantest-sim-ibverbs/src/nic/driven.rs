//! Queues the program writes and reads itself, with no call of the library's: what a library of
//! such queues gives the card ([`DrivenSends`], [`DrivenCompletions`]), and the card's side of
//! them.
//!
//! ```text
//!  the library's crate                          this one
//!  knows the bytes of its requests and          knows the pairs, the keys, time and faults
//!  completions, and where its memory is
//!    nic.sends_at(qp)                  ──►        how long the queue is, and where it stands
//!    nic.drive_sends(qp, half)         ──►        kept until the pair is destroyed
//!                                      ◄──        half.rung()     at each look at the card
//!                                      ◄──        half.write(..)  as a request completes
//! ```

use cleantest_sim::device::Outbox;
use devlib_ibverbs::abi::{ibv_cq, ibv_qp, ibv_qp_state as State, ibv_wc_opcode, ibv_wc_status};

use super::{
    RdmaNic,
    pairs::{Request, Verb, Word},
};

/// A range of registered memory a request names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    /// Where it starts, as the card knows the registration.
    pub addr: u64,
    /// How many bytes.
    pub len: u32,
    /// The registration's key.
    pub key: u32,
}

/// A send queue the program writes itself, as the crate of the library that handed it over
/// reads it. Dropped as the pair is destroyed.
pub trait DrivenSends: Send {
    /// The requests rung since the last look, oldest first.
    fn rung(&mut self) -> Rung;
    /// The library posted a request of `blocks` blocks of its own: the queue stands that much
    /// further. `false` where the program has written to it, so the two would overwrite each
    /// other.
    fn posted(&mut self, blocks: u32) -> bool;
    /// The pair was reset: the queue starts again at its first block.
    fn reset(&mut self);
}

/// What a look at a driven send queue found.
#[derive(Debug, Default)]
pub struct Rung {
    /// The requests, in the order they lie in the queue.
    pub requests: Vec<DrivenRequest>,
    /// What the program did that a real card would not carry out as it meant: the test fails
    /// with it.
    pub broken: Option<String>,
}

/// A request read from a driven queue.
#[derive(Debug)]
pub struct DrivenRequest {
    /// How many blocks of the queue it takes.
    pub blocks: u32,
    /// What it does.
    pub verb: DrivenVerb,
    /// Its bytes on this side.
    pub data: DrivenData,
    /// Whether it completes when it succeeds.
    pub signalled: bool,
    /// Whether the receive it takes is solicited.
    pub solicited: bool,
}

/// What a driven request does. An immediate is the word as it lies in memory.
#[derive(Clone, Copy, Debug)]
pub enum DrivenVerb {
    /// A message into a receive of the peer's.
    Send {
        /// The word it carries.
        immediate: Option<u32>,
    },
    /// A write into the peer's memory.
    Write {
        /// Where, as the peer's card knows it.
        addr: u64,
        /// The peer registration's key.
        key: u32,
        /// The word a receive of the peer's is taken for.
        immediate: Option<u32>,
    },
    /// A read of the peer's memory.
    Read {
        /// Where, as the peer's card knows it.
        addr: u64,
        /// The peer registration's key.
        key: u32,
    },
    /// Stores `swap` in 8 bytes of the peer's that hold `compare`.
    Swap {
        /// Where, as the peer's card knows it.
        addr: u64,
        /// The peer registration's key.
        key: u32,
        /// What they must hold.
        compare: u64,
        /// What is stored.
        swap: u64,
    },
    /// Adds to 8 bytes of the peer's.
    Add {
        /// Where, as the peer's card knows it.
        addr: u64,
        /// The peer registration's key.
        key: u32,
        /// How much.
        add: u64,
    },
}

/// A driven request's bytes on this side.
#[derive(Debug)]
pub enum DrivenData {
    /// In registered memory.
    Registered(Vec<Piece>),
    /// Copied into the request.
    Inline(Vec<u8>),
}

/// A completion queue the program reads itself, as the crate of the library that handed it over
/// writes it. Dropped as the queue is destroyed.
pub trait DrivenCompletions: Send {
    /// Writes one completion; `false` where the program has not given the place back, so the
    /// queue overran.
    fn write(&mut self, done: &DrivenCompletion<'_>) -> bool;
    /// What the program armed the queue for since the last look.
    fn armed(&mut self) -> Option<Arming>;
    /// Whether a completion waits that the program has not taken.
    fn waits(&self) -> bool;
    /// The channel was told of a completion.
    fn told(&mut self);
}

/// Which completion an armed queue tells its channel of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arming {
    /// The next one.
    Next,
    /// The next one that is solicited or says a request failed.
    Solicited,
}

/// A send request's completion, for a driven queue.
#[derive(Clone, Copy, Debug)]
pub struct DrivenCompletion<'a> {
    /// The pair's number.
    pub pair: u32,
    /// The index of the request's first block, as the card counts them.
    pub block: u16,
    /// What the request did.
    pub opcode: ibv_wc_opcode,
    /// How it ended.
    pub status: ibv_wc_status,
    /// The vendor's code of a failure.
    pub vendor_err: u32,
    /// How many bytes a read or an atomic brought back.
    pub byte_len: u32,
    /// Those bytes, where the completion carries them and the request's own memory does not get
    /// them.
    pub carried: Option<&'a [u8]>,
}

/// How long a pair's queues are and where they stand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SendsAt {
    /// The pair's number.
    pub pair: u32,
    /// How many blocks of 64 bytes the send queue has.
    pub blocks: u32,
    /// How many blocks were posted to it.
    pub posted: u32,
    /// How many receives the receive queue has.
    pub receives: u32,
    /// How many bytes one receive takes.
    pub receive_bytes: u32,
    /// How many receives were posted to it.
    pub received: u32,
}

/// How long a completion queue is and where it stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompletionsAt {
    /// The queue's number.
    pub number: u32,
    /// How many entries it has, a power of two.
    pub entries: u32,
    /// How many completions were taken from it.
    pub taken: u32,
    /// Whether receives complete to it.
    pub receives: bool,
}

impl RdmaNic {
    /// The kernel driver the card's entry names.
    #[must_use]
    pub const fn driver(&self) -> &'static str {
        self.model.driver
    }

    /// The pair's queues; `None` where the pair is not this card's.
    #[must_use]
    pub fn sends_at(&self, qp: *mut ibv_qp) -> Option<SendsAt> {
        let (number, pair) = self.pairs.iter().find(|(_, p)| p.at() == qp.addr())?;
        Some(SendsAt {
            pair: *number,
            blocks: pair.blocks,
            posted: pair.posted,
            receives: pair.cap.max_recv_wr,
            receive_bytes: pair.cap.max_recv_sge * 16,
            received: pair.received,
        })
    }

    /// Hands the pair's send queue to the program, which writes it as `half` reads it. A pair
    /// handed over before keeps the half it has.
    pub fn drive_sends(&mut self, qp: *mut ibv_qp, half: Box<dyn DrivenSends>) {
        if let Some(pair) = self.pairs.values_mut().find(|p| p.at() == qp.addr()) {
            pair.driven.get_or_insert(half);
        }
    }

    /// The completion queue; `None` where it is not this card's.
    #[must_use]
    pub fn completions_at(&self, cq: *mut ibv_cq) -> Option<CompletionsAt> {
        let queue = self.completions.get(&cq.addr())?;
        Some(CompletionsAt {
            number: queue.number(),
            entries: u32::try_from(queue.holds).unwrap_or(u32::MAX).saturating_add(1),
            taken: queue.taken,
            receives: self.pairs.values().any(|p| p.recv_cq == cq.addr()),
        })
    }

    /// Hands the completion queue to the program, with what waits in it. One handed over before
    /// keeps the half it has.
    pub fn drive_completions(&mut self, cq: *mut ibv_cq, mut half: Box<dyn DrivenCompletions>) {
        let Some(queue) = self.completions.get_mut(&cq.addr()).filter(|q| q.driven.is_none()) else {
            return;
        };
        for done in queue.ready.drain(..) {
            half.write(&done.driven());
        }
        queue.driven = Some(half);
    }

    /// Reads every queue the program writes itself.
    pub(super) fn look_at_driven(&mut self, out: &mut Outbox<'_, Self>) {
        let rung: Vec<(u32, Rung)> = self.pairs.iter_mut().filter_map(|(n, p)| Some((*n, p.driven.as_mut()?.rung()))).collect();
        for (number, Rung { requests, broken }) in rung {
            for request in requests {
                self.take_driven(number, request, out);
            }
            if let Some(why) = broken {
                out.fail(format_args!("pair {number:#x}: {why}"));
            }
        }
        let armed: Vec<(usize, Arming)> = self.completions.iter_mut().filter_map(|(at, q)| Some((*at, q.driven.as_mut()?.armed()?))).collect();
        for (queue, which) in armed {
            self.arm_for(queue, which == Arming::Solicited, out);
        }
    }

    /// Takes one request the program rang for.
    fn take_driven(&mut self, number: u32, request: DrivenRequest, out: &mut Outbox<'_, Self>) {
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        if !matches!(pair.state(), State::RTS | State::ERR) {
            return out.fail(format_args!("pair {number:#x}: rung in state {:?}, where no request is sent", pair.state()));
        }
        let waiting: u32 = pair.sends.iter().map(|s| s.request.blocks).sum();
        if waiting + request.blocks > pair.blocks {
            out.fail(format_args!("pair {number:#x}: its send queue was written over requests the card had not done"));
        }
        self.enqueue(number, request.into(), out);
    }
}

impl From<DrivenRequest> for Request {
    fn from(r: DrivenRequest) -> Self {
        let (pieces, inline) = match r.data {
            DrivenData::Registered(pieces) => (pieces, None),
            DrivenData::Inline(bytes) => (Vec::new(), Some(bytes)),
        };
        let verb = match r.verb {
            DrivenVerb::Send { immediate } => Verb::Send {
                word: immediate.map_or(Word::None, Word::Immediate),
            },
            DrivenVerb::Write { addr, key, immediate } => Verb::Write { addr, key, word: immediate },
            DrivenVerb::Read { addr, key } => Verb::Read { addr, key },
            DrivenVerb::Swap { addr, key, compare, swap } => Verb::Swap { addr, key, compare, swap },
            DrivenVerb::Add { addr, key, add } => Verb::Add { addr, key, add },
        };
        Self {
            wr_id: 0,
            pieces,
            inline,
            signalled: r.signalled,
            solicited: r.solicited,
            verb,
            block: 0,
            blocks: r.blocks,
        }
    }
}
