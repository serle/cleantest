//! A machine's door to the fabric. An end is the machine's own number there, and an instant the
//! machine's own time; the door knows the fabric's.
//!
//! ```text
//!   machine b:  end 0 = "eth0", at b's 7,000     ──▶  MachineLinks { first: 2 }  ──▶  end 2 = "b.eth0",
//!               its clock 200 ppm slow                                                at the run's 7,002
//! ```

use core::{fmt, net::Ipv4Addr};
use std::{
    string::String,
    sync::{Arc, Weak},
    vec::Vec,
};

use worldports::{Timestamp, WallTime};

use super::{Fabric, LinkAddress, LinkEnd, Parcel};
use crate::{
    Journal, SimClock,
    device::{Cards, Turn},
    network::Network,
    sched::place::MachineId,
};

/// What a machine's network and its cards hold of the links.
#[derive(Clone)]
pub(crate) struct MachineLinks {
    fabric: Arc<Fabric>,
    /// Its place among the fabric's machines.
    machine: usize,
    /// The number of its first end in the fabric.
    first: usize,
    /// The machine has a link, or a card that speaks on one.
    wired: bool,
    clock: SimClock,
}

impl fmt::Debug for MachineLinks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MachineLinks(..)")
    }
}

impl MachineLinks {
    /// The door of the machine at `machine` of `fabric`'s, whose clock is `clock`.
    pub(crate) fn new(fabric: &Arc<Fabric>, machine: usize, clock: &SimClock) -> Self {
        let (first, wired) = fabric.ends_of(machine);
        Self {
            fabric: Arc::clone(fabric),
            machine,
            first,
            wired,
            clock: clock.clone(),
        }
    }

    /// Names who takes what arrives here: the cards and the kernel of machine `id`, whose record is
    /// `journal`.
    pub(crate) fn serve(&self, id: MachineId, cards: &Arc<Cards>, network: &Arc<Network>, journal: &Journal) {
        self.fabric.serve(
            self.machine,
            Owner {
                id,
                first: self.first,
                cards: Arc::downgrade(cards),
                network: Arc::downgrade(network),
                journal: journal.clone(),
                clock: self.clock.clone(),
            },
        );
    }

    pub(crate) const fn fabric(&self) -> &Arc<Fabric> {
        &self.fabric
    }

    const fn end(&self, end: LinkEnd) -> usize {
        self.first + end.0
    }

    /// Whether the machine has a link, or a card that would speak on one.
    pub(crate) const fn is_wired(&self) -> bool {
        self.wired
    }

    /// Whether the links join several machines.
    pub(crate) fn is_shared(&self) -> bool {
        self.fabric.is_shared()
    }

    /// Whether what is due is handed over by whoever makes a call.
    pub(crate) fn runs_free(&self) -> bool {
        self.fabric.runs_free()
    }

    /// Hands over what has arrived by `now`, where threads run free.
    pub(crate) fn run(&self, now: Timestamp) {
        self.fabric.run(self.clock.run_time(now).as_nanos());
    }

    /// When the next parcel arrives, here or at another machine.
    pub(crate) fn next(&self) -> Option<Timestamp> {
        self.fabric.next().map(|at| self.clock.machine_time(at))
    }

    /// Sends `parcel` from `end` at `now`, and answers when the last of it has left the end.
    pub(crate) fn send(&self, end: LinkEnd, parcel: Parcel, now: Timestamp) -> Timestamp {
        self.over(now, |at| self.fabric.send(self.end(end), parcel, at))
    }

    /// When `end`'s line is free for what is sent at `now`.
    pub(crate) fn line_free(&self, end: LinkEnd, now: Timestamp) -> Timestamp {
        self.over(now, |at| self.fabric.line_free(self.end(end), at))
    }

    /// `f`'s instant of the run, where it is given the one that is `now` here: `now` itself when
    /// that is the same, or else the first at which the machine's clock shows that it has come.
    fn over(&self, now: Timestamp, f: impl FnOnce(Timestamp) -> Timestamp) -> Timestamp {
        let sent = self.clock.departure(now);
        let left = f(Timestamp::from_nanos(sent.as_nanos()));
        if left.as_nanos() <= sent.as_nanos() { now } else { self.clock.passed(left.as_nanos()) }
    }

    /// The largest packet and the longest queue of `end`'s link.
    pub(crate) fn bounds(&self, end: LinkEnd) -> (u32, Option<u64>) {
        self.fabric.bounds(self.end(end))
    }

    /// `end`'s owner has `address`.
    pub(crate) fn claim(&self, end: LinkEnd, address: LinkAddress) {
        self.fabric.claim(self.end(end), address);
    }

    /// `end`'s owner no longer has `address`.
    pub(crate) fn disclaim(&self, end: LinkEnd, address: LinkAddress) {
        self.fabric.disclaim(self.end(end), address);
    }

    /// Whether the declared links lead from `end` to an owner of `address`, its own included.
    pub(crate) fn reaches(&self, end: LinkEnd, address: &LinkAddress) -> bool {
        self.fabric.reaches(self.end(end), address)
    }

    /// The Ethernet address of the owner of `ip` on `end`'s link, or on a cable the far end's.
    pub(crate) fn mac_of(&self, end: LinkEnd, ip: Ipv4Addr) -> Option<[u8; 6]> {
        self.fabric.mac_of(self.end(end), ip)
    }

    /// Asks the switch for `group` on `end` at `now`.
    pub(crate) fn join(&self, end: LinkEnd, group: LinkAddress, now: Timestamp) {
        self.fabric.join(self.end(end), group, Timestamp::from_nanos(self.clock.departure(now).as_nanos()));
    }

    /// Takes `group` back from the switch on `end`.
    pub(crate) fn leave(&self, end: LinkEnd, group: LinkAddress) {
        self.fabric.leave(self.end(end), group);
    }

    /// What the machine's end says of links that were to hurt what they carry, and carried nothing.
    /// The links between several machines end with the last of them.
    pub(crate) fn unmet(&self) -> Vec<String> {
        if self.fabric.is_shared() { Vec::new() } else { self.fabric.unmet() }
    }
}

/// Who takes what arrives at one machine.
pub(super) struct Owner {
    pub(super) id: MachineId,
    /// The number of its first end in the fabric.
    first: usize,
    cards: Weak<Cards>,
    network: Weak<Network>,
    pub(super) journal: Journal,
    clock: SimClock,
}

impl Owner {
    fn end(&self, end: usize) -> LinkEnd {
        LinkEnd(end - self.first)
    }
    /// Offers a parcel that arrived at `end` at `at` of the run to a card; gives it back when the
    /// card does not take it, and `None` too when there is no card any more.
    pub(super) fn offer(&self, card: usize, end: usize, parcel: Parcel, at: Timestamp) -> Option<Parcel> {
        self.cards.upgrade()?.arrive(card, self.end(end), parcel, self.clock.machine_time(at.as_nanos()))
    }
    /// The machine's network, with the instant and the date of `at` there.
    pub(super) fn network(&self, at: Timestamp) -> Option<(Arc<Network>, (Timestamp, WallTime))> {
        let at = self.clock.machine_time(at.as_nanos());
        Some((self.network.upgrade()?, (at, self.clock.wall_at(at))))
    }
    /// Tells a card that it lost its carrier at `end`, or has it again.
    pub(super) fn carrier(&self, card: usize, end: usize, up: bool) {
        if let Some(cards) = self.cards.upgrade() {
            cards.look_at(card, &Turn::Link { end: self.end(end), up });
        }
    }
}
