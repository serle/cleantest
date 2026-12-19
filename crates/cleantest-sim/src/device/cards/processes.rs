//! The cards as each process of their machine has them, and what a process's end takes off them.
//!
//! ```text
//!  one engine for all      a NIC, a drive        told which process ended: `Turn::ProcessEnds`
//!  EACH_PROCESS            a GPU's library       an engine each, made at the process's first look
//!                                                for a card, and gone with it, its work too
//! ```

use std::{boxed::Box, format, string::String, sync::Arc, vec::Vec};

use super::{AnySlot, CardDecl, Cards, Rest, stream_of};
use crate::{
    Process,
    device::{Engine, ProcessId, Turn},
};

/// Whose a slot is.
pub(super) struct Side {
    /// The declared card it is of, by the first slot of it.
    pub(super) card: usize,
    /// The process whose engine it is; `None` for the engine that came with the machine, which
    /// is every process's, or with `EACH_PROCESS` that of the process the machine was made with.
    process: Option<ProcessId>,
    /// What one more process's engine is made from, with `EACH_PROCESS`.
    again: Option<Arc<CardDecl>>,
}

impl Side {
    /// The side of a card that comes with the machine, at slot `card`.
    pub(super) fn first(card: usize, decl: &CardDecl) -> Self {
        Self {
            card,
            process: None,
            again: decl.row.each_process.then(|| Arc::new(decl.clone())),
        }
    }
}

impl Rest {
    /// The declared card that slot `at` is of: what its faults and its counts are kept by.
    pub(crate) fn card_at(&self, at: usize) -> usize {
        self.sides[at].card
    }
    /// The engines that other processes have of the card of slot `at`.
    pub(crate) fn elsewhere<E: Engine, R>(&mut self, at: usize, mut f: impl FnMut(&E) -> R) -> Vec<R> {
        let card = self.card_at(at);
        let theirs: Vec<usize> = (0..self.slots.len()).filter(|other| *other != at && self.card_at(*other) == card).collect();
        theirs.into_iter().filter_map(|other| self.with_card(other, |engine: &mut E, _| f(engine))).collect()
    }
    /// Makes `process` an engine of its own on each card whose processes have one each.
    fn join(&mut self, process: &Process) {
        let me = process.id();
        for card in 0..self.sides.len() {
            let side = &self.sides[card];
            let Some(decl) = side.again.clone().filter(|_| side.process.is_none()) else { continue };
            if self.sides.iter().any(|s| s.card == card && s.process == Some(me)) {
                continue;
            }
            let stream = format!("{} of {}", self.streams[card], process.name);
            let at = self.add(&decl, stream, Side { card, process: Some(me), again: None });
            match (decl.row.plug)(at, &decl.declared, decl.keys.clone(), self) {
                Ok(slot) => self.slots[at] = Some(slot),
                Err(e) => panic!("{}: its engine took its entry for one process and refuses it for another: {}", decl.declared.name, e.why),
            }
        }
    }
    /// A slot for an engine of `decl`, empty until it is plugged.
    pub(super) fn add(&mut self, decl: &CardDecl, stream: String, side: Side) -> usize {
        let at = self.slots.len();
        self.slots.push(None);
        self.names.push(decl.declared.name.clone());
        self.rng.push(stream_of(self.seed, &stream));
        self.streams.push(stream);
        self.stopped.push(false);
        self.sides.push(side);
        at
    }
    /// Takes the engine at `at` away, with all it holds for later.
    fn unplug(&mut self, at: usize) -> Option<Box<dyn AnySlot>> {
        self.due.retain(|d| d.at != at);
        self.watches.retain(|w| w.2 != at);
        self.slots[at].take()
    }
    /// The slots of `E` that `process` has.
    pub(super) fn of<E: Engine>(&mut self, process: &Process) -> Vec<usize> {
        if E::EACH_PROCESS && !process.leads {
            self.join(process);
        }
        let own = (E::EACH_PROCESS && !process.leads).then(|| process.id());
        (0..self.slots.len())
            .filter(|at| self.sides[*at].process == own && self.slots[*at].as_ref().is_some_and(|s| s.engine() == core::any::TypeId::of::<E>()))
            .collect()
    }
}

impl Cards {
    /// `process` has ended, its memory still mapped: its own engines go, and the others let go of
    /// what it had.
    pub(crate) fn process_ends(&self, process: ProcessId) {
        if self.is_empty() {
            return;
        }
        let mut held = self.held(self.clock.now_unobserved());
        let mut gone = Vec::new();
        for at in 0..held.0.slots.len() {
            if held.0.sides[at].process == Some(process) {
                gone.extend(held.0.unplug(at));
            } else {
                held.0.step(at, "look", |slot, rest| slot.look(at, &Turn::ProcessEnds(process), rest));
            }
        }
        held.0.run_due();
        self.release(held);
        // What an engine drops may be the world's to take back, which is asked for with no lock.
        drop(gone);
    }
}
