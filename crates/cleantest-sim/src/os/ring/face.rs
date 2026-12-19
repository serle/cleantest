//! A ring as a wait on its descriptor sees it. The ring itself is its caller's, and moves only
//! inside its caller's calls; after each it leaves here the instants its next completions come
//! at, so a poll of the descriptor by another thread finds it readable when one is due.

use std::{
    os::fd::{AsFd as _, BorrowedFd, OwnedFd},
    sync::{Mutex, MutexGuard, PoisonError},
    vec::Vec,
};

use worldports::Timestamp;

use super::core::RingCore;
use cleantest_process::kernel as raw;

/// What a ring shows through its descriptor, one end of a Unix pair.
pub(crate) struct Face {
    /// The world's end: a byte sent on it makes the program's readable.
    end: OwnedFd,
    state: Mutex<State>,
}

/// What the ring left after its last call.
#[derive(Default)]
struct State {
    /// The instant of each completion posted and of each operation's to come.
    due: Vec<Timestamp>,
    /// The instant of each operation not yet run: what the ring's next call finds changes there.
    runs: Vec<Timestamp>,
    /// The descriptors its waiting operations wait on.
    waits: Vec<libc::pollfd>,
    /// How many were due when the descriptor last showed it.
    told: usize,
}

impl Face {
    pub(crate) fn new(end: OwnedFd) -> Self {
        Self {
            end,
            state: Mutex::new(State::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes `fd`, the program's end, readable if something of the ring's is due at `now`, and
    /// not otherwise; each completion more is a new edge. `ready` counts the descriptors that are.
    pub(crate) fn show(&self, fd: BorrowedFd<'_>, now: Timestamp, ready: impl FnOnce(&mut [libc::pollfd]) -> usize) {
        let mut s = self.lock();
        let mut waits = s.waits.clone();
        let woken = if waits.is_empty() { 0 } else { ready(&mut waits) };
        let due = s.due.iter().filter(|t| **t <= now).count() + woken;
        if due > s.told {
            raw::nudge(self.end.as_fd());
        } else if due == 0 && s.told > 0 {
            raw::drained(fd);
        }
        s.told = due;
    }

    /// The next instant past `now` at which something of the ring's is due.
    pub(crate) fn next(&self, now: Timestamp) -> Option<Timestamp> {
        self.lock().due.iter().filter(|t| **t > now).min().copied()
    }

    /// The next instant past `seen` at which a call of the ring's may answer otherwise.
    pub(crate) fn turns(&self, seen: Timestamp) -> Option<Timestamp> {
        let s = self.lock();
        s.due.iter().chain(&s.runs).filter(|t| **t > seen).min().copied()
    }
}

impl RingCore {
    /// Leaves what is to come for a wait on the descriptor.
    pub(crate) fn leaves(&self) {
        let posted = self.cq.iter().map(|d| d.due);
        let to_run = self.flight.iter().filter(|o| o.armed && !o.waits()).map(|o| Self::after(o.exec_at, o.latency));
        let runs = self.flight.iter().filter(|o| o.armed && o.looked.is_none()).map(|o| o.exec_at);
        let waits = self.polled(|o| o.armed && o.waits());
        let mut s = self.face.lock();
        s.due = posted.chain(to_run).collect();
        s.runs = runs.collect();
        s.waits = waits;
    }
}
