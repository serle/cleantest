//! The card: [`Gpu`], an [`Engine`] with no clock and no thread inside.
//!
//! ```text
//!  memory   which bytes are at a device address
//!  external what another library exported
//!  streams  each stream's queue, and how its head is done
//!  fault    what a scenario arms on the card
//! ```
//!
//! Every object is known by the number the library gave it, which is the program's handle.

mod external;
mod fault;
mod memory;
mod streams;

use core::fmt;
use std::collections::{BTreeMap, VecDeque};

use cleantest_sim::{
    device::{Declared, DeviceMemory, Engine, FaultPoint as _, Outbox, PointRow, Turn, Window},
    provider::{KeysError, LibraryThread},
};
use devlib_cuda::abi::CUresult;
use serde::Deserialize;
use worldports::Timestamp;

pub(crate) use external::Semaphore;
pub use fault::{Callback, Launch};
pub use memory::Memory;
pub(crate) use memory::{Bytes, Made, No, Range};
pub(crate) use streams::{Call, Due, Function, HostPlace, Op, Place, Run, Stream};

use crate::{
    model::{A1000, Model},
    twin::Twin,
};

/// The card's own keys in a device entry.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    /// Its memory in bytes.
    memory: Option<u64>,
    /// How long a stream takes over a word, a copy or an event.
    latency: Option<Window>,
    /// How long a kernel takes, or one step of it.
    kernel: Option<Window>,
}

/// A context.
#[derive(Debug)]
pub(crate) struct Context {
    /// The stream that is the null handle's.
    pub(crate) stream: u64,
}

/// An event: its last record, and the last that ended.
#[derive(Debug)]
pub(crate) struct Event {
    pub(crate) context: u64,
    timed: bool,
    recorded: u64,
    ended: u64,
    at: Timestamp,
}

impl Event {
    pub(crate) const fn new(context: u64, timed: bool) -> Self {
        Self {
            context,
            timed,
            recorded: 0,
            ended: 0,
            at: Timestamp::ZERO,
        }
    }
    /// Numbers a new record.
    pub(crate) const fn record(&mut self) -> u64 {
        self.recorded += 1;
        self.recorded
    }
    pub(crate) const fn recorded(&self) -> u64 {
        self.recorded
    }
    pub(crate) const fn ended(&self) -> u64 {
        self.ended
    }
    fn end(&mut self, record: u64, now: Timestamp) {
        self.ended = self.ended.max(record);
        self.at = now;
    }
    pub(crate) const fn is_complete(&self) -> bool {
        self.ended == self.recorded
    }
    /// When its record ended: `None` for an event never recorded, or made with no timing.
    pub(crate) const fn time(&self) -> Option<Timestamp> {
        if self.timed && self.recorded > 0 { Some(self.at) } else { None }
    }
}

/// A loaded module: its kernels, with the size of each parameter where the image says it.
#[derive(Debug)]
pub(crate) struct Module {
    pub(crate) context: u64,
    pub(crate) kernels: crate::module::Kernels,
}

/// A simulated GPU.
pub struct Gpu {
    name: String,
    pub(crate) model: &'static Model,
    pub(crate) uuid: String,
    pub(crate) pci: (u32, u32, u32),
    usual: Window,
    kernel: Window,
    twins: BTreeMap<String, Twin>,
    pub(crate) memory: Memory,
    pub(crate) contexts: BTreeMap<u64, Context>,
    /// The primary context, how often it is held, and its flags. A reset ends the context and
    /// leaves the holds: there is none then, until the next hold makes one.
    pub(crate) primary: (Option<u64>, u32),
    pub(crate) primary_flags: u32,
    pub(crate) streams: BTreeMap<u64, Stream>,
    pub(crate) events: BTreeMap<u64, Event>,
    pub(crate) semaphores: BTreeMap<u64, Semaphore>,
    pub(crate) modules: BTreeMap<u64, Module>,
    /// A function's module and name.
    pub(crate) functions: BTreeMap<u64, (u64, String)>,
    /// The library's thread for the program's functions, what it is to call, and how many calls
    /// it is in.
    pub(crate) thread: Option<LibraryThread>,
    calls: VecDeque<Due>,
    calling: u32,
    /// The stream whose kernel crashed.
    crashed: Option<u64>,
    /// What every call answers, once the driver has noticed.
    pub(crate) sticky: Option<CUresult>,
}

impl fmt::Debug for Gpu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gpu")
            .field("name", &self.name)
            .field("uuid", &self.uuid)
            .field("streams", &self.streams.len())
            .field("sticky", &self.sticky)
            .finish_non_exhaustive()
    }
}

/// The card's work.
#[derive(Debug)]
pub struct Work(Task);

#[derive(Debug)]
enum Task {
    /// The head of this stream.
    Do(u64),
    /// The driver notices that a kernel crashed with this code.
    Tell(CUresult),
}

impl Gpu {
    pub(crate) fn learn(&mut self, twin: Twin) {
        self.twins.insert(twin.name.clone(), twin);
    }
    pub(crate) fn twin(&self, name: &str) -> Option<&Twin> {
        self.twins.get(name)
    }
    /// Whether every stream of `context` has ended all it was given, its callbacks included.
    pub(crate) fn is_quiet(&self, context: u64) -> bool {
        self.calls.is_empty() && self.calling == 0 && self.streams.values().all(|s| s.context != context || s.is_idle())
    }
    /// Forgets what `context` had; answers the memory to take from the program, and what it had
    /// open of another library's.
    pub(crate) fn end_context(&mut self, context: u64) -> (Vec<Range>, Vec<DeviceMemory>) {
        self.contexts.remove(&context);
        self.streams.retain(|_, s| s.context != context);
        self.events.retain(|_, e| e.context != context);
        self.semaphores.retain(|_, s| s.context != context);
        self.modules.retain(|_, m| m.context != context);
        let modules = &self.modules;
        self.functions.retain(|_, (m, _)| modules.contains_key(m));
        let open = self.memory.close_all(context);
        (self.memory.release_all(context), open)
    }
}

/// The parts of `0000:f1:00.0`.
pub(crate) fn pci(address: &str) -> Option<(u32, u32, u32)> {
    let mut parts = address.split([':', '.']);
    let mut next = || u32::from_str_radix(parts.next()?, 16).ok();
    Some((next()?, next()?, next()?))
}

impl Engine for Gpu {
    const KIND: &'static str = "gpu";
    const DRIVERS: &'static [&'static str] = &["nvidia"];
    const POINTS: &'static [PointRow] = &[Launch::ROW, Callback::ROW];
    const EACH_PROCESS: bool = true;
    type Keys = Keys;
    type Work = Work;

    fn plug(card: &Declared, keys: Keys, _: &mut Outbox<'_, Self>) -> Result<Self, KeysError> {
        let (usual, kernel) = streams::times();
        let given = [("latency", keys.latency), ("kernel", keys.kernel)];
        if let Some((key, _)) = given.iter().find(|(_, w)| w.is_some_and(|w| w.is_empty())) {
            return Err(KeysError::new(key, "its most is below its least"));
        }
        let address = card.pci.as_deref().unwrap_or("0000:f1:00.0");
        let model = &A1000;
        Ok(Self {
            name: card.name.clone(),
            model,
            uuid: card.gpu.clone().unwrap_or_default(),
            pci: pci(address).ok_or_else(|| KeysError::new("pci", format!("`{address}` is no PCI address")))?,
            usual: keys.latency.unwrap_or(usual),
            kernel: keys.kernel.unwrap_or(kernel),
            twins: BTreeMap::new(),
            memory: Memory::new(keys.memory.unwrap_or(model.memory)),
            contexts: BTreeMap::new(),
            primary: (None, 0),
            primary_flags: 0,
            streams: BTreeMap::new(),
            events: BTreeMap::new(),
            semaphores: BTreeMap::new(),
            modules: BTreeMap::new(),
            functions: BTreeMap::new(),
            thread: None,
            calls: VecDeque::new(),
            calling: 0,
            crashed: None,
            sticky: None,
        })
    }

    /// Every piece of work is handed over by a call, so a look has no register to read.
    fn look(&mut self, _: &Turn<'_>, _: &mut Outbox<'_, Self>) {}

    fn run(&mut self, work: Work, out: &mut Outbox<'_, Self>) {
        match work.0 {
            Task::Do(stream) => self.perform(stream, out),
            Task::Tell(code) => self.tell(code, out),
        }
    }
}
