//! The carrier: the light a card has from the far end of its cable, or from its switch.

use core::mem;
use std::vec::Vec;

use super::{End, Fabric, State};

/// Whether a card of a machine has its carrier at an end.
pub(super) struct Carrier {
    machine: usize,
    card: usize,
    end: usize,
    pub(super) up: bool,
}

impl Fabric {
    /// Pulls the cable of `end` out or plugs it in, and tells the cards that lose or find their
    /// carrier by it: both ends of a cable, the one end of a switch.
    pub(super) fn plug(&self, end: usize, plugged: bool) {
        let told = {
            let mut s = self.lock();
            if mem::replace(&mut s.ends[end].plugged, plugged) == plugged {
                return;
            }
            s.ends[end].pulled += u64::from(!plugged);
            let link = s.ends[end].link.map(|l| &s.links[l].spec).filter(|l| !l.switch);
            let ends = link.map_or_else(|| Vec::from([end]), |l| l.ends.clone());
            ends.into_iter().flat_map(|e| s.carriers(e)).collect()
        };
        self.tell_carriers(told);
    }

    /// Tells each card whether it has its carrier.
    pub(super) fn tell_carriers(&self, told: Vec<Carrier>) {
        for Carrier { machine, card, end, up } in told {
            if let Some(owner) = self.owners[machine].get() {
                owner.carrier(card, end, up);
            }
        }
    }
}

impl State {
    /// Whether each card of `end` has its carrier there.
    pub(super) fn carriers(&self, end: usize) -> Vec<Carrier> {
        let (End { spec, .. }, up) = (&self.ends[end], self.carrier(end));
        let of = |(card, _): &(usize, _)| Carrier {
            machine: spec.machine,
            card: *card,
            end,
            up,
        };
        spec.cards.iter().map(of).collect()
    }

    /// Whether `end` has its carrier: its cable is in, at both ends of a cable, and the far end
    /// gives light.
    pub(super) fn carrier(&self, end: usize) -> bool {
        let cable = self.ends[end].link.map(|l| &self.links[l].spec).filter(|l| !l.switch);
        self.ends[end].plugged && cable.is_none_or(|l| l.ends.iter().all(|e| self.ends[*e].plugged && (*e == end || !self.ends[*e].unlit)))
    }
}
