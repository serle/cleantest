//! The controllers a program attached and their queue pairs: [`Drives`], and the numbers they are
//! known by.

use core::{ffi::c_void, ptr, time::Duration};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

use cleantest_sim::{device::Card, provider::Provider};
use devlib_spdk::abi::{
    spdk_nvme_cmd_cb, spdk_nvme_ctrlr, spdk_nvme_ctrlr_data, spdk_nvme_ns, spdk_nvme_ns_data, spdk_nvme_qp_failure_reason as reason, spdk_nvme_qpair, spdk_nvme_remove_cb, spdk_nvme_timeout_cb,
};
use worldports::Timestamp;

use super::{domains::Within, held};
use crate::drive::{Facts, NvmeDrive, Operation, QueueKey, Status};

/// How far one controller's number is from the next: its namespaces' are between.
const APART: usize = 4096;

/// A pointer of the program's, which is only ever given back to it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Context(pub(super) *mut c_void);

// SAFETY: it is never read through here; whoever calls back with it does so on the thread that
// polls, as the library says it will.
unsafe impl Send for Context {}

/// How a controller is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Transport {
    /// Over the PCI bus: the drive moves the program's bytes by itself.
    Bus,
    /// Over TCP: the polling thread moves them.
    Tcp,
}

/// Which controller it is, and for which host: an attach to the same one is the same controller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    pub(super) transport: Transport,
    /// The PCI address in full, or the target's IP address.
    pub(super) address: String,
    /// The target's port.
    pub(super) service: String,
    pub(super) nqn: String,
    pub(super) host: String,
}

impl Identity {
    /// Whether an attach of `other` is one of this controller: on the bus, whichever host asks.
    pub(super) fn is_at(&self, other: &Self) -> bool {
        self == other || self.transport == Transport::Bus && other.transport == Transport::Bus && self.address == other.address
    }
}

/// Whom to tell of commands that take too long.
#[derive(Clone, Copy, Debug)]
pub(super) struct Timeouts {
    pub(super) after: Duration,
    pub(super) callback: spdk_nvme_timeout_cb,
    pub(super) context: Context,
}

/// An attached controller.
#[derive(Clone)]
pub(super) struct Controller {
    pub(super) identity: Identity,
    pub(super) card: Card<NvmeDrive>,
    /// How many times it was attached and not yet detached.
    pub(super) attached: usize,
    pub(super) data: Arc<spdk_nvme_ctrlr_data>,
    pub(super) namespace: Arc<spdk_nvme_ns_data>,
    pub(super) facts: Facts,
    /// What its options say of its queue pairs: entries, requests, and how many pairs.
    pub(super) entries: u32,
    pub(super) requests: u32,
    pub(super) most_pairs: u16,
    /// The pair numbers the driver holds for given out. A reset over TCP forgets them, though the
    /// pairs stay: a pair made then gets a number the target still has, and is refused.
    pub(super) taken: BTreeSet<u16>,
    pub(super) failed: bool,
    /// Why the admin queue is disconnected.
    pub(super) admin_failure: reason,
    /// A reset is under way, in steps of the program's own.
    pub(super) resetting: bool,
    /// The admin commands the program sent as written, oldest first, and the last one's number.
    pub(super) admin: BTreeMap<u16, Callback>,
    pub(super) last_admin: u16,
    /// It is gone from the bus, and the driver knows.
    pub(super) removed: bool,
    pub(super) timeouts: Option<Timeouts>,
    pub(super) on_removal: Option<(spdk_nvme_remove_cb, Context)>,
}

/// Where a queue pair is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Enabled,
    Disconnected,
}

/// What a command's end is told to.
#[derive(Clone, Copy, Debug)]
pub(super) struct Callback {
    pub(super) function: spdk_nvme_cmd_cb,
    pub(super) context: Context,
}

/// A command as the program gave it, or a part of one that was too long for the drive.
#[derive(Clone, Copy, Debug)]
pub(super) struct Request {
    pub(super) operation: Operation,
    pub(super) lba: u64,
    pub(super) count: u32,
    pub(super) payload: Context,
    /// The memory domain the payload is an address of; none for the host's own.
    pub(super) within: Option<Within>,
    pub(super) end: End,
}

/// Who is told of a command's end.
#[derive(Clone, Copy, Debug)]
pub(super) enum Tells {
    Program(Callback),
    /// The block-device layer, with its own number for the request.
    Blocks(usize),
}

/// Who waits for a request.
#[derive(Clone, Copy, Debug)]
pub(super) enum End {
    Whole(Tells),
    /// The whole it is a part of, by its number.
    Part(u64),
}

/// A command cut into parts: the first failure among them is its own.
#[derive(Clone, Copy, Debug)]
pub(super) struct Whole {
    pub(super) operation: Operation,
    pub(super) left: usize,
    pub(super) status: Status,
    pub(super) tells: Tells,
}

/// A request the drive has.
#[derive(Clone, Copy, Debug)]
pub(super) struct Out {
    pub(super) cid: u16,
    pub(super) request: Request,
    /// When it was handed over, if the program asked for timeouts by then.
    pub(super) since: Option<Timestamp>,
    pub(super) told: bool,
    /// Its buffer is no memory the driver knows: the drive was never given it.
    pub(super) unreachable: bool,
}

/// A queue pair.
#[derive(Clone, Debug)]
pub(super) struct Pair {
    pub(super) controller: usize,
    pub(super) id: u16,
    pub(super) queue: Option<QueueKey>,
    pub(super) stage: Stage,
    pub(super) failure: reason,
    /// Its connection waits for a command that cannot end: no answer is taken from it any more.
    pub(super) deaf: bool,
    /// How many requests the drive may have at once, and how many the pair may hold.
    pub(super) depth: usize,
    pub(super) most: usize,
    /// How many completions one poll answers at the most.
    pub(super) batch: u32,
    /// What the drive has, oldest first.
    pub(super) out: Vec<Out>,
    /// What waits for a place.
    pub(super) waiting: VecDeque<Request>,
    pub(super) wholes: BTreeMap<u64, Whole>,
    pub(super) next_whole: u64,
    /// A reset made its queues anew: what was out is aborted at the next call on the pair.
    pub(super) remade: bool,
    pub(super) polling: bool,
    /// Freed inside its own poll: it goes as the poll ends.
    pub(super) free_after: bool,
}

impl Pair {
    /// How many requests it holds.
    pub(super) fn held(&self) -> usize {
        self.out.len() + self.waiting.len() + self.wholes.len()
    }
    /// The lowest command number that is free.
    pub(super) fn free_cid(&self) -> u16 {
        (0..)
            .find(|cid| self.out.iter().all(|o| o.cid != *cid))
            .expect("invariant: a pair holds fewer requests than there are numbers")
    }
}

/// What the program attached.
#[derive(Clone, Default)]
pub(super) struct Drives {
    pub(super) controllers: BTreeMap<usize, Controller>,
    pub(super) pairs: BTreeMap<usize, Pair>,
    /// Detaches that are not over, each with how many polls it still takes.
    pub(super) detaches: BTreeMap<usize, u64>,
    made: usize,
}

impl Drives {
    /// A number no controller, pair or detach had before: an address nothing is at.
    pub(super) fn number(&mut self) -> usize {
        self.made += 1;
        (0x5bd0 << 32) + self.made * APART
    }
    /// The controllers on the PCI bus.
    pub(super) fn on_the_bus(&self) -> usize {
        self.controllers.values().filter(|c| c.identity.transport == Transport::Bus).count()
    }
}

/// A number as the program is given it. Nothing reads through it.
pub(super) const fn handle<T>(number: usize) -> *mut T {
    ptr::without_provenance_mut(number)
}

/// A controller's namespace, which is its only one.
pub(super) const fn namespace_of(controller: usize) -> *mut spdk_nvme_ns {
    handle(controller + 64)
}

/// Runs `f` on an attached controller: `None` for one that is not, which fails the test.
pub(super) fn controller<R>(e: &Provider<'_>, at: *mut spdk_nvme_ctrlr, f: impl FnOnce(&mut Controller) -> R) -> Option<R> {
    let found = held(e, |l| l.drives.controllers.get_mut(&at.addr()).map(f));
    if found.is_none() {
        e.fail(format!("{at:p} is no controller the program has attached"));
    }
    found
}

/// Runs `f` on the controller of a namespace, and its number.
pub(super) fn namespace<R>(e: &Provider<'_>, ns: *mut spdk_nvme_ns, f: impl FnOnce(usize, &mut Controller) -> R) -> Option<R> {
    let number = ns.addr().wrapping_sub(64);
    let found = held(e, |l| l.drives.controllers.get_mut(&number).map(|c| f(number, c)));
    if found.is_none() {
        e.fail(format!("{ns:p} is no namespace of a controller the program has attached"));
    }
    found
}

/// Runs `f` on a queue pair: `None` for one that was freed, which fails the test.
pub(super) fn pair<R>(e: &Provider<'_>, at: *mut spdk_nvme_qpair, f: impl FnOnce(&mut Pair) -> R) -> Option<R> {
    let found = held(e, |l| l.drives.pairs.get_mut(&at.addr()).map(f));
    if found.is_none() {
        e.fail(format!("{at:p} is no queue pair the program has"));
    }
    found
}
