//! The scheduler on the machine's clock: a token that may be free, deadlines that come by
//! themselves, the door of the real libraries, and their own threads.
//!
//! ```text
//!   holder ── blocks, nobody runnable ──► the token is free
//!      a waiter's deadline comes   ─► came()  ─┐
//!      a guest changes something   ─► passed() ├─► a seeded pick takes the free token
//!      a part's event is due       ─► passed() ┘
//! ```
//!
//! Whoever looks at what it waits for and then blocks does both under the scheduler's lock: a
//! guest may act between the two, and its wake would be lost.

use std::{format, string::String, sync::Arc, vec::Vec};

use cleantest_process::gate::Gate;

use super::{Core, Next, State, Thread, Tid, Wait, Woke, put_choice, take_choice};
use crate::sched::{
    place::Home,
    timing::{Cause, Edge},
};

/// The thread inside a real library's code, and the call it entered by.
#[derive(Debug)]
pub(super) struct Door {
    pub(super) owner: Tid,
    /// Calls it is inside, one within another.
    depth: u32,
    pub(super) entry: &'static str,
    may_wait: bool,
}

/// A library's own thread: where it waits. It holds no token, so it stops nobody.
#[derive(Debug)]
pub(super) struct Guest(Arc<Gate>);

/// The choices a run on the machine's clock records: a poll loop may pass more points than
/// there is memory for, and a replay follows only the first of them.
const RECORDED: usize = 1 << 20;

impl Thread {
    /// Whether the run waits for it no more: it ended, or was never the run's.
    pub(super) fn is_gone(&self) -> bool {
        self.guest.is_some() || matches!(self.state, State::Ended)
    }
    /// Lets a guest go on: what it waited for happened. Any other thread waits to be picked.
    pub(super) fn let_go(&self) {
        if let Some(Guest(gate)) = &self.guest {
            gate.post();
        }
    }
}

impl Core {
    /// Whether time is the machine's.
    pub(crate) const fn is_real(&self) -> bool {
        self.real
    }
    /// The thread that holds the token.
    pub(crate) const fn runs(&self) -> Option<Tid> {
        self.running
    }
    /// Whether nobody holds the token.
    pub(crate) const fn is_free(&self) -> bool {
        self.running.is_none()
    }
    /// A library's own thread makes its first call of the world: it waits at `gate`.
    pub(crate) fn guest(&mut self, name: &str, gate: Arc<Gate>) -> Tid {
        let t = self.spawn(name, Home::NONE);
        self.threads[t].guest = Some(Guest(gate));
        self.threads[t].number = 0;
        t
    }
    /// A guest is gone, or makes another run's calls from here.
    pub(crate) fn guest_gone(&mut self, me: Tid) {
        self.threads[me].state = State::Ended;
        self.timing.end(me);
        self.locks.retain(|_, holder| *holder != me);
        self.cells.retain(|_, (maker, _)| *maker != me);
    }
    /// A guest begins to wait; it gives up nothing.
    pub(crate) fn guest_waits(&mut self, me: Tid, wait: Wait, deadline: u64) {
        self.seq += 1;
        self.threads[me].state = State::Blocked { wait, deadline, seq: self.seq };
        self.threads[me].woke = None;
        self.timing.block(me, Edge::Unnamed);
    }
    /// `me`'s deadline came while it waited: whether it still waited, rather than having been
    /// woken (a guest) or picked (a thread of the run) since. Then its wait has timed out.
    pub(crate) fn came(&mut self, me: Tid) -> bool {
        let picked = self.running == Some(me);
        let waits = matches!(self.threads[me].state, State::Blocked { .. });
        if waits && !picked && !(self.threads[me].guest.is_some() && self.threads[me].recheck) {
            self.threads[me].recheck = false;
            self.threads[me].state = State::Runnable;
            self.threads[me].woke = Some(Woke::TimedOut);
            self.timing.wake(me, Cause::Event);
            return true;
        }
        false
    }
    /// Passes a free token to a thread that can run, if one can; `None` when the token is held.
    pub(crate) fn passed(&mut self) -> Option<Next> {
        self.is_free().then(|| self.next())
    }
    /// The earliest event of the parts.
    pub(crate) fn next_of_parts(&self) -> Option<u64> {
        self.events.iter().filter_map(|e| e.next()).min()
    }
    /// How often the threads in a part's wait were told to look: a thread whose look began at
    /// another count looks again before it blocks.
    pub(crate) const fn looks(&self) -> u64 {
        self.looks
    }
    /// Something changed beside `me` while it looked, and `next` is who runs now that it waits
    /// in [`Wait::Recheck`]: it is due to look again, and is picked itself if nobody else was.
    pub(crate) fn look_again(&mut self, me: Tid, next: Next) -> Next {
        self.threads[me].recheck = true;
        if next == Next::Idle { self.next() } else { next }
    }
    /// Whether any thread waits for a condition only it can look at.
    pub(crate) fn any_looking(&self) -> bool {
        self.threads.iter().any(|t| matches!(t.state, State::Blocked { wait: Wait::Recheck, .. }))
    }
    /// Whether the mutex at `mutex` is held, by a thread of the run or a guest.
    pub(crate) fn is_locked(&self, mutex: usize) -> bool {
        self.locks.contains_key(&mutex)
    }

    /// `me` goes through the door to make `entry`'s call; `false` when another thread is inside.
    pub(crate) fn go_in(&mut self, me: Tid, entry: &'static str, may_wait: bool) -> bool {
        match &mut self.door {
            Some(d) if d.owner == me => d.depth += 1,
            Some(_) => return false,
            None => {
                self.door = Some(Door { owner: me, depth: 1, entry, may_wait });
            }
        }
        true
    }
    /// `me` leaves a call; `true` when it was the outermost, and the door is open.
    pub(crate) fn go_out(&mut self, me: Tid) -> bool {
        let Some(d) = self.door.as_mut().filter(|d| d.owner == me) else { return false };
        d.depth -= 1;
        if d.depth > 0 {
            return false;
        }
        self.door = None;
        for t in 0..self.threads.len() {
            if matches!(self.threads[t].state, State::Blocked { wait: Wait::Door, .. }) {
                self.wake(t, Woke::Granted, Cause::LockHandOver);
            }
        }
        true
    }
    /// Whether the token's holder is inside a real library.
    pub(crate) fn is_inside(&self) -> bool {
        self.running.is_some() && self.door.as_ref().map(|d| d.owner) == self.running
    }
    /// The report of a call that stayed inside its library for `after`.
    pub(super) fn call_too_long(&self, t: Tid, after: &str) -> String {
        let (entry, may_wait) = self.door.as_ref().map_or(("a library call", false), |d| (d.entry, d.may_wait));
        let ready: Vec<String> = self.candidates().iter().filter(|o| *o != t).map(|o| format!("`{}`", self.named(&self.threads[o]))).collect();
        let others = if ready.is_empty() {
            String::from("no other thread was ready to run")
        } else {
            format!("{} {} ready to run", ready.join(" and "), if ready.len() == 1 { "was" } else { "were" })
        };
        let hint = if may_wait {
            "; the call may wait: if it waits for another thread of the program, that thread can never run (use the form that does not wait, or the simulated library)"
        } else {
            ""
        };
        format!(
            "`{entry}` on `{}` has been inside the library for {after} (`threads: {{ call_limit: .. }}`); {others}{hint}",
            self.named(&self.threads[t])
        )
    }

    /// A choice on the machine's clock: the recorded one while it fits, then the seed's.
    pub(super) fn choose_real(&mut self, among: &[Tid]) -> Tid {
        // Drawn also under a recording, so the seed's own choices go on where it stops fitting.
        let mut chosen = among[self.rng.below(among.len())];
        if let Some(replay) = &mut self.replay {
            let recorded = take_choice(&replay.recording.entries, replay.at);
            let fits = recorded.and_then(|(number, next)| Some((among.iter().copied().find(|t| self.threads[*t].number == number)?, next)));
            if let Some((t, next)) = fits {
                replay.at = next;
                chosen = t;
            } else {
                if recorded.is_some() {
                    self.notes.push(format!("this run did not repeat after point {}: it went on from its seed", self.points));
                }
                self.replay = None;
            }
        }
        self.points += 1;
        if self.choices.len() < RECORDED {
            put_choice(&mut self.choices, self.threads[chosen].number);
        }
        chosen
    }
}
