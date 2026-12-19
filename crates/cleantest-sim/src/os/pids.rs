//! The world's PID map across its processes: the test process starts every participant, so its
//! map is the world's, and it publishes each life into `<world>/pids`, which every child maps and
//! reads when a call names another participant's PID.
//!
//! ```text
//!  test process (the one writer)                 a child (a reader)
//!  reserve 4101 ─ descriptor `pid: 4101` ─ spawn ─► getpid() = 4101, from its descriptor
//!  bind 4101 → real 51300, publish                  pidfd_open(4100): the table's live 4100
//!  the child ends: 4101 dead, publish               pidfd_open(4101) after it: ESRCH
//!  machine().reuse_pid("creator"): the next reserve gives 4101 again, a new life
//! ```
//!
//! Each life is one word, so a reader never sees half of one: no ordering between two words is
//! relied on, and the table needs no lock.

use core::{
    mem,
    sync::atomic::{AtomicU64, Ordering},
};
use std::{format, io, process, string::String, vec::Vec};

use worldports::Pid;

use super::host::State;

use crate::{Machine, Process};

/// The lives one world's table holds: every participant the test process starts, each reuse a
/// new life.
pub(crate) const PID_LIVES: usize = 256;

/// The shared table: one word per life, in the order the test process gave them; `0` is a life
/// not given yet.
#[repr(C)]
pub(crate) struct PidTable {
    lives: [AtomicU64; PID_LIVES],
}

/// A life's word: the live bit, the model PID, the real PID (0 while not yet started).
fn word(real: u32, model: u32, live: bool) -> u64 {
    (u64::from(live) << 63) | (u64::from(model & 0x7FFF_FFFF) << 32) | u64::from(real)
}

impl PidTable {
    /// Returns an empty table (the world maps its table all zero).
    #[cfg(test)]
    const fn new() -> Self {
        Self {
            lives: [const { AtomicU64::new(0) }; PID_LIVES],
        }
    }
    /// Writes each life of the test process's map, in its order; a map never holds more than
    /// [`PID_LIVES`] (`pid_reserve` refuses the next).
    fn publish(&self, lives: impl Iterator<Item = (u32, u32, bool)>) {
        for (slot, (real, model, live)) in self.lives.iter().zip(lives) {
            slot.store(word(real, model, live), Ordering::Release);
        }
    }
    /// Returns the real PIDs of the live, started lives, the test process's own included.
    pub(crate) fn live_reals(&self) -> impl Iterator<Item = u32> + '_ {
        self.lives
            .iter()
            .map(|w| w.load(Ordering::Acquire))
            .filter(|w| w >> 63 == 1)
            .filter_map(|w| u32::try_from(w & 0xFFFF_FFFF).ok())
            .filter(|&r| r != 0)
    }
    /// Returns the model PID of the last life the process `real` had, ended or not.
    pub(crate) fn model_of(&self, real: u32) -> Option<u32> {
        let lives = self.lives.iter().rev().map(|w| w.load(Ordering::Acquire));
        lives
            .filter(|w| *w != 0)
            .find(|w| w & 0xFFFF_FFFF == u64::from(real))
            .and_then(|w| u32::try_from((w >> 32) & 0x7FFF_FFFF).ok())
    }
    /// Returns the real PID of the live, started life of `model`.
    pub(crate) fn real_of(&self, model: u32) -> Option<u32> {
        self.lives.iter().map(|w| w.load(Ordering::Acquire)).find_map(|w| {
            let (live, m, real) = (w >> 63 == 1, u32::try_from((w >> 32) & 0x7FFF_FFFF).ok()?, u32::try_from(w & 0xFFFF_FFFF).ok()?);
            (live && m == model && real != 0).then_some(real)
        })
    }
}

impl Machine {
    /// The model clock's ticks since boot (`USER_HZ`, 100 a second), a life's start time.
    fn ticks(&self) -> u64 {
        u64::try_from((self.clock.now_unobserved() - self.start).as_nanos() / 10_000_000).unwrap_or(u64::MAX)
    }
    /// Publishes the test process's map into the shared table, under the host lock so two
    /// threads' publishes land in the order their changes were made; nothing in a child, or
    /// before the world has a table.
    fn publish_pids(&self, state: &State) {
        if let Some(b) = self.blocks.get()
            && state.authority
        {
            b.pids.publish(state.machine.pids().lives());
        }
    }
    /// Publishes the map as it stands: once the world's table exists.
    pub(crate) fn pids_made(&self) {
        let state = self.host.lock();
        self.publish_pids(&state);
    }
    /// Starts a life for the participant `name`, about to be started, and returns its model PID.
    ///
    /// # Errors
    ///
    /// `EAGAIN`, as `fork` and `clone` answer when no PID is free, when the world's table holds
    /// [`PID_LIVES`] lives already (journaled with the reason).
    pub(crate) fn pid_reserve(&self, name: &str) -> io::Result<u32> {
        let mut state = self.host.lock();
        if state.machine.pids().lives().count() >= PID_LIVES {
            drop(state);
            self.journal.record_text("process", "refused", format!("{name}: the world's PID map holds {PID_LIVES} lives, its most"));
            return Err(io::Error::from_raw_os_error(libc::EAGAIN));
        }
        let ticks = self.ticks();
        let model = state.machine.pids_mut().reserve(ticks);
        state.names.insert(name.into(), model);
        self.publish_pids(&state);
        Ok(model)
    }
    /// Gives the life of `model` the real PID of the process just started.
    pub(crate) fn pid_bind(&self, model: u32, real: i32) {
        let mut state = self.host.lock();
        state.machine.pids_mut().bind(model, real.cast_unsigned());
        self.publish_pids(&state);
    }
    /// Ends the life of `model`: its process died, or never started.
    pub(crate) fn pid_exit(&self, model: u32) {
        let mut state = self.host.lock();
        state.machine.pids_mut().exit_model(model);
        self.publish_pids(&state);
    }
    /// Ends the life of the participant `name`, if it has not, and frees its name.
    pub(crate) fn pid_forget(&self, name: &str) {
        let mut state = self.host.lock();
        if let Some(model) = state.names.remove(name) {
            state.machine.pids_mut().exit_model(model);
            self.publish_pids(&state);
        }
    }
    /// Ends the life of every participant started, and frees their names: the machine has lost its
    /// power. The PIDs go on rising.
    pub(crate) fn pids_forget(&self) {
        let mut state = self.host.lock();
        for model in mem::take(&mut state.names).into_values() {
            state.machine.pids_mut().exit_model(model);
        }
        self.publish_pids(&state);
    }
    /// Makes the next participant started take the PID of `of`, a dead participant (the body of
    /// `w.machine().reuse_pid`).
    ///
    /// # Panics
    ///
    /// As `SimMachine::reuse_pid`.
    #[track_caller]
    pub(crate) fn pid_reuse(&self, of: &str) {
        self.journal.guard().check("w.machine().reuse_pid()");
        let mut state = self.host.lock();
        assert!(state.authority, "w.machine().reuse_pid() in a child: only the test process starts participants");
        let Some(&model) = state.names.get(of) else {
            let known: Vec<&str> = state.names.keys().map(String::as_str).collect();
            panic!("w.machine().reuse_pid(\"{of}\"): this world started no participant named `{of}`; it started: {}", known.join(", "));
        };
        if state.machine.pids_mut().reuse_pid(model).is_err() {
            panic!("w.machine().reuse_pid(\"{of}\"): `{of}` (PID {model}) is still running, or its death is not yet seen: kill it and wait for it first");
        }
        drop(state);
        self.journal.record_text("machine", "reuse_pid", format!("{of} {model}"));
    }
}

impl Process {
    /// The model PID of the process `real`, which may have ended; `None` for a process that is no
    /// participant, which a program sees as one outside its PID namespace.
    pub(crate) fn model_pid(&self, real: u32) -> Option<Pid> {
        if real == process::id() && self.participant.as_resident().is_some() {
            // Every process of a run is one real one, whose own name is the test's.
            return self.machine.leader().map(|p| p.state().getpid());
        }
        let state = self.model();
        if real == process::id() {
            return Some(state.own.getpid());
        }
        // Zero is the kernel's word for no process, and the map's for a life not yet started.
        if real == 0 {
            return None;
        }
        let model = if state.authority {
            state.machine.pids().lives().filter(|life| life.0 == real).last().map(|life| life.1)
        } else {
            self.participant.child_side().and_then(|side| side.model_pid(real))
        };
        model.and_then(|m| Pid::from_raw(m.cast_signed()))
    }
    /// The real PID a model PID names: this process's own; in the test process, its map's; in a
    /// child, the shared table's.
    ///
    /// # Errors
    ///
    /// `ESRCH` when no live, started life has that PID.
    pub(crate) fn real_pid(&self, pid: Pid) -> io::Result<i32> {
        let model = pid.as_raw().cast_unsigned();
        let state = self.model();
        let real = if model == state.own.getpid().as_raw().cast_unsigned() {
            Some(process::id())
        } else if state.authority {
            state.machine.pids().real_of(model)
        } else {
            self.participant.child_side().and_then(|side| side.real_pid(model))
        };
        real.and_then(|r| i32::try_from(r).ok()).ok_or_else(|| io::Error::from_raw_os_error(libc::ESRCH))
    }
}

#[cfg(test)]
mod tests {
    use super::PidTable;

    #[test]
    fn a_child_finds_only_a_live_started_life_and_the_latest_of_a_reused_pid() {
        let t = PidTable::new();
        t.publish([(51_234, 4100, true), (51_300, 4101, false), (0, 4101, true)].into_iter());
        assert_eq!(t.real_of(4100), Some(51_234));
        assert_eq!((t.model_of(51_300), t.model_of(51_301)), (Some(4101), None), "an ended life keeps its name");
        assert_eq!(t.real_of(4101), None, "dead, and its reuse not started");
        t.publish([(51_234, 4100, true), (51_300, 4101, false), (51_400, 4101, true)].into_iter());
        assert_eq!(t.real_of(4101), Some(51_400));
        assert_eq!(t.real_of(4102), None);
    }
}
