//! Which frames a port takes: its addresses and modes, then its flow rules.

use cleantest_sim::{device::Outbox, fabric::LinkAddress};
use devlib_dpdk::abi::rte_ether_addr;

use super::{DpdkNic, Errno};

/// An Ethernet address.
pub(crate) type Address = [u8; 6];

const BROADCAST: Address = [0xff; 6];

const fn is_group(address: &Address) -> bool {
    address[0] & 1 != 0
}

/// The addresses a port takes frames for.
#[derive(Clone, Debug)]
pub(super) struct Addresses {
    pub(super) own: Address,
    pub(super) groups: Vec<Address>,
    pub(super) every: bool,
    pub(super) every_group: bool,
}

impl Addresses {
    /// Back to the port's own address alone.
    pub(super) fn forget(&mut self) {
        self.groups.clear();
        (self.every, self.every_group) = (false, false);
    }
    fn take(&self, to: &Address) -> bool {
        self.every || *to == self.own || *to == BROADCAST || is_group(to) && (self.every_group || self.groups.contains(to))
    }
}

/// What a flow rule does with a frame it matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Drop,
    Queue(u16),
}

/// A flow rule: the bits of an Ethernet header it looks at, and what they must be.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rule {
    pub(crate) mask: [u8; 14],
    pub(crate) value: [u8; 14],
    pub(crate) action: Action,
}

impl Rule {
    fn matches(&self, frame: &[u8]) -> bool {
        frame.iter().zip(self.mask.iter().zip(&self.value)).all(|(byte, (mask, value))| byte & mask == value & mask)
    }
}

impl DpdkNic {
    /// Whether a frame is for one of the port's addresses.
    pub(super) fn wants(&self, frame: &[u8]) -> bool {
        frame.first_chunk().is_some_and(|to| self.addresses.take(to))
    }

    /// The queue a frame is for; `None` where the port does not want it.
    pub(super) fn queue_for(&self, frame: &[u8]) -> Option<u16> {
        if !self.wants(frame) {
            return None;
        }
        // Earlier rules win, as no priority but 0 is taken.
        match self.rules.values().find(|r| r.matches(frame)).map(|r| r.action) {
            Some(Action::Drop) => None,
            Some(Action::Queue(queue)) => Some(queue),
            None => Some(0),
        }
    }

    pub(crate) const fn address(&self) -> Address {
        self.addresses.own
    }

    /// Gives the port an address of its own: `EINVAL` for a group's, or for none.
    pub(crate) fn set_address(&mut self, to: Address, out: &mut Outbox<'_, Self>) -> Result<(), Errno> {
        if is_group(&to) || to == [0; 6] {
            return Err(libc::EINVAL);
        }
        out.disclaim(self.end, LinkAddress::Mac(self.addresses.own));
        out.claim(self.end, LinkAddress::Mac(to));
        self.addresses.own = to;
        Ok(())
    }

    /// Sets the groups the port takes frames for.
    pub(crate) fn set_groups(&mut self, groups: &[rte_ether_addr]) -> Result<(), Errno> {
        if !self.model.multicast_list {
            return Err(libc::ENOTSUP);
        }
        if groups.iter().any(|g| !is_group(&g.addr_bytes)) {
            return Err(libc::EINVAL);
        }
        self.addresses.groups = groups.iter().map(|g| g.addr_bytes).collect();
        Ok(())
    }

    pub(crate) const fn set_every(&mut self, on: bool) {
        self.addresses.every = on;
    }
    pub(crate) const fn set_every_group(&mut self, on: bool) {
        self.addresses.every_group = on;
    }

    /// Whether the port could have this rule.
    pub(crate) fn check_rule(&self, rule: &Rule) -> Result<(), Errno> {
        if !self.started {
            return Err(libc::EINVAL);
        }
        match rule.action {
            Action::Queue(queue) if usize::from(queue) >= self.rx.len() => Err(libc::EINVAL),
            _ => Ok(()),
        }
    }
    /// Adds a rule, and answers its number, never 0.
    pub(crate) fn add_rule(&mut self, rule: Rule) -> Result<usize, Errno> {
        self.check_rule(&rule)?;
        self.next_rule += 1;
        self.rules.insert(self.next_rule, rule);
        Ok(self.next_rule)
    }
    /// Removes a rule; whether there was one.
    pub(crate) fn remove_rule(&mut self, number: usize) -> bool {
        self.rules.remove(&number).is_some()
    }
    pub(crate) fn remove_rules(&mut self) {
        self.rules.clear();
    }
}
