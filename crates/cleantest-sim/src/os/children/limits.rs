//! The limits of a child's world that no declaration shows, refused where a test first
//! reaches them, before a child exists or a wait begins: a child that would not see what the world
//! declares, every slot held by children that ended, and a child's wait on a clock no advance of
//! the test's reaches.

use std::{
    format, io,
    string::{String, ToString},
};

use thiserror::Error;

use super::Blocks;
use crate::{SimWorld, error::refused};
use cleantest_process::clock_block::{MAX_PARTICIPANTS, SlotState};

/// A limit of a child's world that a call reached where no declaration shows it: the
/// call is refused there, so the test fails saying what to do, never by a hang or a later
/// "never fired".
#[derive(Debug, Error)]
#[error("{door}: {why}")]
pub(crate) struct LimitReached {
    /// The call refused (`fork_with`, `w.child(..).spawn`).
    door: &'static str,
    /// What the call would have met, and the way out.
    why: String,
}

impl SimWorld {
    /// Refuses a child that would not see what this world declares, before its slot is reserved:
    /// a `world.host` key past the huge-page pools, since a child's machine is the default
    /// one; and state this process changed through the world that a child inherits or sees on
    /// Linux (an rlimit, the affinity, a scheduling policy, a nice value, a memory policy, a
    /// `prctl` flag, a modelled machine file, a crash), which a child's machine does not copy, for a
    /// spawn (fork and exec keep it) and a fork alike. A fork, named `fork`, is refused as well
    /// for a park or kill naming it, since a forked child's world takes none of `world.faults:`.
    ///
    /// # Errors
    ///
    /// Returns [`WorldError::Refused`](crate::WorldError::Refused) naming the declared key, or [`LimitReached`] naming the
    /// call that changed the process, as an `io::Error`.
    pub(crate) fn refuse_unseen(&self, door: &'static str, fork: Option<&str>) -> io::Result<()> {
        let process = self.process();
        let carried = fork.is_some() && process.machine.fork_host.is_some();
        if let Some(key) = process.machine.unseen_host.as_ref().filter(|_| !carried) {
            return Err(io::Error::other(refused(
                key,
                "a child's world starts from the default machine, with only the huge-page pools carried to it, so a child would read the default value, not this one; the child is refused before it starts: declare the machine only in a test that starts no child",
            )));
        }
        if let Some(call) = process.state().changed {
            return Err(io::Error::other(LimitReached {
                door,
                why: format!(
                    "this process changed state a child inherits or sees on Linux with `{call}`, and a child's world starts from the default machine, so the child would not see the change; the child is refused before it starts: start the child before the change, or make the change in the child"
                ),
            }));
        }
        let Some(name) = fork else { return Ok(()) };
        if let Some(d) = process.machine.faults.declared().iter().find(|d| d.of.as_deref() == Some(name)) {
            return Err(io::Error::other(refused(
                &d.at,
                format!(
                    "this park or kill names the forked child `{name}`, and a forked child's world takes none of `world.faults:`, so it would never act there; the fork is refused before it is made: spawn the child (`w.child(..).spawn(verb)`), which takes them"
                ),
            )));
        }
        Ok(())
    }
}

/// Why `door` found no free slot: a plain "every slot is taken", or, when children that ended hold
/// some of them, a refusal that says so, since their slots are freed only when their handles drop. A
/// child has ended when a poll of its handle saw it (its slot is `Gone`), or when it is a zombie,
/// dead and not yet reaped, which no poll has seen.
pub(crate) fn no_slot(blocks: &Blocks, door: &'static str) -> io::Error {
    if blocks.clock.is_ended() {
        return io::Error::other("the world has ended");
    }
    let seen = (1..MAX_PARTICIPANTS).filter(|&i| blocks.clock.slot(i).is_some_and(|s| s.word().state() == SlotState::Gone)).count();
    let me = std::process::id();
    let unseen = blocks.pids.live_reals().filter(|&r| r != me && zombie(r)).count();
    let gone = seen + unseen;
    if gone == 0 {
        return io::Error::other(format!("every clock slot is taken: a world holds at most {} children at once", MAX_PARTICIPANTS - 1));
    }
    io::Error::other(LimitReached {
        door,
        why: format!(
            "every one of the {} child slots is taken, {gone} of them by children that have ended: a child's slot is freed when its handle drops or the world ends, not at its death, since no reaper runs; drop the ended children's handles (read with `wait()` first) before starting more",
            MAX_PARTICIPANTS - 1
        ),
    })
}

/// The panic a child's `door` (`os.poll`, `os.futex_wait`) makes when its deadline is past the
/// child's time on its own clock and nothing it waits on can end it first (`what`).
pub(crate) fn wait_refusal(door: &'static str, what: &str) -> String {
    LimitReached {
        door,
        why: format!(
            "this thread waits past the child's time on the clock it advances, and the test's advances do not reach a child, so the deadline never passes; {what}, so the wait would never end and is refused instead: a child that needs the test's time reads it at its start, and the test advances, then starts the child"
        ),
    }
    .to_string()
}

/// The panic a child's wait on its own clock past its time makes: no advance of the test's reaches
/// a child's clock, and the thread that made it is the only one that could advance it.
pub(crate) fn clock_refusal() -> String {
    LimitReached {
        door: "a child's clock",
        why: "this thread waits past the child's time on the clock it advances, and the test's advances do not reach a child, so the wait would never end; it is refused instead: a child that needs the test's time reads it at its start, and the test advances, then starts the child".to_string(),
    }
    .to_string()
}

/// Whether the process `pid` has died and is not yet reaped: its `/proc/<pid>/stat` state is `Z`.
fn zombie(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| s.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')))
}
