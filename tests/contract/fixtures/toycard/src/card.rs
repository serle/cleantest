//! The card: queues of 64 requests behind a doorbell each, sent to a peer card, each answered by
//! a completion; and a program on the card that answers a word the host writes.
//!
//! ```text
//!  doorbell ── look ──► Land (in order, after `latency`) ──► peer's `got`
//!                          └──► Complete (in order, after `latency`) ──► the queue's completions
//! ```

use core::{ffi::c_void, time::Duration};
use std::{
    collections::{BTreeMap, VecDeque},
    os::fd::OwnedFd,
    sync::atomic::AtomicPtr,
};

use cleantest_sim::{
    device::{Card, Declared, DeviceMemory, Engine, FaultPoint, Outbox, PointRow, Turn, Want, Window, duration},
    provider::{KeysError, LibraryThread},
};
use serde::{Deserialize, Deserializer, de::Error as _};

/// The requests a queue holds.
pub const SLOTS: u64 = 64;
/// The status of a request whose peer never answered.
pub const RETRY_EXCEEDED: u32 = 12;
/// The status of a request behind one that failed.
pub const FLUSHED: u32 = 5;
/// The requests start on the queue memory's second page; the doorbell is its first word.
const RING: usize = 4096;

/// What can happen to a completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cqe {
    /// It never comes.
    Drop,
    /// It comes this much later.
    Delay(Duration),
    /// It says the peer never answered.
    RetryExceeded,
}

impl FaultPoint for Cqe {
    const NAME: &'static str = "cqe";
    const OUTCOMES: &'static [&'static str] = &["drop", "delay", "retry_exceeded"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        if key == "delay" {
            return duration::deserialize(value).map(Self::Delay);
        }
        flag(key, value)?;
        Ok(if key == "drop" { Self::Drop } else { Self::RetryExceeded })
    }
}

/// What can happen to the wire, counted once for each request sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// It goes down, and stays down.
    Down,
}

impl FaultPoint for Link {
    const NAME: &'static str = "link";
    const OUTCOMES: &'static [&'static str] = &["down"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        flag(key, value)?;
        Ok(Self::Down)
    }
}

/// An outcome that carries nothing is written `drop: true`.
fn flag<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<(), D::Error> {
    if bool::deserialize(value)? {
        return Ok(());
    }
    Err(D::Error::custom(format!("write `{key}: true`, or leave the fault out")))
}

/// The card's own keys in a device entry.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    #[serde(default = "usual")]
    latency: Window,
    #[serde(default = "mtu")]
    mtu: u32,
}
const fn usual() -> Window {
    Window::new(Duration::from_micros(1), Duration::from_micros(5))
}
const fn mtu() -> u32 {
    4096
}

/// One request's outcome: the value it sent, and 0 or why it failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Completion {
    /// The value the request sent.
    pub value: u64,
    /// 0, [`RETRY_EXCEEDED`] or [`FLUSHED`].
    pub status: u32,
}

#[derive(Debug)]
struct Queue {
    memory: DeviceMemory,
    /// The doorbell's value the card has read.
    rung: u64,
    peer: Option<Card<ToyNic>>,
    failed: bool,
    events: Option<OwnedFd>,
    done: VecDeque<Completion>,
}

/// The card.
#[derive(Debug)]
pub struct ToyNic {
    name: String,
    latency: Window,
    up: bool,
    queues: BTreeMap<u64, Queue>,
    serving: Option<DeviceMemory>,
    /// Host functions the library's thread has not taken yet.
    due: VecDeque<HostFunction>,
    /// Every value that landed on this card, in the order it did.
    pub got: Vec<u64>,
}

/// A function of the program's the card has the host run, and its argument.
#[derive(Debug)]
pub struct HostFunction {
    function: unsafe extern "C" fn(*mut c_void),
    argument: AtomicPtr<c_void>,
}

impl HostFunction {
    /// Pairs `function` with `argument`.
    #[must_use]
    pub const fn new(function: unsafe extern "C" fn(*mut c_void), argument: *mut c_void) -> Self {
        Self {
            function,
            argument: AtomicPtr::new(argument),
        }
    }
    /// Calls it.
    ///
    /// # Safety
    ///
    /// The function may be called with its argument here and now.
    pub unsafe fn call(self) {
        // SAFETY: by this function's contract.
        unsafe { (self.function)(self.argument.into_inner()) }
    }
}

/// The card's work.
#[derive(Debug)]
pub enum Work {
    /// The card gets to a host function: `thread` is to run it.
    Call {
        /// What it runs.
        function: HostFunction,
        /// The library's thread.
        thread: LibraryThread,
    },
    /// A request reaches the peer.
    Land {
        /// The queue it was posted on.
        queue: u64,
        /// Its value.
        value: u64,
    },
    /// A request's completion is written.
    Complete {
        /// The queue it was posted on.
        queue: u64,
        /// What it says.
        completion: Completion,
    },
    /// The program on the card has seen a new request word.
    Answer,
}

impl ToyNic {
    /// Creates queue `n` over `memory`, its completions also written to `events`.
    pub fn create(&mut self, n: u64, memory: DeviceMemory, events: Option<OwnedFd>) {
        let queue = Queue {
            memory,
            rung: 0,
            peer: None,
            failed: false,
            events,
            done: VecDeque::new(),
        };
        self.queues.insert(n, queue);
    }
    /// Destroys queue `n`; whether there was one.
    pub fn destroy(&mut self, n: u64) -> bool {
        self.queues.remove(&n).is_some()
    }
    /// Makes what queue `n` sends land on `peer`; whether there is a queue `n`.
    pub fn connect(&mut self, n: u64, peer: Card<Self>) -> bool {
        self.queues.get_mut(&n).map(|q| q.peer = Some(peer)).is_some()
    }
    /// Writes `values` on queue `n` and rings its doorbell once; whether there is a queue `n`.
    pub fn post(&mut self, n: u64, values: &[u64]) -> bool {
        let Some(q) = self.queues.get(&n) else { return false };
        let mut tail = q.memory.read_u64(0);
        for v in values {
            q.memory.write_u64(slot(tail), *v);
            tail += 1;
        }
        q.memory.write_u64(0, tail);
        true
    }
    /// Takes queue `n`'s oldest completion.
    pub fn take(&mut self, n: u64) -> Option<Completion> {
        self.queues.get_mut(&n)?.done.pop_front()
    }
    /// Has `thread` run `function` after `delay`.
    pub fn launch(&mut self, function: HostFunction, delay: Duration, thread: LibraryThread, out: &mut Outbox<'_, Self>) {
        out.at(out.now() + delay, Work::Call { function, thread });
    }
    /// Takes the host function that is due first.
    pub fn take_call(&mut self) -> Option<HostFunction> {
        self.due.pop_front()
    }
    /// Runs the program that answers `memory`'s first word in its second.
    pub fn serve(&mut self, memory: DeviceMemory, out: &mut Outbox<'_, Self>) {
        out.when(memory.watch_u64(0, Want::AtLeast(1)), Work::Answer);
        self.serving = Some(memory);
    }

    fn read_bell(&mut self, n: u64, out: &mut Outbox<'_, Self>) {
        let Some(q) = self.queues.get_mut(&n) else { return };
        let rung = q.memory.read_u64(0);
        assert!(rung.saturating_sub(q.rung) <= SLOTS, "queue {n} was rung for more than {SLOTS} requests at once");
        for i in q.rung..rung.max(q.rung) {
            let value = q.memory.read_u64(slot(i));
            out.in_order(("land", n), self.latency, Work::Land { queue: n, value });
        }
        q.rung = q.rung.max(rung);
    }

    fn land(&mut self, n: u64, value: u64, out: &mut Outbox<'_, Self>) {
        assert_ne!(value, u64::MAX, "a request holds the value of an empty slot");
        if out.reach::<Link>() == Some(Link::Down) {
            self.up = false;
            out.file(format!("/sys/class/toy/{}/state", self.name), "1: DOWN");
        }
        let Some(q) = self.queues.get(&n) else { return };
        let status = match q.peer {
            _ if q.failed => FLUSHED,
            Some(_) if !self.up => RETRY_EXCEEDED,
            _ => 0,
        };
        match q.peer {
            Some(peer) if status == 0 && peer != out.me() => out.other(peer, |p, _| p.got.push(value)),
            Some(_) if status == 0 => self.got.push(value),
            _ => {}
        }
        let completion = Completion { value, status };
        out.in_order(("complete", n), self.latency, Work::Complete { queue: n, completion });
    }

    fn complete(&mut self, n: u64, mut done: Completion, out: &mut Outbox<'_, Self>) {
        match out.reach::<Cqe>() {
            Some(Cqe::Drop) => return,
            Some(Cqe::Delay(by)) => return out.again(by, Work::Complete { queue: n, completion: done }),
            Some(Cqe::RetryExceeded) => done.status = RETRY_EXCEEDED,
            None => {}
        }
        // The queue went while its request was on the wire: nobody is left to tell.
        let Some(q) = self.queues.get_mut(&n) else { return };
        if q.failed && done.status == 0 {
            done.status = FLUSHED;
        }
        q.failed |= done.status != 0;
        if let Some(events) = &q.events {
            out.write(events, &1u64.to_ne_bytes());
        }
        q.done.push_back(done);
    }
}

/// Where request `i` is in a queue's memory.
fn slot(i: u64) -> usize {
    RING + usize::try_from(i % SLOTS).unwrap_or(0) * 8
}

impl Engine for ToyNic {
    const KIND: &'static str = "nic";
    const DRIVERS: &'static [&'static str] = &["toy_nic"];
    const POINTS: &'static [PointRow] = &[Cqe::ROW, Link::ROW];
    type Keys = Keys;
    type Work = Work;

    fn plug(card: &Declared, keys: Keys, out: &mut Outbox<'_, Self>) -> Result<Self, KeysError> {
        if keys.latency.is_empty() {
            return Err(KeysError::new("latency", "its most is below its least"));
        }
        out.file(format!("/sys/class/toy/{}/state", card.name), "4: ACTIVE");
        out.file(format!("/sys/class/toy/{}/mtu", card.name), keys.mtu);
        Ok(Self {
            name: card.name.clone(),
            latency: keys.latency,
            up: true,
            queues: BTreeMap::new(),
            serving: None,
            due: VecDeque::new(),
            got: Vec::new(),
        })
    }

    fn look(&mut self, turn: &Turn<'_>, out: &mut Outbox<'_, Self>) {
        match turn {
            Turn::Library(call, _) if call.entry() == "toy.post" => {
                if let Some(n) = call.handle() {
                    self.read_bell(n, out);
                }
            }
            // A doorbell rung by a store alone: read whenever the card is looked at.
            Turn::Library(..) | Turn::Idle => {
                for n in self.queues.keys().copied().collect::<Vec<_>>() {
                    self.read_bell(n, out);
                }
            }
            Turn::WorldEnds => {
                for (n, q) in &self.queues {
                    if q.memory.read_u64(0) != q.rung {
                        out.fail(format_args!("queue {n} was rung, and the program never called or polled after it"));
                    }
                }
            }
            _ => {}
        }
    }

    fn run(&mut self, work: Work, out: &mut Outbox<'_, Self>) {
        match work {
            Work::Call { function, thread } => {
                self.due.push_back(function);
                out.wake(&thread);
            }
            Work::Land { queue, value } => self.land(queue, value, out),
            Work::Complete { queue, completion } => self.complete(queue, completion, out),
            Work::Answer => {
                let Some(memory) = &self.serving else { return };
                let asked = memory.read_u64(0);
                memory.write_u64(8, asked * 2);
                out.when(memory.watch_u64(0, Want::AtLeast(asked + 1)), Work::Answer);
            }
        }
    }
}
