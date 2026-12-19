//! The card: [`RdmaNic`], an [`Engine`] with no clock and no thread inside.
//!
//! ```text
//!  memory   registrations and windows: which bytes a key reaches, and for whom
//!  numbers  the keys and the pair numbers the card gives out
//!  queues   completion queues, channels, shared receive queues, asynchronous events
//!  pairs    a queue pair's state, its requests, its receives
//!  driven   queues the program writes and reads itself, for a library that hands them over
//!  asks     a pair's own requests: trains, tries again, completions, the flush
//!  serves   what the peer's requests ask of it: order, landing, answers, refusals
//!  wire     what the two say to each other over the link
//!  closing  a context's end, and what goes when a process does
//!  fault    what a scenario arms on the card
//! ```
//!
//! Every object is known by the address of the C structure the program holds.

mod asks;
mod closing;
mod driven;
mod fault;
mod memory;
mod numbers;
mod pairs;
mod queues;
mod serves;
mod wire;

use core::{
    ffi::c_int,
    fmt,
    net::{Ipv4Addr, Ipv6Addr},
    time::Duration,
};
use std::{
    collections::{BTreeMap, VecDeque},
    os::fd::OwnedFd,
};

use cleantest_sim::{
    device::{AddressKind, Declared, Engine, FaultPoint as _, Outbox, PointRow, ProcessId, Turn, Window},
    fabric::{LinkAddress, LinkEnd, Parcel},
    provider::KeysError,
};
use devlib_ibverbs::abi::{ibv_context, ibv_event_type, ibv_gid_type, ibv_mtu, ibv_port_attr, ibv_port_state, verbs_context};
use serde::Deserialize;

use self::wire::{ROCE, Roce, Told};

pub use driven::{Arming, CompletionsAt, DrivenCompletion, DrivenCompletions, DrivenData, DrivenRequest, DrivenSends, DrivenVerb, Piece, Rung, SendsAt};
pub use fault::{Device, Port, Wc};
pub(crate) use memory::{Bytes, Wanted};
pub(crate) use pairs::{Moved, Receive, Request, Verb, verb_of};
pub(crate) use queues::Taken;

use crate::{
    model::{MAX_MESSAGE, Model},
    object::Object,
};

/// An `errno` value a verb fails with.
pub(crate) type Errno = c_int;

/// The card's own keys in a device entry.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    /// The port's IPv4 address, which its GIDs are made of.
    address: Ipv4Addr,
    /// How long the card takes to have a request on the wire, and to answer one of its own port's.
    #[serde(default = "usual")]
    latency: Window,
    /// The vendor's part number, where the card is another of the same maker's.
    part: Option<u32>,
    /// The firmware's version.
    firmware: Option<String>,
}

const fn usual() -> Window {
    Window::new(Duration::from_micros(1), Duration::from_micros(4))
}

/// An open device, as the program holds it.
#[derive(Debug)]
struct Context {
    object: Object<verbs_context>,
    /// The process that opened it: what is made on it is that process's.
    process: Option<ProcessId>,
    events: queues::Events,
}

/// A protection domain.
#[derive(Debug)]
struct Domain {
    object: Object<devlib_ibverbs::abi::ibv_pd>,
    /// What was made in it and not destroyed.
    users: u32,
}

/// A simulated RDMA card with one port.
pub struct RdmaNic {
    name: String,
    model: &'static Model,
    part: u32,
    firmware: String,
    guid: u64,
    latency: Window,
    gids: Vec<([u8; 16], ibv_gid_type)>,
    end: LinkEnd,
    up: bool,
    /// Its cable is in, at both ends.
    carrier: bool,
    /// The device died: nothing completes, and nothing is made on it again.
    dead: bool,
    next_handle: u32,
    numbers: numbers::Numbers,
    contexts: BTreeMap<usize, Context>,
    domains: BTreeMap<usize, Domain>,
    regions: BTreeMap<usize, memory::Region>,
    windows: BTreeMap<usize, memory::Window>,
    channels: BTreeMap<usize, queues::Channel>,
    completions: BTreeMap<usize, queues::Queue>,
    shared: BTreeMap<usize, queues::Shared>,
    pairs: BTreeMap<u32, pairs::Pair>,
    /// The pairs, in their lives, whose atomic waits for its turn: one runs at a time.
    atomics: VecDeque<(u32, u32)>,
}

impl fmt::Debug for RdmaNic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pairs: Vec<_> = self.pairs.iter().map(|(number, pair)| (number, pair.state())).collect();
        f.debug_struct("RdmaNic")
            .field("name", &self.name)
            .field("part", &self.part)
            .field("up", &self.up)
            .field("dead", &self.dead)
            .field("pairs", &pairs)
            .finish_non_exhaustive()
    }
}

/// The card's work.
#[derive(Debug)]
pub struct Work(pub(crate) Step);

/// What a piece of work does.
#[derive(Debug)]
pub(crate) enum Step {
    /// The pair's next train leaves.
    Leave { pair: u32 },
    /// No answer came in time.
    Silence { pair: u32 },
    /// The wait for a receive of the peer's is over.
    Resume { pair: u32 },
    /// Bytes the pair asked for reach memory.
    LandBack { pair: u32, life: u32 },
    /// Request `seq`, the pair's first, completes.
    Complete { pair: u32, life: u32, seq: u64 },
    /// Bytes of the peer's reach memory.
    Land { pair: u32, life: u32 },
    /// The next bytes the peer reads leave.
    Read { pair: u32, life: u32 },
    /// An atomic stores what it makes of the word it read.
    Store { pair: u32, life: u32, was: Option<u64> },
    /// The peer is told what became of a request.
    Tell { route: (LinkAddress, LinkAddress), mtu: ibv_mtu, told: Told },
}

impl RdmaNic {
    /// The address of the card's port that the table holds at `index`.
    pub(crate) fn gid(&self, index: usize) -> Option<([u8; 16], ibv_gid_type)> {
        self.gids.get(index).copied()
    }
    /// Whether the card's port has `address`.
    fn has_address(&self, address: &LinkAddress) -> bool {
        self.gids.iter().any(|(gid, _)| address_of(gid) == *address)
    }
    /// Whether the port sends and receives.
    const fn is_live(&self) -> bool {
        self.up && self.carrier && !self.dead
    }
    pub(crate) const fn guid(&self) -> u64 {
        self.guid
    }
    /// What the device answers of itself.
    pub(crate) fn attributes(&self) -> devlib_ibverbs::abi::ibv_device_attr_ex {
        self.model.attributes(self.part, &self.firmware, self.guid.to_be())
    }
    /// What the port answers of itself.
    pub(crate) fn port(&self, out: &Outbox<'_, Self>) -> ibv_port_attr {
        let live = self.is_live();
        ibv_port_attr {
            state: if live { ibv_port_state::ACTIVE } else { ibv_port_state::DOWN },
            max_mtu: ibv_mtu::MTU_4096,
            active_mtu: self.active_mtu(out),
            gid_tbl_len: c_int::try_from(self.gids.len()).unwrap_or(c_int::MAX),
            max_msg_sz: MAX_MESSAGE,
            pkey_tbl_len: 1,
            active_width: 1,
            active_speed: 32,
            phys_state: if live { 5 } else { 3 },
            // Ethernet.
            link_layer: 2,
            ..Default::default()
        }
    }

    fn handle(&mut self) -> u32 {
        self.next_handle += 1;
        self.next_handle
    }

    /// `EIO` once the device has died: nothing is made on it again.
    fn alive(&self) -> Result<(), Errno> {
        if self.dead { Err(libc::EIO) } else { Ok(()) }
    }

    /// Opens the device on `whole`, whose last field is the context the program is handed.
    pub(crate) fn open(&mut self, whole: verbs_context, events: OwnedFd, process: Option<ProcessId>) -> Result<*mut ibv_context, Errno> {
        self.alive()?;
        let object = Object::new(whole);
        // SAFETY: the structure is live, and the projection stays inside it.
        let context = unsafe { &raw mut (*object.as_ptr()).context };
        self.contexts.insert(
            context.addr(),
            Context {
                object,
                process,
                events: queues::Events::new(events),
            },
        );
        Ok(context)
    }

    /// The program's pointer to the open context at `context`.
    fn context_ptr(&self, context: usize) -> *mut ibv_context {
        self.contexts.get(&context).map_or(core::ptr::null_mut(), |c| {
            // SAFETY: the structure is live, and the projection stays inside it.
            unsafe { &raw mut (*c.object.as_ptr()).context }
        })
    }

    /// Makes a protection domain.
    pub(crate) fn allocate_domain(&mut self, context: usize) -> Result<*mut devlib_ibverbs::abi::ibv_pd, Errno> {
        self.alive()?;
        let object = Object::new(devlib_ibverbs::abi::ibv_pd {
            context: self.context_ptr(context),
            handle: self.handle(),
        });
        let at = object.as_ptr();
        self.domains.insert(object.at(), Domain { object, users: 0 });
        Ok(at)
    }

    /// Frees a protection domain: `EBUSY` while something made in it is left.
    pub(crate) fn free_domain(&mut self, domain: usize) -> Result<(), Errno> {
        match self.domains.get(&domain) {
            None => Err(libc::EINVAL),
            Some(d) if d.users > 0 => Err(libc::EBUSY),
            Some(_) => {
                self.domains.remove(&domain);
                Ok(())
            }
        }
    }

    fn domain(&mut self, at: usize) -> Result<&mut Domain, Errno> {
        self.domains.get_mut(&at).ok_or(libc::EINVAL)
    }

    /// Takes the port down or brings it up, and tells every open context.
    pub fn set_port(&mut self, up: bool, out: &mut Outbox<'_, Self>) {
        let was = self.is_live();
        self.up = up;
        self.port_changed(was, out);
    }

    /// Tells every open context, where the port is not as it `was`.
    fn port_changed(&mut self, was: bool, out: &mut Outbox<'_, Self>) {
        let live = self.is_live();
        if live == was || self.dead {
            return;
        }
        self.project_state(out);
        let kind = if live { ibv_event_type::PORT_ACTIVE } else { ibv_event_type::PORT_ERR };
        if let Some(unnamed) = self.model.measured.unnamed_event {
            self.raise_everywhere(ibv_event_type(unnamed), 0, out);
        }
        self.raise_everywhere(kind, 1, out);
    }

    /// The device dies, as after a fatal error of the card: every open context is told, and
    /// from here no request completes, with success or without.
    pub fn die(&mut self, out: &mut Outbox<'_, Self>) {
        if self.dead {
            return;
        }
        self.dead = true;
        self.project_state(out);
        self.raise_everywhere(ibv_event_type::DEVICE_FATAL, 0, out);
    }

    fn raise_everywhere(&mut self, kind: ibv_event_type, element: usize, out: &mut Outbox<'_, Self>) {
        for context in self.contexts.values_mut() {
            context.events.raise(kind, element, out);
        }
    }

    fn project_state(&self, out: &mut Outbox<'_, Self>) {
        let state = if self.is_live() { "4: ACTIVE" } else { "1: DOWN" };
        out.file(format!("/sys/class/infiniband/{}/ports/1/state", self.name), state);
    }
}

/// The card's node GUID: its maker's bytes and its address, so two cards of a world differ.
fn guid_of(model: &Model, address: Ipv4Addr) -> u64 {
    let [a, b, c, d] = address.octets();
    let maker = if model.vendor == 0x02c9 { [0x0c, 0x42, 0xa1] } else { [0xb4, 0x96, 0x91] };
    u64::from_be_bytes([maker[0], maker[1], maker[2], 0xff, 0xfe, b ^ a, c, d])
}

/// The address a GID is: IPv4's, where it is one mapped.
fn address_of(gid: &[u8; 16]) -> LinkAddress {
    LinkAddress::Ip(Ipv6Addr::from(*gid).to_canonical())
}

fn shown(gid: &[u8; 16]) -> String {
    let words: Vec<String> = gid.as_chunks().0.iter().map(|[a, b]| format!("{a:02x}{b:02x}")).collect();
    words.join(":")
}

impl Engine for RdmaNic {
    const KIND: &'static str = "nic";
    const DRIVERS: &'static [&'static str] = &["mlx5_core", "ice"];
    const SPEAKS: &'static [&'static str] = &[ROCE];
    const ADDRESS: Option<AddressKind> = Some(AddressKind::Ip);
    const POINTS: &'static [PointRow] = &[Wc::ROW, Port::ROW, Device::ROW];
    type Keys = Keys;
    type Work = Work;

    fn plug(card: &Declared, keys: Keys, out: &mut Outbox<'_, Self>) -> Result<Self, KeysError> {
        let driver = card.driver.as_deref().unwrap_or_default();
        let model = Model::of_driver(driver).ok_or_else(|| KeysError::new("driver", format!("no RDMA card here is driven by `{driver}`")))?;
        if keys.latency.is_empty() {
            return Err(KeysError::new("latency", "its most is below its least"));
        }
        let guid = guid_of(model, keys.address);
        let mut local = [0; 16];
        local[..2].copy_from_slice(&[0xfe, 0x80]);
        local[8..].copy_from_slice(&(guid ^ (2 << 56)).to_be_bytes());
        let routed = keys.address.to_ipv6_mapped().octets();
        let gids: Vec<_> = [local, routed].iter().flat_map(|g| model.gid_types.iter().map(|t| (*g, *t))).collect();
        let [end] = card.ends[..] else {
            return Err(KeysError::new("ports", "an RDMA card has one port here: name one at most"));
        };
        for (gid, _) in &gids {
            out.claim(end, address_of(gid));
        }
        let nic = Self {
            name: card.name.clone(),
            model,
            part: keys.part.unwrap_or(model.part),
            firmware: keys.firmware.unwrap_or_else(|| model.firmware.to_owned()),
            guid,
            latency: keys.latency,
            gids,
            end,
            up: true,
            carrier: true,
            dead: false,
            next_handle: 0,
            numbers: numbers::Numbers::default(),
            contexts: BTreeMap::new(),
            domains: BTreeMap::new(),
            regions: BTreeMap::new(),
            windows: BTreeMap::new(),
            channels: BTreeMap::new(),
            completions: BTreeMap::new(),
            shared: BTreeMap::new(),
            pairs: BTreeMap::new(),
            atomics: VecDeque::new(),
        };
        let root = format!("/sys/class/infiniband/{}", nic.name);
        nic.project_state(out);
        out.file(format!("{root}/fw_ver"), &nic.firmware);
        for (i, (gid, kind)) in nic.gids.iter().enumerate() {
            out.file(format!("{root}/ports/1/gids/{i}"), shown(gid));
            let kind = if *kind == ibv_gid_type::ROCE_V2 { "RoCE v2" } else { "IB/RoCE v1" };
            out.file(format!("{root}/ports/1/gid_attrs/types/{i}"), kind);
        }
        Ok(nic)
    }

    /// A request posted through the library is handed over by the call. What a look reads is
    /// the registers of the queues the program drives itself.
    fn look(&mut self, turn: &Turn<'_>, out: &mut Outbox<'_, Self>) {
        match turn {
            Turn::Link { up, .. } => {
                let was = self.is_live();
                self.carrier = *up;
                self.port_changed(was, out);
            }
            Turn::ProcessEnds(process) => self.process_ends(*process),
            _ => {}
        }
        if !self.dead {
            self.look_at_driven(out);
        }
    }

    fn run(&mut self, work: Work, out: &mut Outbox<'_, Self>) {
        if self.dead {
            return;
        }
        match work.0 {
            Step::Leave { pair } => self.leave(pair, out),
            Step::Silence { pair } => self.silence(pair, out),
            Step::Resume { pair } => self.resume(pair, out),
            Step::LandBack { pair, life } => self.landed_back(pair, life, out),
            Step::Complete { pair, life, seq } => self.complete_first(pair, life, seq, out),
            Step::Land { pair, life } => self.land(pair, life, out),
            Step::Read { pair, life } => self.read_on(pair, life, out),
            Step::Store { pair, life, was } => self.store(pair, life, was, out),
            Step::Tell { route, mtu, told } => {
                if self.is_live() {
                    self.say(route, mtu, Roce::Told(told), out);
                }
            }
        }
    }

    fn arrive(&mut self, _: LinkEnd, parcel: Parcel, out: &mut Outbox<'_, Self>) -> Option<Parcel> {
        if !self.has_address(&parcel.to) {
            return Some(parcel);
        }
        if self.is_live() {
            match parcel.value::<Roce>() {
                Some(Roce::Train(train)) => self.came((parcel.from, parcel.to), train, out),
                Some(Roce::Told(told)) => self.told(parcel.from, told, out),
                None => {}
            }
        }
        None
    }
}
