//! The card: [`Gpu`], an [`Engine`] with no clock and no thread inside.
//!
//! ```text
//!  memory    the allocations, and the buffers bound to them
//!  images    the images, their layouts and who owns them
//!  sync      semaphores and fences, and what is shared of them
//!  commands  what a command buffer records, checked as it is recorded
//!  queues    what a queue was given, and how it gets done
//!  fault     what a scenario arms on the card
//! ```
//!
//! Every object is known by the number the library gave it, which is the program's handle.

mod commands;
mod fault;
mod images;
mod memory;
mod queues;
mod sync;

use core::fmt;
use std::collections::BTreeMap;

use cleantest_sim::{
    device::{Declared, Engine, FaultPoint as _, Outbox, PointRow, Turn, Window},
    provider::KeysError,
};
use serde::Deserialize;

pub use fault::{Allocation, Submission};
pub(crate) use {
    commands::{Barrier, Between, Change, CommandBuffer, ImageRegion, Pool, Recording, Step, Transfer, Whose},
    images::Image,
    memory::{Buffer, Bytes, Memory, Needs},
    queues::{At, Batch, transfers},
    sync::{Binary, Counts, Fence, Payload, Semaphore},
};

use crate::model;
use queues::{Line, Task};

/// The card's own keys in a device entry.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    /// How long a submission takes to reach its queue's head.
    queue: Option<Window>,
    /// How long one piece of a copy takes.
    copy: Option<Window>,
}

/// A logical device.
#[derive(Debug, Default)]
pub(crate) struct Device {
    pub(crate) timelines: bool,
    pub(crate) synchronization2: bool,
    /// Its queues, by family and index.
    pub(crate) queues: BTreeMap<(u32, u32), u64>,
    pub(crate) lost: bool,
}

/// A simulated GPU, as Vulkan drives it.
pub struct Gpu {
    name: String,
    pub(crate) uuid: String,
    queue: Window,
    copy: Window,
    pub(crate) devices: BTreeMap<u64, Device>,
    lines: BTreeMap<u64, Line>,
    /// The bytes its process allocated of each heap.
    used: [u64; 2],
    pub(crate) memories: BTreeMap<u64, Memory>,
    pub(crate) buffers: BTreeMap<u64, Buffer>,
    pub(crate) images: BTreeMap<u64, Image>,
    pub(crate) semaphores: BTreeMap<u64, Semaphore>,
    pub(crate) fences: BTreeMap<u64, Fence>,
    pub(crate) pools: BTreeMap<u64, Pool>,
    pub(crate) commands: BTreeMap<u64, CommandBuffer>,
}

impl fmt::Debug for Gpu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gpu")
            .field("name", &self.name)
            .field("uuid", &self.uuid)
            .field("devices", &self.devices.len())
            .finish_non_exhaustive()
    }
}

/// The card's work.
#[derive(Debug)]
pub struct Work(Task);

/// An object the card has, and what it is called in a message.
pub(crate) trait Held: Sized {
    const WHAT: &'static str;
    fn device(&self) -> u64;
    fn of(gpu: &mut Gpu) -> &mut BTreeMap<u64, Self>;
}

/// Tells the test that the program broke a rule of the specification.
pub(crate) fn misuse(out: &mut Outbox<'_, Gpu>, rule: &str, why: impl fmt::Display) {
    out.fail(format!("{why} (VUID-{rule})"));
}

impl Gpu {
    /// The object of `device` that a handle names. A null one, one that was destroyed, and one of
    /// another device are undefined behaviour in C; here they fail the test.
    pub(crate) fn get<T: Held>(&mut self, device: u64, id: u64, call: &str, out: &mut Outbox<'_, Self>) -> Option<&mut T> {
        let found = T::of(self).get_mut(&id).filter(|o| o.device() == device);
        if found.is_none() {
            out.fail(format!("{call} was given {id:#x}, which is no live {} of its device", T::WHAT));
        }
        found
    }

    pub(crate) fn device(&self, device: u64) -> Option<&Device> {
        self.devices.get(&device)
    }

    /// What `device` still has, for the rule that it has nothing when it is destroyed.
    pub(crate) fn children(&mut self, device: u64) -> Vec<String> {
        fn those<T: Held>(gpu: &mut Gpu, device: u64, into: &mut Vec<String>) {
            let n = T::of(gpu).values().filter(|o| o.device() == device).count();
            if n > 0 {
                into.push(format!("{n} {}", T::WHAT));
            }
        }
        let mut found = Vec::new();
        those::<Memory>(self, device, &mut found);
        those::<Buffer>(self, device, &mut found);
        those::<Image>(self, device, &mut found);
        those::<Semaphore>(self, device, &mut found);
        those::<Fence>(self, device, &mut found);
        those::<Pool>(self, device, &mut found);
        found
    }

    /// Takes in a device, whose queues are made with it.
    pub(crate) fn open(&mut self, id: u64, device: Device) {
        for ((family, _), queue) in &device.queues {
            self.lines.insert(*queue, Line::new(id, *family));
        }
        self.devices.insert(id, device);
    }

    /// Forgets a device and its queues.
    pub(crate) fn close(&mut self, id: u64) {
        self.devices.remove(&id);
        self.lines.retain(|_, l| l.device != id);
    }

    /// Takes `device` away from the program, with all its queues had to do.
    pub(crate) fn lose(&mut self, device: u64) {
        let Some(lost) = self.devices.get_mut(&device) else { return };
        lost.lost = true;
        for line in self.lines.values_mut().filter(|l| l.device == device) {
            line.drop_all();
        }
        self.commands.values_mut().filter(|c| c.device == device).for_each(|c| c.pending = 0);
    }

    /// Loses every device the card has, as when the card itself is gone.
    pub fn lose_all(&mut self) {
        let all: Vec<u64> = self.devices.keys().copied().collect();
        all.into_iter().for_each(|d| self.lose(d));
    }
}

impl Engine for Gpu {
    const KIND: &'static str = "gpu";
    const DRIVERS: &'static [&'static str] = &["nvidia"];
    const EACH_PROCESS: bool = true;
    const POINTS: &'static [PointRow] = &[Submission::ROW, Allocation::ROW];
    type Keys = Keys;
    type Work = Work;

    fn plug(card: &Declared, keys: Keys, _: &mut Outbox<'_, Self>) -> Result<Self, KeysError> {
        let given = [("queue", keys.queue), ("copy", keys.copy)];
        if let Some((key, _)) = given.iter().find(|(_, w)| w.is_some_and(|w| w.is_empty())) {
            return Err(KeysError::new(key, "its most is below its least"));
        }
        Ok(Self {
            name: card.name.clone(),
            uuid: card.gpu.clone().unwrap_or_default(),
            queue: keys.queue.unwrap_or(model::QUEUE),
            copy: keys.copy.unwrap_or(model::COPY),
            devices: BTreeMap::new(),
            lines: BTreeMap::new(),
            used: [0; 2],
            memories: BTreeMap::new(),
            buffers: BTreeMap::new(),
            images: BTreeMap::new(),
            semaphores: BTreeMap::new(),
            fences: BTreeMap::new(),
            pools: BTreeMap::new(),
            commands: BTreeMap::new(),
        })
    }

    /// Every piece of work is handed over by a call, so a look has no register to read.
    fn look(&mut self, _: &Turn<'_>, _: &mut Outbox<'_, Self>) {}

    fn run(&mut self, work: Work, out: &mut Outbox<'_, Self>) {
        match work.0 {
            Task::Step(queue) => self.step(queue, out),
            Task::Woken(queue) => self.woken(queue, out),
            Task::Lose(device) => self.lose(device),
            Task::Signal(file) => file.signal(),
        }
    }
}
