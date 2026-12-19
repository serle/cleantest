//! What a machine's loss of power does to the links, and its boot.
//!
//! ```text
//!   machine b                                  the line                      machine a
//!   [ 19 ][ 18 ]  handed over, not yet out  │  [ 17 ] ───────────────────▶
//!         └── lost with the power ──┘          └── goes on, and arrives ──┘
//! ```

use core::mem;
use std::vec::Vec;

use worldports::Timestamp;

use super::{Fabric, State, Transit, carrier::Carrier, link::Line};

impl Fabric {
    /// The machine at `machine` loses its power at `now`: what its ends have not sent out whole is
    /// lost, what is on a line goes on, and nothing that arrives is taken. Its addresses stay its
    /// own, as nobody is told that it is gone; with `carrier_lost`, the cards at the far ends of
    /// its cables lose their carrier.
    pub(crate) fn dark(&self, machine: usize, now: u64, carrier_lost: bool) {
        let now = Timestamp::from_nanos(now);
        let told = {
            let mut s = self.lock();
            let s = &mut *s;
            let ends = &s.ends;
            // What turns round inside a card has no line to be on.
            let held = |t: &Transit| ends[t.from].spec.machine == machine && (t.left > now || t.breaks.is_none());
            let gone: Vec<_> = s.due.extract_if(.., |_, t| held(t)).map(|(_, t)| t).collect();
            for t in gone {
                s.lost(t.from, &t.parcel, now, "its machine lost its power before the last of it was out");
            }
            for end in s.ends.iter_mut().filter(|e| e.spec.machine == machine) {
                (end.dark, end.unlit) = (true, carrier_lost);
                end.out = Line::default();
                end.joined.clear();
            }
            if carrier_lost { s.far_carriers(machine) } else { Vec::new() }
        };
        self.tell_carriers(told);
    }

    /// The machine at `machine` has booted, and its cards are in: its ends send and take again.
    pub(crate) fn light(&self, machine: usize) {
        let told = {
            let mut s = self.lock();
            let mut was_unlit = false;
            for end in s.ends.iter_mut().filter(|e| e.spec.machine == machine) {
                end.dark = false;
                was_unlit |= mem::take(&mut end.unlit);
            }
            let mut told = if was_unlit { s.far_carriers(machine) } else { Vec::new() };
            // A card takes it that its cable is in until it is told.
            let own = s.ends.iter().enumerate().filter(|(_, e)| e.spec.machine == machine);
            told.extend(own.flat_map(|(at, _)| s.carriers(at)).filter(|c| !c.up));
            told
        };
        self.tell_carriers(told);
    }

    /// When the last of what the machine at `machine` has handed over will be out, if any is not.
    pub(crate) fn out_at(&self, machine: usize) -> Option<u64> {
        let s = self.lock();
        let its = s.due.values().filter(|t| s.ends[t.from].spec.machine == machine);
        its.map(|t| t.left.as_nanos()).max()
    }
}

impl State {
    /// The carrier of each card at the far end of a cable from `machine`. A switch tells nobody.
    fn far_carriers(&self, machine: usize) -> Vec<Carrier> {
        let is_its = |e: &usize| self.ends[*e].spec.machine == machine;
        let cables = self.links.iter().map(|l| &l.spec).filter(|l| !l.switch && l.ends.iter().any(is_its));
        let far = cables.flat_map(|l| l.ends.iter().copied()).filter(|e| !is_its(e));
        far.flat_map(|e| self.carriers(e)).collect()
    }
}
