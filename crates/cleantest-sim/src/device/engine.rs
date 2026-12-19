//! What the author of a simulated card writes: the [`Engine`], what cleantest read of its entry
//! ([`Declared`]), why it is looked at ([`Turn`]), and the times its facts are ([`Window`]).

use core::time::Duration;
use std::{fmt, string::String, vec::Vec};

use serde::{Deserialize, Deserializer, de::DeserializeOwned, de::Error as _};
use worldports::{CallEnd, TypedCall};

use super::{fault::PointRow, outbox::Outbox};
use crate::{
    fabric::{LinkEnd, Parcel},
    provider::KeysError,
};

/// A simulated card: a piece of code with no clock and no thread inside. The world calls it, and
/// it answers with work and due times through its [`Outbox`].
///
/// ```text
///  plug ── once, while the world is built: its files, its first work
///  look ── a library call ended, a watched call is about to run, the program idled, the world ends
///  run  ── work that is due: lands its effect
///  arrive ─ a parcel comes off a link
/// ```
///
/// An engine makes no world call: what it asks of the world goes through `out`, which acts once
/// the cards' lock is released.
#[diagnostic::on_unimplemented(message = "`{Self}` is no card's engine", label = "implement `cleantest_sim::device::Engine` for it: `plug`, `look` and `run`")]
pub trait Engine: Send + Sized + 'static {
    /// The key of its entries under `world.host: { devices: [..] }`: `gpu`, `nic`, `fpga`,
    /// `dpu` or `nvme`.
    const KIND: &'static str;
    /// The `driver:` values it serves; empty, any. Two engines that serve one entry are two
    /// libraries of one device: each has a card of its own, found by its type, and neither may
    /// name a fault point or a key that the other has.
    const DRIVERS: &'static [&'static str] = &[];
    /// What a scenario may arm on it (`world.faults: { <card>.<point>: .. }`).
    const POINTS: &'static [PointRow] = &[];
    /// Whether a forked child drives a card of its own. `true` for a library that gives each
    /// process its own contexts, streams and queues on the device, and whose memory the two
    /// share through descriptors: the child's card is new, with the entry's keys and none of
    /// `world.faults:`. A fork is refused in a world with a card whose processes share more.
    ///
    /// A process inside a seeded run has an engine of its own too, which goes when it ends; the
    /// faults, and the counts of its points, are the card's. Such an engine speaks on no link.
    const EACH_PROCESS: bool = false;
    /// The protocols it takes off a link: [`ETHERNET_FRAMES`](crate::fabric::ETHERNET_FRAMES),
    /// or the names of its own. A card that speaks none has no end of a link.
    const SPEAKS: &'static [&'static str] = &[];
    /// The address its key `address` gives it, if it has that key: in a run of several machines a
    /// card that declares none is given its port's.
    const ADDRESS: Option<AddressKind> = None;
    /// The keys of a device entry that are the engine's own: its facts, and its times.
    type Keys: DeserializeOwned;
    /// One piece of work held for later.
    type Work: Send;

    /// Makes the card, while the world is built and before the program's first call.
    ///
    /// # Errors
    ///
    /// The key whose value the engine cannot serve, and why: the load error names the card.
    fn plug(card: &Declared, keys: Self::Keys, out: &mut Outbox<'_, Self>) -> Result<Self, KeysError>;
    /// A call ended, or a watched call is about to run, or the program idled, or the world is
    /// ending: reads the registers.
    fn look(&mut self, turn: &Turn<'_>, out: &mut Outbox<'_, Self>);
    /// Work that is due: lands its effect.
    fn run(&mut self, work: Self::Work, out: &mut Outbox<'_, Self>);
    /// A parcel of a protocol it speaks arrives at `end`, one of [`Declared::ends`]. What it
    /// leaves, it answers: the next engine of the end is asked, and then the port's kernel.
    fn arrive(&mut self, end: LinkEnd, parcel: Parcel, out: &mut Outbox<'_, Self>) -> Option<Parcel> {
        let _ = (end, out);
        Some(parcel)
    }
}

/// What a card's own address is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressKind {
    /// An IPv4 address: `10.0.0.1`.
    Ip,
    /// An Ethernet address: `02:00:0a:00:00:01`.
    Mac,
}

/// What cleantest read of a device entry, the keys every device has. The engine's own keys are
/// its [`Engine::Keys`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Declared {
    /// The card's name in reports, in `faults:` and in `e.cards`: `mlx5_0`.
    pub name: String,
    /// Its PCI address: `0000:41:00.0`.
    pub pci: Option<String>,
    /// Its PCI vendor and device.
    pub pci_id: Option<PciId>,
    /// Its NUMA node.
    pub numa: Option<u32>,
    /// Its model, as `lspci` names it.
    pub model: Option<String>,
    /// The kernel driver bound to it.
    pub driver: Option<String>,
    /// Each port's `name`, in the entry's order.
    pub ports: Vec<String>,
    /// Where it meets its links: an end for each of its ports, or one of its own where the entry
    /// names none; none for a card that speaks on no link.
    pub ends: Vec<LinkEnd>,
    /// A GPU's UUID, by which the world's device memory knows it.
    pub gpu: Option<String>,
}

/// A PCI vendor and device id. Made with [`PciId::new`]: it may gain fields.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub struct PciId {
    /// The vendor id.
    pub vendor: u16,
    /// The device id.
    pub device: u16,
}

impl PciId {
    /// Returns the id of `vendor`'s `device`.
    #[must_use]
    pub const fn new(vendor: u16, device: u16) -> Self {
        Self { vendor, device }
    }
}

/// One process of the machine, as a card tells it from the others: whose call it answers
/// ([`Outbox::caller`]), and which has ended ([`Turn::ProcessEnds`]). Never one number twice.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ProcessId(pub(crate) u64);

/// Why a card is looked at. A `match` on it ends with `_ => {}`: it may gain cases.
#[non_exhaustive]
pub enum Turn<'a> {
    /// A library call ended, of any library, and how it ended.
    Library(&'a TypedCall<'a>, &'a CallEnd<'a>),
    /// The program polled and found nothing (`threads.idle_hint`).
    Idle,
    /// The cable of one of its ends was pulled out, or plugged in (`w.links().set_carrier`).
    Link {
        /// The end.
        end: LinkEnd,
        /// Whether it has its carrier.
        up: bool,
    },
    /// A process that used the machine's cards has ended, killed or not, and told no library: the
    /// card lets go of what it made, as a driver does when the last descriptor of its device file
    /// closes. Its memory is still there, and is taken away once every card was told. Never told to
    /// an engine of [`EACH_PROCESS`](Engine::EACH_PROCESS) of its own process: that engine is gone.
    ProcessEnds(ProcessId),
    /// The last look: the program's threads have ended.
    WorldEnds,
}

impl fmt::Debug for Turn<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Library(call, _) => write!(f, "Library({})", call.entry()),
            Self::Idle => f.write_str("Idle"),
            Self::Link { end, up } => write!(f, "Link({end:?}, {up})"),
            Self::ProcessEnds(process) => write!(f, "ProcessEnds({process:?})"),
            Self::WorldEnds => f.write_str("WorldEnds"),
        }
    }
}

/// A least and a most time, both included: a fact measured on a real card (`[8us, 40us]`).
///
/// ```
/// use core::time::Duration;
/// use cleantest_sim::device::Window;
///
/// let w: Window = serde_json::from_str(r#"["8us", "40us"]"#).expect("a window");
/// assert_eq!((w.least(), w.most()), (Duration::from_micros(8), Duration::from_micros(40)));
/// assert!(w.contains(Duration::from_micros(10)) && !w.is_empty());
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Window {
    least: Duration,
    most: Duration,
}

impl Window {
    /// Returns the window from `least` to `most`.
    #[must_use]
    pub const fn new(least: Duration, most: Duration) -> Self {
        Self { least, most }
    }
    /// Returns its least time.
    #[must_use]
    pub const fn least(&self) -> Duration {
        self.least
    }
    /// Returns its most time.
    #[must_use]
    pub const fn most(&self) -> Duration {
        self.most
    }
    /// Returns whether it holds no time: its most is below its least.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.most.as_nanos() < self.least.as_nanos()
    }
    /// Returns whether `time` lies in it.
    #[must_use]
    pub fn contains(&self, time: Duration) -> bool {
        (self.least..=self.most).contains(&time)
    }
}

impl<'de> Deserialize<'de> for Window {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let [least, most] = <[String; 2]>::deserialize(d)?;
        let read = |s: &str| cleantest_report::__private::parse_duration(s).map_err(D::Error::custom);
        Ok(Self::new(read(&least)?, read(&most)?))
    }
}

/// Reads one duration with a scenario's units (`5ms`, `40us`), for an engine's key:
/// `#[serde(with = "cleantest_sim::device::duration")]`.
pub mod duration {
    use core::time::Duration;
    use std::string::String;

    use serde::{Deserialize, Deserializer, de::Error as _};

    /// Reads a duration written with its unit.
    ///
    /// # Errors
    ///
    /// When the value is not a string, or not a duration.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        let text = String::deserialize(d)?;
        cleantest_report::__private::parse_duration(&text).map_err(D::Error::custom)
    }
}
