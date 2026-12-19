//! `world.faults:` as a scenario writes it: a map of points to one fault or a list, each fault
//! one action and its selectors, with the keys of later actions and other kinds of fault read
//! only to refuse them.

use std::{
    fmt,
    string::{String, ToString},
    time::Duration,
    vec,
    vec::Vec,
};

use serde::{
    Deserialize, Deserializer,
    de::{
        Error, IgnoredAny, MapAccess, SeqAccess, Visitor,
        value::{MapAccessDeserializer, SeqAccessDeserializer},
    },
};

use serde_json::Value;

use super::sites::is_part_name;
use cleantest_report::__private::parse_duration as parse;

/// One declared fault, as YAML writes it under its point: `{ fail: ENOSPC, path: /var/lib/desk/wal,
/// after: 2s }`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FaultDecl {
    /// The action: the call fails with this errno (`ENOSPC`).
    pub(super) fail: Option<String>,
    /// The path it applies to; every path when absent.
    pub(super) path: Option<String>,
    /// The Nth matching call (from 1, counted from the world's start) is the first it fires on.
    pub(super) nth: Option<u64>,
    /// It fires from this simulated instant on (`2s`, after the clock's start).
    #[serde(default, deserialize_with = "opt_duration")]
    pub(super) after: Option<Duration>,
    /// How many calls it fires on: one with `nth:`, every one otherwise, when absent.
    pub(super) times: Option<u64>,
    /// A fault that may never fire; otherwise one that never fired fails the test.
    #[serde(default)]
    pub(super) optional: bool,
    /// Read only to refuse it: the point is the key.
    pub(super) call: Option<IgnoredAny>,
    /// Read only to refuse it: the action is `fail:`.
    pub(super) errno: Option<IgnoredAny>,
    /// The other kinds of fault, read only to refuse them naming their parts.
    pub(super) latency: Option<IgnoredAny>,
    pub(super) loss: Option<IgnoredAny>,
    pub(super) reorder: Option<IgnoredAny>,
    pub(super) reset: Option<IgnoredAny>,
    pub(super) timeout: Option<IgnoredAny>,
    pub(super) conflict: Option<IgnoredAny>,
    /// The action: the thread that arrives stops there until the test releases it (`true` only).
    pub(super) park: Option<bool>,
    /// The action: the process dies at the point, before the call (`true` only).
    pub(super) kill: Option<bool>,
    /// The participant a park or kill acts in (a child's name); every child when absent.
    pub(super) of: Option<String>,
    /// The thread of the participant, by its spawn path (`0`: its main thread).
    pub(super) thread: Option<String>,
    /// A later action, read only to refuse it.
    pub(super) signal: Option<IgnoredAny>,
    /// The action: the call transfers at most this many bytes (a short read or write).
    pub(super) short: Option<u64>,
    /// The action: the call's ancillary part is cut (`fds`: `recv_fds` drops the descriptors,
    /// `MSG_CTRUNC`).
    pub(super) truncate: Option<String>,
    /// The action: a socket's peer is said to be run by another user: this user ID.
    pub(super) user: Option<u32>,
    /// The action: a durability point answers `Ok` and makes nothing durable (`true` only).
    pub(super) lie: Option<bool>,
    /// The action: the device's cache flush fails with this errno (`EIO`) at a durability point,
    /// which answers it; the unflushed writes of every file on the device are dropped.
    pub(super) flush: Option<String>,
    /// The block device a `flush:` fails on, by its name under `world.host.block`; the device
    /// under the call's file when absent.
    pub(super) device: Option<String>,
    /// With `flush:`, the filesystem aborts: every later call that changes it fails (`true`
    /// only).
    pub(super) abort: Option<bool>,
    /// With `abort:`, what a directory's sync answers afterwards: `lies` (`Ok`, nothing made
    /// durable) where the filesystem would report the abort.
    pub(super) dir_sync: Option<String>,
}

/// A point's value: one fault, or a list of them.
#[derive(Clone, Debug, Default)]
pub(crate) struct FaultList(pub(super) Vec<FaultDecl>);

impl<'de> Deserialize<'de> for FaultList {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = FaultList;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a fault (`{ fail: EIO }`) or a list of faults")
            }
            fn visit_map<A: MapAccess<'de>>(self, a: A) -> Result<FaultList, A::Error> {
                FaultDecl::deserialize(MapAccessDeserializer::new(a)).map(|f| FaultList(vec![f]))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, a: A) -> Result<FaultList, A::Error> {
                Vec::<FaultDecl>::deserialize(SeqAccessDeserializer::new(a)).map(FaultList)
            }
        }
        d.deserialize_any(V)
    }
}

/// `world.faults:` as declared: point to fault(s), in the order the file writes them, which is
/// the order faults of one specificity are tried in.
#[derive(Clone, Debug, Default)]
pub(crate) struct FaultsDecl(pub(super) Vec<(String, Declared)>);

/// What sits under one point: the faults of a call, when they read as such, and the text a
/// card's point reads its own outcomes from.
#[derive(Clone, Debug)]
pub(crate) struct Declared {
    pub(super) calls: Result<FaultList, String>,
    pub(super) raw: Value,
}

impl FaultsDecl {
    /// Each point and what is written under it.
    pub(crate) fn raw(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.0.iter().map(|(point, d)| (point.as_str(), &d.raw))
    }
}

impl<'de> Deserialize<'de> for FaultsDecl {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = FaultsDecl;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of points to faults (`{ fs.sync_all: { fail: EIO } }`)")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<FaultsDecl, A::Error> {
                let mut v = vec![];
                while let Some((k, raw)) = a.next_entry::<String, Value>()? {
                    let calls = FaultList::deserialize(raw.clone()).map_err(|e| e.to_string());
                    // A point of the world's own cannot be a card's: refused here, at its line.
                    if let Err(e) = &calls
                        && k.split_once('.').is_none_or(|(part, _)| is_part_name(part))
                    {
                        return Err(A::Error::custom(e));
                    }
                    v.push((k, Declared { calls, raw }));
                }
                Ok(FaultsDecl(v))
            }
        }
        d.deserialize_map(V)
    }
}

/// The actions a fault may not take, each with what to write.
pub(super) const LATER_ACTIONS: &[(&str, &str)] = &[("signal", "`fail: EINTR` is a call that a signal broke off, and `kill: true` ends the process there")];

/// The durability points of the files, which `lie:` and `flush:` apply to.
pub(super) const SYNC_ENTRIES: &[&str] = &["fs.sync_all", "fs.sync_data", "os.io_uring.fsync", "os.io_uring.fdatasync", "os.io_uring.nvme_flush"];

/// The durability points `lie:` applies to: the files', and a mapping's.
pub(super) const LIE_ENTRIES: &[&str] = &["fs.sync_all", "fs.sync_data", "os.msync", "os.io_uring.fsync", "os.io_uring.fdatasync", "os.io_uring.nvme_flush"];

/// The entries a `short:` applies to: calls that transfer bytes and may transfer fewer.
pub(super) const SHORT_ENTRIES: &[&str] = &[
    "fs.file.read",
    "fs.file.write",
    "net.recv_fds",
    "net.unix_stream_recv_fds",
    "os.io_uring.read",
    "os.io_uring.write",
    "os.io_uring.read_fixed",
    "os.io_uring.write_fixed",
];

/// Reads an optional duration in the duration grammar (`after: 2s`), for `#[serde(deserialize_with)]`.
fn opt_duration<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Duration>, D::Error> {
    let s: Option<String> = Option::deserialize(d)?;
    s.map(|s| parse(&s).map_err(D::Error::custom)).transpose()
}

/// The kinds of fault that are no call's, each with what to write.
pub(super) const APPLIES: &[(&str, &str)] = &[
    ("latency", "a cable between machines takes it (`world.links:`)"),
    ("reset", "write `fail: ECONNRESET`"),
    ("timeout", "write `fail: ETIMEDOUT`"),
    ("conflict", "it is a database's answer, and cleantest simulates none"),
];

/// The parts no fault reaches, with why: a point there is refused at load.
pub(super) const LATER_PARTS: &[(&str, &str)] = &[
    ("loader", "the loader, whose answers `world.libraries` declares (`absent`, or `{ fails: \"<the loader's text>\" }`),"),
    ("endpoint", "an endpoint, which cleantest does not simulate,"),
    ("store", "a store, which cleantest does not simulate,"),
    ("clock", "the clock, whose calls do not fail,"),
    ("env", "the environment, whose calls do not fail,"),
];
