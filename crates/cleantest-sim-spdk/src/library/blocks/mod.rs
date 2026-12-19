//! The block-device layer: bdevs of memory, of nothing and of drives, made by a configuration.
//!
//! ```text
//!  config     the subsystems' start and stop, and the methods of a configuration
//!  devices    bdevs opened, closed and removed, and the channels to them
//!  requests   reads, writes and flushes, from the submit to the callback
//! ```
//!
//! Nothing here runs by itself: each step is a message to one of SPDK's threads, or part of its
//! poll.

mod config;
mod devices;
mod requests;

use std::collections::{BTreeMap, VecDeque};

use devlib_spdk::abi::{SPDK_RPC_STARTUP, spdk_subsystem_fini_fn};

use super::drives::Context;

pub(super) use config::*;
pub(super) use devices::*;
pub(super) use requests::*;

use config::Load;
use devices::{Bdev, Channel, Desc};
use requests::{Cache, Work};

/// Who goes on once a bdev is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum After {
    Configure,
    Stop,
}

/// What the layer holds in one world.
#[derive(Clone, Debug)]
pub(super) struct Blocks {
    /// Which methods a configuration may run.
    methods: u32,
    /// The subsystems are started.
    up: bool,
    stopping: Option<(spdk_subsystem_fini_fn, Context)>,
    /// How many requests there are in all, and how many of them a thread keeps.
    pool: usize,
    cache: usize,
    /// Whether a drive is sent the flushes it is asked for.
    flushes: bool,
    /// The requests no thread keeps.
    free: usize,
    caches: BTreeMap<usize, Cache>,
    /// In the order they were made.
    bdevs: BTreeMap<usize, Bdev>,
    descs: BTreeMap<usize, Desc>,
    channels: BTreeMap<usize, Channel>,
    work: BTreeMap<usize, Work>,
    load: Option<Load>,
    /// Controllers whose bdev is gone, to be detached.
    detaches: Vec<usize>,
    /// How many bdevs of memory were made without a name.
    unnamed: usize,
}

impl Default for Blocks {
    fn default() -> Self {
        Self {
            methods: SPDK_RPC_STARTUP,
            up: false,
            stopping: None,
            pool: 0xffff,
            cache: 256,
            flushes: false,
            free: 0,
            caches: BTreeMap::new(),
            bdevs: BTreeMap::new(),
            descs: BTreeMap::new(),
            channels: BTreeMap::new(),
            work: BTreeMap::new(),
            load: None,
            detaches: Vec::new(),
            unnamed: 0,
        }
    }
}

impl Blocks {
    /// Whether a thread still has something of the layer's, which its exit waits for.
    pub(super) fn keeps(&self, thread: usize, is_app: bool) -> bool {
        is_app && (self.up || self.load.is_some()) || self.channels.values().any(|c| c.thread == thread)
    }
}

/// Work that ended and is told of in a later poll.
type Ready = VecDeque<(usize, crate::drive::Status)>;
