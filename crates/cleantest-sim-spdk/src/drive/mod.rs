//! The drive: [`NvmeDrive`], an [`Engine`] with no clock and no thread inside: a controller with
//! one namespace, on the machine's PCI bus or behind a target's TCP port.
//!
//! ```text
//!  mod     the controller: what it is, its queues, and a command's way through it
//!  admin   the admin queue, and a reset
//!  media   the namespace's blocks
//!  memory  the program's bytes, as a command names them
//!  fault   what a scenario arms on the drive
//! ```
//!
//! A command takes two steps, at times of their own: its bytes move, then its answer is written.
//! Commands end in any order, as a drive's do.

mod admin;
mod fault;
mod media;
mod memory;

use core::{fmt, mem, time::Duration};
use std::collections::{BTreeMap, VecDeque};

use cleantest_sim::{
    device::{Declared, Engine, FaultPoint as _, Outbox, PointRow, ProcessId, Turn, Window, WorkId},
    provider::KeysError,
};
use serde::Deserialize;
use worldports::Timestamp;

pub use fault::{AdminFault, Io, Reset, Status};
pub(crate) use media::Media;
pub(crate) use memory::{Buffer, Piece};

/// How long the answer follows the bytes.
const ANSWERS: Window = Window::new(Duration::from_nanos(200), Duration::from_micros(2));

/// Where a target that serves the drive listens.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    /// Its IP address.
    pub address: String,
    /// Its TCP port.
    pub port: u16,
    /// The subsystem's name, `nqn.2016-06.io.spdk:one`.
    pub nqn: String,
}

/// The drive's own keys in a device entry.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    /// The target that serves it over TCP. Without one the drive is on the PCI bus, at `pci:`.
    target: Option<Target>,
    /// How many blocks the namespace has.
    #[serde(default = "blocks")]
    blocks: u64,
    /// The size of a block, in bytes.
    #[serde(default = "block_size")]
    block_size: u32,
    /// The serial number, at most 20 letters; one from the drive's name, if it is left out.
    serial: Option<String>,
    /// How long a command takes.
    #[serde(default = "usual")]
    latency: Window,
    /// How many I/O queues the controller gives out.
    #[serde(default = "queues")]
    queues: u16,
    /// The largest transfer of one command, in bytes.
    #[serde(default = "transfer")]
    transfer: u32,
    /// Whether it has a volatile write cache, which a flush empties.
    #[serde(default = "yes")]
    cache: bool,
}

const fn blocks() -> u64 {
    1 << 21
}
const fn block_size() -> u32 {
    512
}
const fn queues() -> u16 {
    128
}
const fn transfer() -> u32 {
    128 << 10
}
const fn yes() -> bool {
    true
}
const fn usual() -> Window {
    Window::new(Duration::from_micros(10), Duration::from_micros(90))
}

/// What the drive says of itself.
#[derive(Clone, Debug)]
pub(crate) struct Facts {
    pub(crate) serial: String,
    pub(crate) model: String,
    pub(crate) vendor: u16,
    pub(crate) queues: u16,
    pub(crate) transfer: u32,
    pub(crate) cache: bool,
    pub(crate) blocks: u64,
    pub(crate) block_size: u32,
}

/// How the drive is reached.
#[derive(Clone, Debug)]
pub(crate) enum Place {
    /// On the machine's PCI bus, at this address; whether the kernel's own driver has it.
    Bus {
        pci: String,
        kernel: bool,
    },
    Target(Target),
}

/// What a command asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    Read,
    Write,
    Flush,
}

/// A command, as the driver hands it over.
#[derive(Clone, Debug)]
pub(crate) struct Command {
    pub(crate) cid: u16,
    pub(crate) operation: Operation,
    pub(crate) lba: u64,
    pub(crate) count: u32,
    pub(crate) buffer: Buffer,
}

/// An admin command that the program sends as written. A queue the drive does not have is `None`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Admin {
    DeleteSubmission(Option<QueueKey>),
    DeleteCompletion(Option<QueueKey>),
    /// Nothing the controller knows.
    Unknown,
}

/// The drive's answer to a command.
#[derive(Debug)]
pub(crate) struct Answer {
    pub(crate) cid: u16,
    pub(crate) status: Status,
    /// What a read found, where the wire brings it.
    pub(crate) bytes: Vec<u8>,
}

/// One pair of queues, from when it is made until it is deleted: a number never given twice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct QueueKey(u64);

/// Commands a queue was given, and the answers nobody has taken yet.
#[derive(Debug, Default)]
struct Queue {
    working: BTreeMap<u16, Vec<WorkId>>,
    answers: VecDeque<Answer>,
    /// Its submission side was deleted: it takes no commands.
    retired: bool,
    /// The process that made it.
    owner: Option<ProcessId>,
}

/// The drive's work.
#[derive(Debug)]
pub struct Work(Step);

/// What a piece of work does.
#[derive(Debug)]
enum Step {
    /// A command's bytes move.
    Move { queue: QueueKey, command: Command },
    /// Its answer is written.
    Answer { queue: QueueKey, answer: Answer },
    /// An admin command is done, or `refused`.
    Admin {
        owner: Option<ProcessId>,
        cid: u16,
        admin: Admin,
        refused: Option<Status>,
    },
    /// Nothing: somebody looks at the time then.
    Look,
}

/// A simulated NVMe controller with one namespace, as SPDK drives it.
pub struct NvmeDrive {
    name: String,
    place: Place,
    facts: Facts,
    latency: Window,
    gone: bool,
    media: Media,
    /// The admin queue of each process that has the controller.
    admin: BTreeMap<Option<ProcessId>, Queue>,
    queues: BTreeMap<QueueKey, Queue>,
    next: u64,
}

impl fmt::Debug for NvmeDrive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NvmeDrive")
            .field("name", &self.name)
            .field("place", &self.place)
            .field("gone", &self.gone)
            .field("queues", &self.queues.len())
            .finish_non_exhaustive()
    }
}

impl NvmeDrive {
    pub(crate) const fn place(&self) -> &Place {
        &self.place
    }
    pub(crate) const fn facts(&self) -> &Facts {
        &self.facts
    }
    /// Whether nothing answers any more.
    pub(crate) const fn is_gone(&self) -> bool {
        self.gone
    }
    /// Takes the drive away, with every command it had not answered: pulled out of its slot, or
    /// its target's machine dead.
    pub fn remove(&mut self, out: &mut Outbox<'_, Self>) {
        self.gone = true;
        for queue in self.admin.values_mut().chain(self.queues.values_mut()) {
            stop(queue, out);
        }
    }
    /// How many I/O queues the programs of the machine have on it.
    #[must_use]
    pub fn queues(&self) -> usize {
        self.queues.len()
    }
    /// The bytes of `count` blocks from `lba` on, as the drive keeps them now.
    ///
    /// # Panics
    ///
    /// For blocks past the namespace's end.
    #[must_use]
    pub fn blocks(&self, lba: u64, count: u32) -> Vec<u8> {
        assert!(self.media.has(lba, count), "{}: blocks {lba} + {count} of {}", self.name, self.media.count());
        self.media.read(lba, count)
    }

    pub(crate) fn make_queue(&mut self, owner: Option<ProcessId>) -> QueueKey {
        let key = QueueKey(self.next);
        self.next += 1;
        self.queues.insert(key, Queue { owner, ..Queue::default() });
        key
    }
    /// Deletes a queue the drive was told of: each command it has is finished or dropped, and its
    /// answers are handed over.
    pub(crate) fn delete_queue(&mut self, key: QueueKey, out: &mut Outbox<'_, Self>) -> VecDeque<Answer> {
        let Some(mut queue) = self.queues.remove(&key) else { return VecDeque::new() };
        for (_, work) in mem::take(&mut queue.working) {
            let finishes = out.draw(0..2) == 0;
            for step in work.into_iter().filter_map(|id| out.cancel(id)) {
                if !finishes {
                    continue;
                }
                match step.0 {
                    Step::Move { command, .. } => {
                        let answer = self.perform(&command);
                        queue.answers.push_back(answer);
                    }
                    Step::Answer { answer, .. } => queue.answers.push_back(answer),
                    Step::Admin { .. } | Step::Look => {}
                }
            }
        }
        queue.answers
    }
    /// Forgets a queue whose connection is closed: what it was sent it still does, and answers
    /// nobody.
    pub(crate) fn forget_queue(&mut self, key: QueueKey) {
        self.queues.remove(&key);
    }

    pub(crate) fn submit(&mut self, key: QueueKey, command: Command, out: &mut Outbox<'_, Self>) {
        let cid = command.cid;
        let fault = out.reach::<Io>();
        if fault == Some(Io::Remove) {
            self.remove(out);
        }
        // A doorbell of a queue that is not there is heard by nobody.
        if self.gone || self.queues.get(&key).is_none_or(|queue| queue.retired) {
            return;
        }
        let stream = ("io", self.next);
        self.next += 1;
        let done = match fault {
            Some(Io::Fail(status)) => Step::Answer {
                queue: key,
                answer: Answer { cid, status, bytes: Vec::new() },
            },
            Some(Io::Delay(by)) => return self.keep(key, cid, out.at(out.now() + by, Work(Step::Move { queue: key, command }))),
            Some(Io::Lose) => {
                self.perform(&command);
                return;
            }
            Some(Io::Remove) | None => Step::Move { queue: key, command },
        };
        let id = out.in_order(stream, self.latency, Work(done));
        self.keep(key, cid, id);
    }
    fn keep(&mut self, key: QueueKey, cid: u16, id: WorkId) {
        if let Some(queue) = self.queues.get_mut(&key) {
            queue.working.entry(cid).or_default().push(id);
        }
    }
    /// Does what a command asks, and answers how it went.
    fn perform(&mut self, command: &Command) -> Answer {
        let mut bytes = Vec::new();
        let status = match command.operation {
            Operation::Flush => Status::DONE,
            _ if !self.media.has(command.lba, command.count) => Status::OUT_OF_RANGE,
            Operation::Read => {
                bytes = command.buffer.fill(self.media.read(command.lba, command.count));
                Status::DONE
            }
            Operation::Write => {
                self.media.write(command.lba, &command.buffer.read());
                Status::DONE
            }
        };
        Answer { cid: command.cid, status, bytes }
    }

    /// Takes the next answer of a queue.
    pub(crate) fn take(&mut self, key: QueueKey) -> Option<Answer> {
        self.queues.get_mut(&key)?.answers.pop_front()
    }
    /// Has the world stop at `time`, where a driver would look at its clock.
    pub(crate) fn look_at(time: Timestamp, out: &mut Outbox<'_, Self>) {
        out.at(time, Work(Step::Look));
    }
}

/// Takes back all a queue's work and answers.
fn stop(queue: &mut Queue, out: &mut Outbox<'_, NvmeDrive>) {
    for id in mem::take(&mut queue.working).into_values().flatten() {
        out.cancel(id);
    }
    queue.answers.clear();
}

impl Engine for NvmeDrive {
    const KIND: &'static str = "nvme";
    const POINTS: &'static [PointRow] = &[Io::ROW, AdminFault::ROW, Reset::ROW];
    type Keys = Keys;
    type Work = Work;

    fn plug(card: &Declared, keys: Keys, _: &mut Outbox<'_, Self>) -> Result<Self, KeysError> {
        let wrong = |key: &str, why: &str| Err(KeysError::new(key, why));
        if keys.latency.is_empty() {
            return wrong("latency", "its most is below its least");
        }
        if !matches!(keys.block_size, 512 | 4096) {
            return wrong("block_size", "a block is 512 or 4096 bytes");
        }
        if keys.blocks == 0 {
            return wrong("blocks", "a namespace has at least one");
        }
        if !keys.transfer.is_power_of_two() || keys.transfer < 4096 {
            return wrong("transfer", "a power of two, at least 4096");
        }
        if keys.queues == 0 {
            return wrong("queues", "a controller gives out at least one");
        }
        let place = match (keys.target, card.pci.clone()) {
            (Some(target), None) => Place::Target(target),
            (None, Some(pci)) => Place::Bus {
                pci,
                kernel: card.driver.as_deref() == Some("nvme"),
            },
            (Some(_), Some(_)) => return wrong("target", "a drive is behind a target or on the PCI bus, not both: leave out `pci` or `target`"),
            (None, None) => return wrong("pci", "SPDK finds a drive by its address: write `pci: 0000:01:00.0`, or a `target:`"),
        };
        let serial = keys.serial.unwrap_or_else(|| card.name.to_uppercase());
        if serial.len() > 20 || !serial.is_ascii() {
            return wrong("serial", "at most 20 plain letters");
        }
        let model = card.model.clone().unwrap_or_else(|| "cleantest simulated drive".to_owned());
        let block = usize::try_from(keys.block_size).expect("invariant: 512 or 4096");
        Ok(Self {
            name: card.name.clone(),
            place,
            facts: Facts {
                serial,
                model,
                vendor: card.pci_id.map_or(0, |id| id.vendor),
                queues: keys.queues,
                transfer: keys.transfer,
                cache: keys.cache,
                blocks: keys.blocks,
                block_size: keys.block_size,
            },
            latency: keys.latency,
            gone: false,
            media: Media::new(block, keys.blocks),
            admin: BTreeMap::new(),
            queues: BTreeMap::new(),
            next: 0,
        })
    }

    /// Every command is handed over by a call, so a look has no register to read.
    fn look(&mut self, turn: &Turn<'_>, out: &mut Outbox<'_, Self>) {
        if let Turn::ProcessEnds(process) = turn {
            self.drop_queues(Some(*process), out);
        }
    }

    fn run(&mut self, work: Work, out: &mut Outbox<'_, Self>) {
        match work.0 {
            Step::Move { queue, command } => {
                let answer = self.perform(&command);
                let (stream, cid) = (("answer", self.next), answer.cid);
                self.next += 1;
                if self.queues.contains_key(&queue) {
                    let id = out.in_order(stream, ANSWERS, Work(Step::Answer { queue, answer }));
                    self.keep(queue, cid, id);
                }
            }
            Step::Answer { queue, answer } => {
                if let Some(queue) = self.queues.get_mut(&queue) {
                    queue.working.remove(&answer.cid);
                    queue.answers.push_back(answer);
                }
            }
            Step::Admin { owner, cid, admin, refused } => self.run_admin(owner, cid, (admin, refused), out),
            Step::Look => {}
        }
    }
}
