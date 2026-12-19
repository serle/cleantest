//! The cards of a machine that loses its power, and of one that boots.

use core::mem;
use std::vec::Vec;

use super::{Cards, Rest, stream_of};
use crate::WorldError;

impl Cards {
    /// The machine lost its power: every engine is gone with the work it held, and none is told.
    /// What was declared stays, as do the faults' counts and the numbers given out, so that no new
    /// work has an old one's.
    pub(crate) fn power_off(&self) {
        let mut held = self.held(self.clock.now_unobserved());
        // Every field is named, so that a new one is put on one side or the other.
        let Rest {
            world: _,
            links: _,
            now: _,
            draws: _,
            alone: _,
            slots,
            sides,
            declared,
            caller: _,
            seed: _,
            names,
            streams,
            rng,
            due,
            last,
            running,
            watches,
            after,
            armed: _,
            reached: _,
            next_id: _,
            stopped,
        } = &mut *held.0;
        let cards = declared.len();
        let gone: Vec<_> = slots.iter_mut().map(Option::take).collect();
        slots.truncate(cards);
        sides.truncate(cards);
        names.truncate(cards);
        streams.truncate(cards);
        rng.truncate(cards);
        stopped.truncate(cards);
        stopped.fill(false);
        due.clear();
        last.clear();
        watches.clear();
        *running = None;
        let asked = mem::take(after);
        self.release(held);
        // What an engine drops may be the world's to take back, which is asked for with no lock.
        drop((gone, asked));
    }

    /// The machine boots: each declared card is plugged into the slot it had, and draws from
    /// `seed`.
    ///
    /// # Errors
    ///
    /// The key refused, under `world.host`, and why.
    pub(crate) fn boot(&self, seed: u64) -> Result<(), WorldError> {
        let mut held = self.held(self.clock.now_unobserved());
        let rest = &mut *held.0;
        rest.seed = seed;
        for (at, decl) in rest.declared.clone().into_iter().enumerate() {
            rest.rng[at] = stream_of(seed, &rest.streams[at]);
            rest.plug(at, decl)?;
        }
        self.release(held);
        Ok(())
    }
}
