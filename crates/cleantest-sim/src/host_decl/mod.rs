//! `world.host:` as a scenario declares it: the machine the modelled calls answer from and the
//! files under `/proc`, `/sys` and `/dev` project. Every key has one meaning and one default
//! (the default host's, never the build host's); a key not in the table is a load error.

mod block;
mod cards;
mod commands;
pub(crate) mod convert;
mod gpu;
mod links;
mod net;
mod ring;

use std::{borrow::ToOwned, collections::BTreeMap, format, string::String, vec::Vec};

use serde::{Deserialize, de::IgnoredAny};
use serde_json::Value;

pub use self::convert::HostDeclError;
pub use self::links::{CorruptDecl, DatagramDecl, LinkDecl};
pub(crate) use self::links::{Side, wiring};
pub use self::ring::SpanDecl;

/// The keys of a machine, for the nearest-key refusal.
pub const HOST_KEYS: &[&str] = &[
    "preset",
    "kernel",
    "numa",
    "cpus",
    "thp",
    "vm",
    "user",
    "rlimits",
    "cgroup",
    "mounts",
    "block",
    "irqs",
    "modules",
    "devices",
    "commands",
    "address",
    "crash",
    "own_addresses",
];

/// The keys of the table cleantest keeps and does not read, with what each would do: refused,
/// never ignored.
pub const LATER_HOST_KEYS: &[(&str, &str)] = &[
    ("preset", "names a machine described elsewhere"),
    ("irqs", "sets `/proc/interrupts` and IRQ affinities"),
    ("modules", "sets `/sys/module/<name>`"),
    ("address", "places the host on the simulated network"),
];

/// `world.host:`: the machine, as declared.
#[doc(hidden)]
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostDecl {
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    kernel: Option<KernelDecl>,
    #[serde(default)]
    numa: Option<Vec<NodeDecl>>,
    #[serde(default)]
    cpus: Option<CpusDecl>,
    #[serde(default)]
    thp: Option<ThpDecl>,
    #[serde(default)]
    vm: Option<BTreeMap<String, Knob>>,
    #[serde(default)]
    user: Option<UserDecl>,
    #[serde(default)]
    rlimits: Option<RlimitsDecl>,
    #[serde(default)]
    cgroup: Option<CgroupDecl>,
    #[serde(default)]
    mounts: Option<BTreeMap<String, MountDecl>>,
    #[serde(default)]
    block: Option<Vec<block::BlockDecl>>,
    #[serde(default)]
    irqs: Option<IgnoredAny>,
    #[serde(default)]
    modules: Option<IgnoredAny>,
    #[serde(default)]
    devices: Option<Vec<BTreeMap<String, DeviceDecl>>>,
    #[serde(default)]
    commands: Option<BTreeMap<String, Vec<commands::RunDecl>>>,
    #[serde(default)]
    address: Option<IgnoredAny>,
    #[serde(default)]
    crash: Option<CrashDecl>,
    /// `over_links`: what a program sends from one address of the machine to another goes out of
    /// the one's port and in by the other's, as routing rules make it; else it stays inside.
    #[serde(default)]
    own_addresses: OwnAddresses,
}

/// The way between two addresses of one machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OwnAddresses {
    /// Over the loopback, as a kernel does without more rules.
    #[default]
    Inside,
    /// Over the ports' links.
    OverLinks,
}

impl HostDecl {
    /// The first key of this declaration a child's world does not see, from `world.` down
    /// (`world.host.cpus`), or `None` when it declares the huge-page pools alone. A child's
    /// machine is the default declaration's, with only the pools carried to it in the host block.
    /// An empty map or list (`vm: {}`) declares
    /// nothing, so it is not counted.
    pub(crate) fn unseen_by_children(&self) -> Option<String> {
        let keys = [
            ("kernel", self.kernel.is_some()),
            ("cpus", self.cpus.is_some()),
            ("thp", self.thp.is_some()),
            ("vm", self.vm.as_ref().is_some_and(|m| !m.is_empty())),
            ("user", self.user.is_some()),
            ("rlimits", self.rlimits.is_some()),
            ("cgroup", self.cgroup.is_some()),
            ("mounts", self.mounts.as_ref().is_some_and(|m| !m.is_empty())),
            ("block", self.block.as_ref().is_some_and(|b| !b.is_empty())),
            ("devices", self.devices.as_ref().is_some_and(|d| !d.is_empty())),
            ("commands", self.commands.as_ref().is_some_and(|c| !c.is_empty())),
            ("crash", self.crash.is_some()),
            ("own_addresses", self.own_addresses != OwnAddresses::Inside),
        ];
        if let Some((k, _)) = keys.iter().find(|(_, set)| *set) {
            return Some(format!("world.host.{k}"));
        }
        let nodes = self.numa.as_deref().unwrap_or_default();
        if nodes.len() > 1 {
            return Some("world.host.numa".to_owned());
        }
        nodes.iter().enumerate().find_map(|(i, n)| {
            let key = [("cpus", n.cpus.is_some()), ("memory", n.memory.is_some()), ("distances", !n.distances.is_empty())]
                .into_iter()
                .find(|(_, set)| *set)?
                .0;
            Some(format!("world.host.numa[{i}].{key}"))
        })
    }
}

/// A value of a `/proc/sys/vm` knob or a KSM key: a number, a word or a flag.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum Knob {
    Flag(bool),
    Number(u64),
    Text(String),
    Map(BTreeMap<String, Knob>),
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct KernelDecl {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    version_signature: Option<String>,
    #[serde(default)]
    config: BTreeMap<String, String>,
    #[serde(default)]
    options: OptionsDecl,
    #[serde(default)]
    cmdline: Option<String>,
    #[serde(default)]
    io_uring: Option<ring::RingDecl>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionsDecl {
    #[serde(default)]
    secretmem: Option<bool>,
    #[serde(default)]
    io_uring_disabled: Option<u8>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeDecl {
    #[serde(default)]
    cpus: Option<String>,
    #[serde(default)]
    memory: Option<SizeDecl>,
    #[serde(default)]
    distances: Vec<u32>,
    #[serde(default)]
    hugepages: BTreeMap<String, PoolDecl>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PoolDecl {
    #[serde(default)]
    nr: u64,
    #[serde(default)]
    allocatable: Option<u64>,
    #[serde(default)]
    used: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CpusDecl {
    #[serde(default)]
    isolated: Option<String>,
    #[serde(default)]
    online: Option<String>,
    /// The idle states: refused, with a message of their own.
    #[serde(default)]
    idle: Option<IgnoredAny>,
    #[serde(default)]
    caches: Option<IgnoredAny>,
    #[serde(default)]
    tsc_freq_khz: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThpDecl {
    #[serde(default)]
    enabled: Option<String>,
    #[serde(default)]
    defrag: Option<String>,
    #[serde(default)]
    shmem_enabled: Option<String>,
    #[serde(default)]
    sizes: Option<IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct UserDecl {
    #[serde(default)]
    uid: Option<u32>,
    #[serde(default)]
    caps: Option<Vec<String>>,
    #[serde(default)]
    userns_root: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RlimitsDecl {
    #[serde(default)]
    memlock: Option<LimitDecl>,
    #[serde(default)]
    rtprio: Option<LimitDecl>,
    #[serde(default)]
    nice: Option<LimitDecl>,
    #[serde(default)]
    stack: Option<LimitDecl>,
    #[serde(default)]
    nofile: Option<LimitDecl>,
}

/// A limit: one value for both soft and hard, or `{ soft, hard }`; `unlimited` (or `max`) is
/// none.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum LimitDecl {
    Both(SizeDecl),
    Pair { soft: SizeDecl, hard: SizeDecl },
}

/// A size in bytes or a count: a number, a size (`512MiB`, `3g`), or `max`
/// / `unlimited` / `infinity` for none.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum SizeDecl {
    /// A count of bytes.
    Number(u64),
    /// With its unit: `256KiB`.
    Text(String),
}

impl From<u64> for SizeDecl {
    fn from(bytes: u64) -> Self {
        Self::Number(bytes)
    }
}

impl From<&str> for SizeDecl {
    fn from(text: &str) -> Self {
        Self::Text(text.into())
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CgroupDecl {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    namespace_root: bool,
    #[serde(default)]
    cpuset: Option<String>,
    #[serde(default)]
    memory: Option<MemoryDecl>,
    #[serde(default)]
    hugetlb: BTreeMap<String, HugetlbDecl>,
    #[serde(default)]
    memory_hugetlb_accounting: Option<bool>,
    #[serde(default)]
    ancestors: BTreeMap<String, AncestorDecl>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryDecl {
    #[serde(default)]
    max: Option<SizeDecl>,
    #[serde(default)]
    high: Option<SizeDecl>,
    /// Starting charges (later: the host model does not model `memory.stat`).
    #[serde(default)]
    stat: Option<IgnoredAny>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct HugetlbDecl {
    #[serde(default)]
    max: Option<SizeDecl>,
    #[serde(default)]
    current: Option<SizeDecl>,
    #[serde(default)]
    rsvd: Option<RsvdDecl>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RsvdDecl {
    #[serde(default)]
    max: Option<SizeDecl>,
    #[serde(default)]
    current: Option<SizeDecl>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AncestorDecl {
    #[serde(default)]
    memory: Option<MemoryDecl>,
    #[serde(default)]
    hugetlb: BTreeMap<String, HugetlbDecl>,
    #[serde(default)]
    cpuset: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MountDecl {
    /// A RAM-backed mount: `tmpfs` or `hugetlbfs`.
    #[serde(default, rename = "type")]
    kind: Option<String>,
    /// A filesystem on a block device: `ext4`, `xfs` or `btrfs`.
    #[serde(default)]
    fs: Option<String>,
    #[serde(default)]
    pagesize: Option<String>,
    #[serde(default)]
    size: Option<SizeDecl>,
    /// The block device of an `fs:` mount, by its name under `block:`.
    #[serde(default)]
    device: Option<String>,
    /// The mount options of an `fs:` mount (`rw,noatime`).
    #[serde(default)]
    options: Option<String>,
    /// Directories below the mount point that exist from the start.
    #[serde(default)]
    dirs: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
struct DeviceDecl {
    /// The card's name, in reports, faults and its library.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    pci: Option<String>,
    #[serde(default)]
    pci_id: Option<PciIdDecl>,
    #[serde(default)]
    numa: Option<u32>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    driver: Option<String>,
    #[serde(default)]
    ports: Vec<PortDecl>,
    /// A GPU's render node, its name under `/dev/dri`.
    #[serde(default)]
    render_node: Option<String>,
    /// A GPU's UUID (`GPU-…`).
    #[serde(default)]
    uuid: Option<String>,
    /// When a card's write into a GPU's memory is visible to its kernels.
    #[serde(default)]
    card_writes: Option<CardWritesDecl>,
    /// Weak GPU stores the host may see out of order.
    #[serde(default)]
    pcie_reorder: Option<ReorderDecl>,
    /// Write-combined host stores.
    #[serde(default)]
    wc: Option<WcDecl>,
    /// A queue family's read of memory it has not acquired: `poison` or `pass`.
    #[serde(default)]
    unacquired_reads: Option<String>,
    /// The BAR1 aperture.
    #[serde(default)]
    bar1: Option<SizeDecl>,
    /// Its atomics on host memory are atomic with the host's.
    #[serde(default)]
    host_native_atomics: Option<bool>,
    /// The keys of the engine that simulates the card.
    #[serde(flatten)]
    rest: BTreeMap<String, Value>,
}

/// `card_writes:` of a GPU.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CardWritesDecl {
    /// `after_flush` (adversarial) or `at_completion` (as measured).
    #[serde(default)]
    pub(crate) visible_to_kernels: Option<String>,
    /// A card write that lands while a flush runs is not covered by it.
    #[serde(default)]
    pub(crate) late_during_flush: Option<bool>,
}

/// `pcie_reorder:` of a GPU: the share of each weak store held back, and for how many stores.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReorderDecl {
    #[serde(default)]
    pub(crate) relaxed: Option<f64>,
    #[serde(default)]
    pub(crate) device: Option<f64>,
    #[serde(default)]
    pub(crate) window: Option<u32>,
}

/// `wc:` of a GPU.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WcDecl {
    /// `until_fence` (adversarial) or `flush_each_store`.
    pub(crate) hold: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PciIdDecl {
    vendor: u16,
    device: u16,
}

#[derive(Debug, Default, Deserialize)]
struct PortDecl {
    name: String,
    /// The port at the other end of its cable.
    #[serde(default)]
    cable: Option<String>,
    /// The kernel's address on it, with its network's length: `10.0.0.1/24`.
    #[serde(default)]
    address: Option<String>,
    /// Its Ethernet address; made from `address`, if it is left out.
    #[serde(default)]
    mac: Option<String>,
    #[serde(default)]
    queues: Option<u32>,
    #[serde(default)]
    latency: Option<SpanDecl>,
    #[serde(default)]
    zero_copy: Option<bool>,
    #[serde(default)]
    devmem: Option<bool>,
    #[serde(default)]
    xsk: net::XskDecl,
    #[serde(default)]
    queue: net::QueueDecl,
    #[serde(flatten)]
    rest: BTreeMap<String, Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CrashDecl {
    #[serde(default)]
    torn: bool,
    #[serde(default)]
    torn_prefix: Option<SizeDecl>,
}
