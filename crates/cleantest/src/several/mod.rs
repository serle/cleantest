//! Several machines in one test: a feed, its standby and a desk, say, with the links between them.
//!
//! A cluster is declared as one YAML document, and [`Cluster::each_seed`] runs the test's steps over
//! it, once for each seed. The steps hold all machines: they start programs on them, cut their links
//! and their power, and wait.
//!
//! ```text
//!   Cluster::from_yaml(YAML).each_seed(|c| ..)       new machines for each seed
//!
//!     c.machine("feed")                              one machine: its world, its addresses
//!     c.start("feed", "main", |w| serve(&w, at))     a program on it
//!     c.wait_until_listening(at, MS)                 until it takes calls
//!     c.partition(&["feed"])                         cut off from all others
//!     c.pause("feed", Some(50 * MS))                 its programs stand still
//!     c.power_off("feed", PowerOff::default())       gone without a goodbye
//!     c.boot("feed")                                 another life, with the same disk
//!     c.sleep(5 * MS)                                time passes for all
//! ```
//!
//! ```
//! use std::time::Duration;
//!
//! use cleantest::{prelude::*, several::Cluster};
//! use worldports::prelude::*;
//!
//! const PAIR: &str = "
//!     cluster:
//!       machines: { feed: {}, desk: {} }
//!       links: [ { cable: [feed, desk], latency: [5us, 50us] } ]
//!       threads: { seeds: 20 }
//! ";
//!
//! Cluster::from_yaml(PAIR).each_seed(|c| {
//!     let desk = c.machine("desk").at(7000);
//!     let quotes = c.start("desk", "main", move |w| {
//!         let (socket, mut quote) = (w.net().udp_bind(desk, &[])?, [0; 8]);
//!         let heard = w.net().recv_from_by(&socket, &mut quote, w.clock().now() + Duration::from_millis(5))?;
//!         std::io::Result::Ok(heard.map(|_| String::from_utf8_lossy(&quote).into_owned()))
//!     });
//!     c.wait_until_listening(desk, Duration::from_millis(5));
//!     c.start("feed", "main", move |w| {
//!         let socket = w.net().udp_bind("0.0.0.0:0".parse().expect("an address"), &[])?;
//!         w.net().send_to(&socket, b"SPX 6000", desk)
//!     });
//!     expect(&quotes.value()).is("Ok: SPX 6000");
//! });
//! ```
//!
//! Machines that a program computes are declared as Rust structs, a [`ClusterDecl`], which
//! [`each_seed`] takes.
//!
//! The names here may change in any 0.x release, as all of cleantest's may.

mod file;

use std::{panic::Location, path::Path};

pub use cleantest_contract::several::{
    ClockDecl, ClusterDecl, CorruptDecl, DatagramDecl, Drift, LinkDecl, Machine, MachineDecl, NoSuchEnd, NoSuchWay, PowerOff, Program, SimCluster, SimLinks, SizeDecl, SpanDecl, Told, Traffic,
    WallStep, WorldDecl, each_seed, sweep,
};
use cleantest_contract::{__private::try_sweep, scheduled::Sweep};
use serde::Serialize;
use serde_yaml_ng::Mapping;

use crate::{
    FailureKind,
    error::Error,
    failure::{fail_test, render},
    support::{inline, read},
};

/// Several machines and their links, as a document declares them.
///
/// ```yaml
/// cluster:
///   all: { fs: { files: { /etc/desk.yaml: 'strike: 6000' } } }     # merged into every machine
///   machines:
///     feed: { clock: { drift: [-100ppm, 100ppm], wall: { offset: { ahead: 300ms } } } }
///     desk: { host: { devices: [ { nic: { name: eth0, driver: mlx5_core } } ] } }
///   links: [ { switch: [feed, desk], latency: [5us, 50us] } ]
///   clock: { at: 2026-12-18T14:30:00Z }                            # the date the run begins at
///   threads: { seeds: 50 }
/// ```
///
/// | Key | What it takes |
/// |---|---|
/// | `machines` | a name each, and for each what a scenario's `world:` takes for one machine: `host`, `libraries`, `fs`, `env`, `faults`. Beside them its `clock`: `drift`, one value or a range the seed draws from; `wall`, how far its date is off and when it steps |
/// | `all` | the same keys, for every machine. A machine's own value wins; a map is merged key by key, a list is replaced |
/// | `links` | the links, with the keys of a world's `links:`. An end is `<machine>.<port>`, or the machine's name when it has one end |
/// | `clock` | `at`, and the keys of a scheduled run's time rule, as under `world.clock:` |
/// | `threads` | `seeds`, `seed` and the rest of a scheduled run's keys, as under `world.threads:` |
/// | `duplicate_identity` | `allowed`: two ends of one link may have one address |
#[derive(Debug)]
#[must_use = "a cluster runs nothing until `each_seed`"]
pub struct Cluster {
    /// Where it stands, for a report.
    source: String,
    at: &'static Location<'static>,
    doc: Mapping,
}

impl Cluster {
    /// Returns the cluster that `yaml` declares.
    ///
    /// # Panics
    ///
    /// When `yaml` is no YAML, or has no `cluster:`. What the cluster declares is read by
    /// [`each_seed`](Self::each_seed).
    #[track_caller]
    pub fn from_yaml(yaml: &str) -> Self {
        Self::new(inline(), yaml, Location::caller())
    }

    /// Returns the cluster that the file at `path` declares, a path from the package's root.
    ///
    /// # Panics
    ///
    /// When the file cannot be read, and as [`from_yaml`](Self::from_yaml).
    #[track_caller]
    pub fn from_file(path: impl AsRef<Path>) -> Self {
        let (source, text) = read(path.as_ref());
        Self::new(source, &text, Location::caller())
    }

    fn new(source: String, text: &str, at: &'static Location<'static>) -> Self {
        let doc = file::document(text).unwrap_or_else(|e| refuse(&source, at, &e));
        Self { source, at, doc }
    }

    /// Sets the key at `path`, which begins with `cluster`: `.set("cluster.links[0].latency", "1ms")`.
    /// A key that is not there is added; an item of a list must be there.
    ///
    /// # Panics
    ///
    /// When the value does not serialise, and when the path leads through what is no map or list.
    #[track_caller]
    pub fn set(mut self, path: &str, value: impl Serialize) -> Self {
        if let Err(e) = file::set(&mut self.doc, path, value) {
            panic!("set {path}: {e}");
        }
        self
    }

    /// Runs `steps` over the machines, once for each seed the document says: `threads: { seeds: 200 }`,
    /// or `seed:` for one.
    ///
    /// Each run has new machines, and is scheduled: one thread of them all moves at a time, in an
    /// order the seed draws. The first run that does not finish fails the test with its seed and the
    /// command that replays it. A program that panicked or returned an `Err` fails its run, whether
    /// or not the steps waited for it, and so does what the end of a machine finds. The programs that
    /// still run when the steps return are killed.
    ///
    /// The steps are a function that captures nothing: what a run needs it makes itself. Their
    /// thread is on no machine, so it takes its time from [`SimCluster::sleep`].
    ///
    /// # Panics
    ///
    /// When the document names no seeds or does not load, and when a run does not finish.
    #[track_caller]
    pub fn each_seed(self, steps: fn(SimCluster)) {
        let Self { source, at, doc } = self;
        let sweep: Sweep = file::sweep(&doc).unwrap_or_else(|e| refuse(&source, at, &e));
        if let Err(e) = file::declared(&doc) {
            refuse(&source, at, &e);
        }
        let declare = || file::declared(&doc).unwrap_or_else(|e| unreachable!("the document was read before: {e}"));
        if let Err(e) = try_sweep(&sweep, declare, steps) {
            refuse(&source, at, &file::refused(&e));
        }
    }
}

/// Reads one machine's world, for a [`MachineDecl`]: what a scenario writes under `world:`.
///
/// ```
/// use cleantest::several::{self, MachineDecl};
///
/// let desk = MachineDecl {
///     world: several::world("fs: { files: { /etc/desk.yaml: 'strike: 6000' } }"),
///     ..MachineDecl::named("desk")
/// };
/// # assert_eq!(desk.name, "desk");
/// ```
///
/// # Panics
///
/// When `yaml` declares no world.
#[must_use]
#[track_caller]
pub fn world(yaml: &str) -> WorldDecl {
    match file::world(yaml) {
        Ok(world) => world,
        Err(e) => refuse(&inline(), Location::caller(), &e),
    }
}

/// Fails the test: the document does not load.
fn refuse(source: &str, at: &Location<'_>, e: &Error) -> ! {
    fail_test(at, render(source, &[(FailureKind::Load, e.to_string())]))
}
