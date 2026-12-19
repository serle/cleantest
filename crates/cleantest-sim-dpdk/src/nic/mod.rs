//! The card: [`DpdkNic`], an [`Engine`] with no clock and no thread inside, which is one port.
//!
//! ```text
//!  mod      the port's life: configured, its queues set up, started, stopped, closed
//!  receive  the receive queues, and a frame's way from the cable into their buffers
//!  send     the transmit queues, and a packet's way onto the cable
//!  rules    which frames the port takes, and for which queue
//!  place    the bytes a packet is in
//!  fault    what a scenario arms on the card
//! ```
//!
//! The engine reads and writes packets' bytes, never their headers: those are the driver's, and
//! the library does them on the program's thread, as the driver does.

mod fault;
mod place;
mod receive;
mod rules;
mod send;

use core::{ffi::c_int, fmt, mem, time::Duration};
use std::collections::BTreeMap;

use cleantest_sim::{
    device::{AddressKind, Declared, Engine, FaultPoint as _, Outbox, PointRow, ProcessId, Turn, Window},
    fabric::{ETHERNET_FRAMES, LinkAddress, LinkEnd, Parcel},
    provider::KeysError,
};
use devlib_dpdk::abi::{rte_eth_link, rte_eth_stats};
use serde::Deserialize;
use worldports::Timestamp;

pub use fault::{Link, Rx, Tx};
pub(crate) use place::{Bytes, Place};
pub(crate) use receive::{Buffer, Layout, Part, Segment};
pub(crate) use rules::{Action, Address, Rule};
pub(crate) use send::Outgoing;

use crate::{
    model::{Model, USUAL_MTU},
    pool::Packet,
};

/// An `errno` value a call fails with.
pub(crate) type Errno = c_int;

/// The card's own keys in a device entry.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    /// The port's Ethernet address, `58:a2:e1:00:00:01`; one of the maker's, if it is left out.
    address: Option<String>,
    /// How long a packet takes from the queue to the wire.
    #[serde(default = "usual")]
    latency: Window,
}

const fn usual() -> Window {
    Window::new(Duration::from_micros(1), Duration::from_micros(4))
}

/// A simulated Ethernet card with one port, as DPDK drives it.
pub struct DpdkNic {
    name: String,
    pci: String,
    model: &'static Model,
    latency: Window,
    end: LinkEnd,
    /// Its cable is in, at both ends.
    carrier: bool,
    up: bool,
    mtu: u16,
    configured: bool,
    /// The process that configured it, whose packets its queues hold.
    owner: Option<ProcessId>,
    started: bool,
    /// How many times the port was started.
    starts: u32,
    /// The link is down for a while, as the port starts.
    waking: bool,
    /// It receives nothing before this.
    deaf_until: Option<Timestamp>,
    rx: Vec<Option<receive::RxQueue>>,
    tx: Vec<Option<send::TxQueue>>,
    addresses: rules::Addresses,
    rules: BTreeMap<usize, Rule>,
    next_rule: usize,
    stats: rte_eth_stats,
}

impl fmt::Debug for DpdkNic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DpdkNic")
            .field("name", &self.name)
            .field("driver", &self.model.driver)
            .field("up", &self.up)
            .field("started", &self.started)
            .field("queues", &(self.rx.len(), self.tx.len()))
            .finish_non_exhaustive()
    }
}

/// The card's work.
#[derive(Debug)]
pub struct Work(pub(crate) Step);

/// What a piece of work does.
#[derive(Debug)]
pub(crate) enum Step {
    /// Packet `number` of a transmit queue leaves.
    Leave { queue: u16, run: u32, number: u64 },
    /// A frame comes off the wire.
    Arrive(Vec<u8>),
    /// Some of a frame's bytes reach their buffers.
    Land(receive::Landing),
    /// The link goes down or comes back by itself, after start number `start`.
    Wake { start: u32, up: bool },
}

impl DpdkNic {
    pub(crate) const fn model(&self) -> &'static Model {
        self.model
    }
    /// The card's PCI address, which is its port's name.
    pub(crate) fn pci(&self) -> &str {
        &self.pci
    }
    pub(crate) const fn stats(&self) -> rte_eth_stats {
        self.stats
    }
    pub(crate) const fn is_started(&self) -> bool {
        self.started
    }
    /// How many queues the port was configured with, each way.
    pub(crate) const fn queues(&self) -> (usize, usize) {
        (self.rx.len(), self.tx.len())
    }
    /// The longest frame the port takes, its checksum counted.
    pub(crate) const fn longest(&self) -> u32 {
        self.mtu as u32 + 18
    }

    /// What the port says of its link: 25 Gb/s, both ways at once, agreed with the other end.
    pub(crate) fn link(&self) -> rte_eth_link {
        rte_eth_link {
            val64: if self.has_link() { 25_000 | 0b111 << 32 } else { 0 },
        }
    }
    const fn has_link(&self) -> bool {
        self.up && self.carrier && !self.waking
    }
    /// The link goes down, or comes back, as the port starts.
    fn wake(&mut self, start: u32, up: bool, out: &mut Outbox<'_, Self>) {
        if !self.started || start != self.starts {
            return;
        }
        self.waking = !up;
        if let Some(waking) = self.model.waking.filter(|_| up) {
            self.deaf_until = Some(out.now() + out.draw_from(waking.deaf));
        }
    }
    /// Takes the link down or brings it up, as pulling the cable and plugging it in do.
    pub const fn set_link(&mut self, up: bool) {
        self.up = up;
    }

    /// Sets the port's MTU: `EINVAL` outside the driver's bounds.
    pub(crate) const fn set_mtu(&mut self, mtu: u16) -> Result<(), Errno> {
        let (least, most) = self.model.mtu;
        if mtu < least || mtu > most {
            return Err(libc::EINVAL);
        }
        if self.started && !self.model.mtu_while_started {
            return Err(libc::EBUSY);
        }
        self.mtu = mtu;
        Ok(())
    }

    /// Gives the port its queues, none of them set up but those it had.
    pub(crate) fn configure(&mut self, (rx, tx): (u16, u16), mtu: u16, owner: Option<ProcessId>) -> Result<(), Errno> {
        if self.started {
            return Err(libc::EBUSY);
        }
        if rx > self.model.queues || tx > self.model.queues {
            return Err(libc::EINVAL);
        }
        self.set_mtu(if mtu == 0 { USUAL_MTU } else { mtu })?;
        self.rx.resize_with(rx.into(), || None);
        self.tx.resize_with(tx.into(), || None);
        (self.configured, self.owner) = (true, owner);
        Ok(())
    }

    /// Whether a queue may be set up now: `EINVAL` for one the port does not have.
    pub(crate) const fn sets_up(&self, queue: u16, of: usize) -> Result<(), Errno> {
        if queue as usize >= of {
            return Err(libc::EINVAL);
        }
        if self.started { Err(libc::EBUSY) } else { Ok(()) }
    }
    /// Sets a queue up, and answers the packets a failed start left in the one before it.
    pub(crate) fn set_up_rx(&mut self, queue: u16, layout: Layout) -> Vec<Packet> {
        let Some(place) = self.rx.get_mut(usize::from(queue)) else { return Vec::new() };
        place.replace(receive::RxQueue::new(layout)).map_or_else(Vec::new, |old| old.stranded)
    }
    /// Leaves the packets of a start that failed in their queue, as the driver does.
    pub(crate) fn strand(&mut self, queue: u16, packets: Vec<Packet>) {
        if let Some(Some(queue)) = self.rx.get_mut(usize::from(queue)) {
            queue.stranded = packets;
        }
    }
    pub(crate) fn set_up_tx(&mut self, queue: u16, descriptors: usize) {
        if let Some(place) = self.tx.get_mut(usize::from(queue)) {
            *place = Some(send::TxQueue::new(descriptors));
        }
    }

    /// What the receive queues need to start, in order: the driver's refusal where a queue is not
    /// set up.
    pub(crate) fn ready(&self) -> Result<Vec<Layout>, Errno> {
        if !self.configured {
            return Err(libc::EINVAL);
        }
        let missing = -self.model.no_queues;
        if self.tx.iter().any(Option::is_none) {
            return Err(missing);
        }
        self.rx.iter().map(|q| q.as_ref().map(|q| q.layout.clone()).ok_or(missing)).collect()
    }
    /// Starts the port, each receive queue with the buffers its layout needs.
    pub(crate) fn start(&mut self, buffers: &[Vec<Buffer>], out: &mut Outbox<'_, Self>) {
        for (queue, buffers) in self.rx.iter_mut().flatten().zip(buffers) {
            queue.start(buffers);
        }
        self.tx.iter_mut().flatten().for_each(|q| q.runs = true);
        self.started = true;
        self.starts += 1;
        (self.deaf_until, self.waking) = (None, false);
        if let Some(waking) = self.model.waking {
            if out.draw(0..2) == 0 {
                self.deaf_until = Some(out.now() + out.draw_from(waking.deaf));
            } else {
                let (down, up) = (out.draw_from(waking.up), out.draw_from(waking.down));
                let start = self.starts;
                out.at(out.now() + down, Work(Step::Wake { start, up: false }));
                out.at(out.now() + down + up, Work(Step::Wake { start, up: true }));
            }
        }
    }
    /// Stops the port, and answers every packet its queues held.
    pub(crate) fn stop(&mut self) -> Vec<Packet> {
        if !self.started {
            return Vec::new();
        }
        self.started = false;
        self.remove_rules();
        let mut held: Vec<Packet> = self.rx.iter_mut().flatten().flat_map(receive::RxQueue::stop).collect();
        held.extend(self.tx.iter_mut().flatten().flat_map(send::TxQueue::stop));
        held
    }
    /// Lets the port go: its queues and what it was told are forgotten. It answers the packets a
    /// failed start left; `EINVAL` while it runs.
    pub(crate) fn close(&mut self) -> Result<Vec<Packet>, Errno> {
        if self.started {
            return Err(libc::EINVAL);
        }
        self.configured = false;
        self.tx.clear();
        Ok(mem::take(&mut self.rx).into_iter().flatten().flat_map(|q| q.stranded).collect())
    }
    /// The process that drove the port has ended: the kernel resets the card as it closes the
    /// device's file. The packets were the process's, and go with it.
    fn abandon(&mut self) {
        self.stop();
        self.configured = false;
        self.owner = None;
        self.rx.clear();
        self.tx.clear();
        self.addresses.forget();
    }
}

fn address_of(text: &str) -> Option<Address> {
    let mut bytes = text.split(':').map(|b| u8::from_str_radix(b, 16).ok().filter(|_| b.len() == 2));
    let mut address = [0; 6];
    for byte in &mut address {
        *byte = bytes.next()??;
    }
    (bytes.next().is_none() && address[0] & 1 == 0 && address != [0; 6]).then_some(address)
}

/// One of the maker's addresses, by the card's place on the bus, so two cards of a world differ.
fn usual_address(model: &Model, pci: &str) -> Address {
    let digits: String = pci.chars().filter(char::is_ascii_hexdigit).collect();
    let [.., a, b, c] = u64::from_str_radix(&digits, 16).unwrap_or(0).to_be_bytes();
    let [x, y, z] = model.maker;
    [x, y, z, a, b, c]
}

impl Engine for DpdkNic {
    const KIND: &'static str = "nic";
    const DRIVERS: &'static [&'static str] = &Model::DRIVERS;
    const POINTS: &'static [PointRow] = &[Rx::ROW, Tx::ROW, Link::ROW];
    const SPEAKS: &'static [&'static str] = &[ETHERNET_FRAMES];
    const ADDRESS: Option<AddressKind> = Some(AddressKind::Mac);
    type Keys = Keys;
    type Work = Work;

    fn plug(card: &Declared, keys: Keys, out: &mut Outbox<'_, Self>) -> Result<Self, KeysError> {
        let driver = card.driver.as_deref().unwrap_or_default();
        let model = Model::of(driver.as_bytes()).ok_or_else(|| KeysError::new("driver", format!("DPDK drives no card here with `{driver}`")))?;
        if keys.latency.is_empty() {
            return Err(KeysError::new("latency", "its most is below its least"));
        }
        let Some(pci) = card.pci.clone() else {
            return Err(KeysError::new("pci", "DPDK knows a card by its PCI address: write one, `pci: 0000:01:00.0`"));
        };
        let own = match &keys.address {
            None => usual_address(model, &pci),
            Some(text) => address_of(text).ok_or_else(|| KeysError::new("address", format!("`{text}` is no Ethernet address of one card")))?,
        };
        let [end] = card.ends[..] else {
            return Err(KeysError::new("ports", "DPDK has one port of a card here: name one at most"));
        };
        out.claim(end, LinkAddress::Mac(own));
        Ok(Self {
            name: card.name.clone(),
            pci,
            model,
            latency: keys.latency,
            end,
            carrier: true,
            up: true,
            mtu: USUAL_MTU,
            configured: false,
            owner: None,
            started: false,
            starts: 0,
            waking: false,
            deaf_until: None,
            rx: Vec::new(),
            tx: Vec::new(),
            addresses: rules::Addresses {
                own,
                groups: Vec::new(),
                every: false,
                every_group: false,
            },
            rules: BTreeMap::new(),
            next_rule: 0,
            stats: rte_eth_stats::default(),
        })
    }

    /// Every packet is handed over by a call, so a look has no register to read.
    fn look(&mut self, turn: &Turn<'_>, _: &mut Outbox<'_, Self>) {
        match turn {
            Turn::Link { up, .. } => self.carrier = *up,
            Turn::ProcessEnds(process) if self.owner == Some(*process) => self.abandon(),
            _ => {}
        }
    }

    fn arrive(&mut self, _: LinkEnd, parcel: Parcel, out: &mut Outbox<'_, Self>) -> Option<Parcel> {
        self.offered(parcel, out)
    }

    fn run(&mut self, work: Work, out: &mut Outbox<'_, Self>) {
        match work.0 {
            Step::Leave { queue, run, number } => self.leave(queue, run, number, out),
            Step::Arrive(frame) => self.take_in(frame, out),
            Step::Land(landing) => self.land(&landing),
            Step::Wake { start, up } => self.wake(start, up, out),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Model, address_of, usual_address};

    #[test]
    fn an_address_is_six_pairs_of_one_card() {
        assert_eq!(address_of("58:a2:e1:00:00:01"), Some([0x58, 0xa2, 0xe1, 0, 0, 1]));
        for wrong in ["58:a2:e1:00:00", "58:a2:e1:00:00:01:02", "5:a2:e1:00:00:01", "01:00:5e:00:00:01", "00:00:00:00:00:00", ""] {
            assert_eq!(address_of(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn two_places_on_the_bus_have_two_addresses() {
        let model = Model::of(b"net_ice").expect("a model");
        let (one, other) = (usual_address(model, "0000:21:00.0"), usual_address(model, "0000:21:00.1"));
        assert_ne!(one, other);
        assert_eq!(one[..3], model.maker);
    }
}
