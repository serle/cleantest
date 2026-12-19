//! One machine of a run, by its name: its world and its addresses.

use core::{
    fmt,
    net::{IpAddr, SocketAddr},
};
use std::vec::Vec;

use super::SimCluster;
use crate::SimWorld;

/// A port's address and how many of its bits its network shares.
pub(super) type Address = (IpAddr, u8);

/// One machine of a [`SimCluster`], as the test sees it.
#[derive(Clone, Copy)]
pub struct Machine<'c> {
    cluster: &'c SimCluster,
    /// Its place among the machines.
    at: usize,
}

impl fmt::Debug for Machine<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Machine").field(&self.name()).finish()
    }
}

impl SimCluster {
    /// Returns the machine of that name.
    ///
    /// # Panics
    ///
    /// When there is none.
    #[must_use]
    #[track_caller]
    pub fn machine(&self, name: &str) -> Machine<'_> {
        Machine { cluster: self, at: self.place(name) }
    }
}

impl<'c> Machine<'c> {
    /// Returns its name.
    #[must_use]
    pub fn name(&self) -> &'c str {
        &self.cluster.names[self.at]
    }

    /// Returns its world, for the test's own thread: to write its files, or to read its clock.
    #[must_use]
    pub fn world(&self) -> &'c SimWorld {
        &self.cluster.worlds[self.at]
    }

    /// Returns its address: that of its first port which has one.
    ///
    /// # Panics
    ///
    /// When it has none: no link joins it, and it declares none.
    #[must_use]
    #[track_caller]
    pub fn address(&self) -> IpAddr {
        self.first(self.at).0
    }

    /// Returns `port` at its [`address`](Self::address), for a program to listen on and others to
    /// call.
    ///
    /// # Panics
    ///
    /// As [`address`](Self::address).
    #[must_use]
    #[track_caller]
    pub fn at(&self, port: u16) -> SocketAddr {
        SocketAddr::new(self.address(), port)
    }

    /// Returns the address at which this machine reaches machine `who`: the first of `who`'s in a
    /// network of this one, or its first when they share none.
    ///
    /// # Panics
    ///
    /// When there is no such machine, or it has no address.
    #[must_use]
    #[track_caller]
    pub fn address_of(&self, who: &str) -> IpAddr {
        let at = self.cluster.place(who);
        let (own, all) = (&self.cluster.addresses[self.at], &self.cluster.addresses[at]);
        let shared = all.iter().find(|a| own.iter().any(|b| in_one_network(**a, *b)));
        shared.copied().unwrap_or_else(|| self.first(at)).0
    }

    /// Returns every address of machine `who`, port by port.
    ///
    /// # Panics
    ///
    /// When there is no such machine.
    #[must_use]
    #[track_caller]
    pub fn addresses_of(&self, who: &str) -> Vec<IpAddr> {
        self.cluster.addresses[self.cluster.place(who)].iter().map(|a| a.0).collect()
    }

    #[track_caller]
    fn first(&self, at: usize) -> Address {
        let first = self.cluster.addresses[at].first();
        *first.unwrap_or_else(|| panic!("`{}` has no address: no link joins it", self.cluster.names[at]))
    }
}

fn in_one_network((a, its): Address, (b, other): Address) -> bool {
    let (IpAddr::V4(a), IpAddr::V4(b)) = (a, b) else { return false };
    let apart = 32_u32.saturating_sub(its.max(other).into());
    a.to_bits().checked_shr(apart) == b.to_bits().checked_shr(apart)
}
