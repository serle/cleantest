//! The network of a machine that loses its power.

use core::mem;
use std::vec::Vec;

use worldports::Timestamp;

use super::{LOOPBACK, Network, State, Station, ports};

impl Network {
    /// The machine lost its power: its sockets and connections are gone, with what was on their
    /// queues and what the kernel had learnt of its links, and no peer is told. The ports are as
    /// they are declared. What it draws from here starts from `seed`.
    pub(crate) fn power_off(&self, seed: u64) {
        let mut s = self.lock();
        s.draws_from(seed);
        // Every field is named, so that a new one is put on one side or the other.
        let State {
            ports,
            sockets,
            umems,
            bindings,
            tcp,
            udp,
            far,
            lent,
            now,
            faults: _,
            met: _,
            next_port: _,
            pending,
            made: _,
            seed: _,
            stream: _,
            memory,
            later: delayed,
            links: _,
            station,
            notes: _,
        } = &mut *s;
        let declared: Vec<_> = ports.iter().skip(LOOPBACK + 1).map(|p| p.spec.clone()).collect();
        *ports = ports::table(&declared);
        *station = Station::new(station.over_links);
        *memory = None;
        *now = Timestamp::ZERO;
        let gone = (
            mem::take(sockets),
            mem::take(umems),
            mem::take(bindings),
            mem::take(tcp),
            mem::take(udp),
            mem::take(far),
            mem::take(lent),
        );
        let left = (mem::take(pending), mem::take(delayed));
        drop(s);
        // What they held pinned is a process's, whose lock is never taken under this one.
        drop((gone, left));
    }
}
