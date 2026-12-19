//! The PID map: each participant's real PID to the PID the model reports, with its start time.

#[cfg(test)]
mod tests;

use crate::errno::Errno;

/// The first PID the model hands out.
pub(crate) const FIRST_MODEL_PID: u32 = 4100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Life {
    real: u32,
    model: u32,
    start_ticks: u64,
    live: bool,
}

/// A machine's PID map: real PIDs to model PIDs, each life with its start time in clock ticks
/// since the model's boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PidMap {
    lives: Vec<Life>,
    next: u32,
    reuse: Option<u32>,
}

impl Default for PidMap {
    fn default() -> Self {
        Self {
            lives: Vec::new(),
            next: FIRST_MODEL_PID,
            reuse: None,
        }
    }
}

impl PidMap {
    /// Returns an empty map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a participant's `real_pid`, started at `now_ticks`, and returns its model PID:
    /// the next in declaration order, or a dead PID a [`reuse_pid`](Self::reuse_pid) named. A
    /// PID already registered and live keeps its model PID.
    pub fn register(&mut self, real_pid: u32, now_ticks: u64) -> u32 {
        if let Some(model) = self.model_of(real_pid) {
            return model;
        }
        let model = self.next_model();
        self.lives.push(Life {
            real: real_pid,
            model,
            start_ticks: now_ticks,
            live: true,
        });
        model
    }

    /// Starts a life whose real PID is not known yet (a participant about to be spawned or
    /// forked), started at `now_ticks`, and returns its model PID, chosen as
    /// [`register`](Self::register) chooses; [`bind`](Self::bind) gives it its real PID.
    ///
    /// Until bound, the life is live but names no process: [`real_of`](Self::real_of) finds
    /// nothing for it, so a call naming its PID answers `ESRCH`, as a PID not yet started does.
    pub fn reserve(&mut self, now_ticks: u64) -> u32 {
        let model = self.next_model();
        self.lives.push(Life {
            real: 0,
            model,
            start_ticks: now_ticks,
            live: true,
        });
        model
    }

    /// Gives the reserved life of `model` its `real_pid`; returns whether a reserved life of
    /// that PID was live.
    pub fn bind(&mut self, model: u32, real_pid: u32) -> bool {
        match self.lives.iter_mut().find(|l| l.live && l.model == model && l.real == 0) {
            Some(life) => {
                life.real = real_pid;
                true
            }
            None => false,
        }
    }

    /// Records the end of the live life of `model` (a participant that died, or one whose start
    /// failed); returns whether it was live.
    pub fn exit_model(&mut self, model: u32) -> bool {
        match self.lives.iter_mut().find(|l| l.live && l.model == model) {
            Some(life) => {
                life.live = false;
                true
            }
            None => false,
        }
    }

    /// Returns every life the map has given, in the order it gave them: its real PID (0 while
    /// unbound), its model PID and whether it is live.
    pub fn lives(&self) -> impl Iterator<Item = (u32, u32, bool)> + '_ {
        self.lives.iter().map(|l| (l.real, l.model, l.live))
    }

    /// Returns an empty map whose first model PID is `first`: a process's own threads,
    /// numbered apart from the participants' PIDs.
    #[must_use]
    pub fn with_first(first: u32) -> Self {
        Self {
            lives: Vec::new(),
            next: first,
            reuse: None,
        }
    }

    /// The model PID of the next life: a reused one, else the next in order.
    fn next_model(&mut self) -> u32 {
        self.reuse.take().unwrap_or_else(|| {
            let pid = self.next;
            self.next = self.next.saturating_add(1);
            pid
        })
    }

    fn live(&self) -> impl Iterator<Item = &Life> {
        self.lives.iter().filter(|l| l.live)
    }

    /// Returns the model PID of a live participant's real PID.
    #[must_use]
    pub fn model_of(&self, real_pid: u32) -> Option<u32> {
        self.live().find(|l| l.real == real_pid).map(|l| l.model)
    }

    /// Returns the real PID behind a live model PID.
    #[must_use]
    pub fn real_of(&self, model_pid: u32) -> Option<u32> {
        self.live().find(|l| l.model == model_pid && l.real != 0).map(|l| l.real)
    }

    /// Returns the start time, in ticks since boot, of a live model PID's current life.
    #[must_use]
    pub fn start_ticks(&self, model_pid: u32) -> Option<u64> {
        self.live().find(|l| l.model == model_pid).map(|l| l.start_ticks)
    }

    /// Records the exit of `real_pid`; returns its model PID, or `None` if it was not live.
    pub fn exit(&mut self, real_pid: u32) -> Option<u32> {
        let life = self.lives.iter_mut().find(|l| l.live && l.real == real_pid)?;
        life.live = false;
        Some(life.model)
    }

    /// Makes the next registration report `of_model`, a dead participant's PID, with a new start.
    ///
    /// # Errors
    ///
    /// [`Errno::EBUSY`] while `of_model` is live; [`Errno::ESRCH`] for a PID the map never gave.
    pub fn reuse_pid(&mut self, of_model: u32) -> Result<(), Errno> {
        if self.live().any(|l| l.model == of_model) {
            return Err(Errno::EBUSY);
        }
        if !self.lives.iter().any(|l| l.model == of_model) {
            return Err(Errno::ESRCH);
        }
        self.reuse = Some(of_model);
        Ok(())
    }

    /// Returns the live model PIDs, ascending.
    #[must_use]
    pub fn live_pids(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.live().map(|l| l.model).collect();
        v.sort_unstable();
        v
    }
}
