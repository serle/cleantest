//! Forced moves: how long one is, what is kept of one an event cut, and which threads the
//! kept remainder waits for before it goes on.
//!
//! This is the part of the timing rule most likely to be replaced whole, so it is one object:
//!
//! ```text
//!   in:  a thread started · ended · blocked (edge or none) · its wait ended (and why) ·
//!        passed a spin point · read the clock · a move was cut, or dropped what was kept
//!   out: the length of a forced move · what is kept · may the kept remainder go on
//! ```
//!
//! A thread is waited for from the moment its wait ends while a remainder is kept, whatever
//! state it lands in, and until it has ended, has blocked in a wait that names no thread, or
//! has passed `force_after` spin points since the cut. The last is tested before any lock's
//! edge is looked at: a thread that has paid is not asked again when it queues on a lock.

use std::vec::Vec;

use super::{Cause, Edge};

/// A forced move: what ten thousand polls stand for.
const FORCED_MOVE: u64 = 1_000_000;

/// The length of a forced move.
pub(crate) const fn forced_len() -> u64 {
    FORCED_MOVE
}

/// Whether a thread whose wait ended while a forced move's remainder is kept joins the set
/// the move waits for. Every cause does; a lock's hand-over is the one that may yet change.
const fn joins_waited(cause: Cause) -> bool {
    match cause {
        Cause::Event | Cause::Thread | Cause::LockHandOver | Cause::Started => true,
    }
}

/// What a thread owes before a cut forced move goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owed {
    Nothing,
    /// `force_after` spin points since the cut.
    Count,
    /// A look at the clock and a spin point after it (or the count).
    Look {
        looked: bool,
    },
}

#[derive(Clone, Copy, Debug)]
struct Member {
    /// Spin points since the last cut of a forced move.
    since_cut: u32,
    owed: Owed,
}

/// How a thread stands when the remainder asks whether it may go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Standing {
    /// It has ended.
    Gone,
    Runnable,
    /// It is blocked, and the other threads have passed this many spin points meanwhile.
    Blocked {
        others: u32,
    },
}

/// The forced moves of one run.
#[derive(Debug)]
pub(crate) struct Forced {
    len: u64,
    force_after: u32,
    /// What is left of a forced move an event cut.
    rest: Option<u64>,
    members: Vec<Member>,
}

impl Forced {
    pub(crate) const fn new(len: u64, force_after: u32) -> Self {
        Self {
            len,
            force_after,
            rest: None,
            members: Vec::new(),
        }
    }
    /// The length of a whole forced move.
    pub(crate) const fn len(&self) -> u64 {
        self.len
    }
    /// What is kept of a move an event cut.
    pub(crate) const fn rest(&self) -> Option<u64> {
        self.rest
    }
    /// A thread starts.
    pub(crate) fn started(&mut self) {
        let owed = if self.rest.is_some() && joins_waited(Cause::Started) { Owed::Count } else { Owed::Nothing };
        self.members.push(Member { since_cut: 0, owed });
    }
    /// A thread ended: it is waited for no longer.
    pub(crate) fn ended(&mut self, t: usize) {
        self.members[t].owed = Owed::Nothing;
    }
    /// A thread blocked: in a wait that names no thread it is waited for no longer.
    pub(crate) fn blocked(&mut self, t: usize, edge: Edge) {
        if edge == Edge::Unnamed {
            self.members[t].owed = Owed::Nothing;
        }
    }
    /// A thread's wait ended, whatever state it lands in: it is waited for, unless it has
    /// paid its count since the cut.
    pub(crate) fn wait_ended(&mut self, t: usize, cause: Cause) {
        let member = &mut self.members[t];
        if self.rest.is_some() && joins_waited(cause) && member.since_cut < self.force_after {
            member.owed = Owed::Count;
        }
    }
    /// A thread passed a spin point.
    pub(crate) fn spun(&mut self, t: usize) {
        let member = &mut self.members[t];
        member.since_cut = member.since_cut.saturating_add(1);
        match member.owed {
            Owed::Look { looked: true } => member.owed = Owed::Nothing,
            Owed::Count | Owed::Look { looked: false } if member.since_cut >= self.force_after => member.owed = Owed::Nothing,
            _ => {}
        }
    }
    /// A thread read the clock.
    pub(crate) fn read(&mut self, t: usize) {
        if let Owed::Look { looked } = &mut self.members[t].owed {
            *looked = true;
        }
    }
    /// Whether the kept remainder may go on: nobody is waited for. A member that is blocked
    /// is let go once the others have passed `force_after` spin points while it was.
    pub(crate) fn goes_on(&self, standing: impl Fn(usize) -> Standing) -> bool {
        !self.members.iter().enumerate().any(|(t, member)| match (member.owed, standing(t)) {
            (Owed::Nothing, _) | (_, Standing::Gone) => false,
            (_, Standing::Blocked { others }) => others < self.force_after,
            (_, Standing::Runnable) => true,
        })
    }
    /// A forced move was made and `left` of it is kept (nothing, when no event cut it). After
    /// a cut one tick `short` of an event, each clock reader `counts` names owes a look.
    pub(crate) fn moved(&mut self, left: u64, short: bool, counts: impl Fn(usize) -> bool) {
        self.rest = (left > 0).then_some(left);
        if left > 0 {
            for (t, member) in self.members.iter_mut().enumerate() {
                member.since_cut = 0;
                member.owed = if short && counts(t) { Owed::Look { looked: false } } else { Owed::Nothing };
            }
        }
    }
    /// A quiet move moved the clock: what was kept is dropped.
    pub(crate) const fn dropped(&mut self) {
        self.rest = None;
    }
}
