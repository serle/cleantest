//! Streams: what each has queued, and how the work at its head is done.
//!
//! ```text
//!  a call ──push──▶ [ op, op, op ]        one queue a stream, its head alone under way
//!                     │ a word, a copy, a kernel's step     after a time of its own
//!                     │ a wait for a word                   once the word holds
//!                     │ a wait for a semaphore              once it is signalled
//!                     │ a wait for other work               once that has ended
//!                     │ a call of the program's             once the library's thread has made it
//!                     ▼
//!                   ended ──▶ the next one
//! ```
//!
//! Streams go on side by side, in an order the run's seed picks.

use core::{ffi::c_void, time::Duration};
use std::{collections::VecDeque, sync::Arc};

use cleantest_sim::device::{Outbox, Want, Watch, Window};
use devlib_cuda::abi::{CUdeviceptr, CUhostFn, CUresult, CUstreamCallback};
use worldports::Timestamp;

use super::{Gpu, Launch, Work, fault::Callback};
use crate::{
    model::{KERNEL, SILENT, USUAL},
    twin::{Kernel, Step, Twin},
};

/// A place a copy reads or writes.
#[derive(Clone, Debug)]
pub(crate) enum Place {
    Device(CUdeviceptr),
    /// Ordinary host memory, read when the call was made.
    Read(Arc<[u8]>),
    /// Ordinary host memory, which the call waits to have written.
    Host(HostPlace),
}

/// The program's own memory, named by a copy that its call waits for.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HostPlace(*mut u8);

// SAFETY: the call that made it waits until the copy is done, so the memory is the program's
// promise to that call for as long as this is used.
unsafe impl Send for HostPlace {}

impl HostPlace {
    /// # Safety
    ///
    /// `at` is valid for writes of the copy's length until the copy has been made.
    pub(crate) const unsafe fn new(at: *mut u8) -> Self {
        Self(at)
    }
}

/// The program's function and what it is handed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Call {
    pub(crate) function: Function,
    pub(crate) data: *mut c_void,
}

// SAFETY: the library hands the pointer back to the program's function and does nothing else
// with it; the program promised that function may run on another thread.
unsafe impl Send for Call {}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Function {
    /// `cuLaunchHostFunc`: not called once a kernel has crashed.
    Host(CUhostFn),
    /// `cuStreamAddCallback`: called whatever happened, and told.
    Told(CUstreamCallback),
}

/// One call the library's thread is to make.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Due {
    pub(crate) stream: u64,
    pub(crate) call: Call,
    pub(crate) status: CUresult,
    /// Not before this instant.
    pub(crate) from: Timestamp,
}

/// A kernel under way.
#[derive(Clone, Debug)]
pub(crate) struct Run {
    pub(crate) twin: Twin,
    pub(crate) arguments: Vec<Vec<u8>>,
    pub(crate) grid: [u32; 3],
    pub(crate) block: [u32; 3],
    pub(crate) step: u32,
}

/// One piece of a stream's work.
#[derive(Clone, Debug)]
pub(crate) enum Op {
    Kernel(Run),
    Copy {
        to: Place,
        from: Place,
        len: usize,
    },
    Fill {
        at: CUdeviceptr,
        len: usize,
        byte: u8,
    },
    /// Writes a word; `fenced`, after everything the stream's earlier work wrote.
    Write {
        at: CUdeviceptr,
        value: u64,
        wide: bool,
        fenced: bool,
    },
    Wait {
        at: CUdeviceptr,
        want: Want,
        wide: bool,
    },
    /// Waits for the record of an event with this number.
    Event {
        event: u64,
        record: u64,
    },
    Record {
        event: u64,
        record: u64,
    },
    /// Signals an imported semaphore, after everything the stream's earlier work wrote.
    Signal {
        semaphore: u64,
        value: u64,
    },
    /// Waits for an imported semaphore, and takes a binary one's signal.
    Take {
        semaphore: u64,
        value: u64,
    },
    /// Waits until each of these streams has ended this many pieces.
    Join(Vec<(u64, u64)>),
    Call(Call),
}

/// One stream.
#[derive(Debug)]
pub(crate) struct Stream {
    pub(crate) context: u64,
    queue: VecDeque<Op>,
    /// How many pieces it was given, and how many have ended.
    given: u64,
    ended: u64,
    /// Its head is under way.
    busy: bool,
    /// A context's own stream, which the streams made without `NON_BLOCKING` and it wait for.
    pub(crate) default: bool,
    pub(crate) blocks: bool,
    /// Destroyed: it goes when its work has ended.
    destroyed: bool,
}

impl Stream {
    pub(crate) const fn new(context: u64, default: bool, blocks: bool) -> Self {
        Self {
            context,
            queue: VecDeque::new(),
            given: 0,
            ended: 0,
            busy: false,
            default,
            blocks,
            destroyed: false,
        }
    }
    /// The entries it holds: a call of the program's takes none.
    pub(crate) fn entries(&self) -> usize {
        self.queue.iter().filter(|op| !matches!(op, Op::Call(_) | Op::Join(_))).count()
    }
    pub(super) fn work(&self) -> impl Iterator<Item = &Op> {
        self.queue.iter()
    }
    pub(crate) const fn given(&self) -> u64 {
        self.given
    }
    pub(crate) const fn ended(&self) -> u64 {
        self.ended
    }
    pub(crate) fn is_idle(&self) -> bool {
        self.queue.is_empty()
    }
}

/// How an attempt at a stream's head went.
enum Went {
    Ended,
    Crashed(CUresult),
    /// It goes on after a time from this window.
    After(Window),
    /// Once the word holds.
    When(CUdeviceptr, bool, Want),
    /// Once a semaphore may be taken.
    Until(Watch),
    /// Once something else has ended.
    Blocked,
}

impl Gpu {
    /// Gives `stream` one more piece of work.
    pub(crate) fn push(&mut self, stream: u64, op: Op, out: &mut Outbox<'_, Self>) {
        let joins = self.joins(stream);
        let Some(s) = self.streams.get_mut(&stream) else { return };
        for op in joins.into_iter().map(Op::Join).chain([op]) {
            s.given += 1;
            s.queue.push_back(op);
        }
        self.start(stream, out);
    }

    /// The streams whose work the next piece of `stream` comes after: the context's own stream
    /// and those that wait for it come one after the other.
    fn joins(&self, stream: u64) -> Option<Vec<(u64, u64)>> {
        let s = self.streams.get(&stream).filter(|s| s.default || s.blocks)?;
        let its = self.streams.iter().filter(|(id, o)| **id != stream && o.context == s.context && !o.is_idle());
        let its: Vec<_> = its.filter(|(_, o)| if s.default { o.blocks } else { o.default }).map(|(id, o)| (*id, o.given)).collect();
        (!its.is_empty()).then_some(its)
    }

    /// Puts the head of `stream` under way, if nothing of it is.
    fn start(&mut self, stream: u64, out: &mut Outbox<'_, Self>) {
        loop {
            if self.sticky.is_some() || self.crashed == Some(stream) {
                return;
            }
            let Some(s) = self.streams.get_mut(&stream).filter(|s| !s.busy) else { return };
            let Some(head) = s.queue.front() else {
                if s.destroyed {
                    self.streams.remove(&stream);
                }
                return;
            };
            let head = head.clone();
            match self.begin(stream, head, out) {
                Went::Ended => self.end(stream),
                Went::Blocked => return,
                went => return self.go_on(stream, went, out),
            }
        }
    }

    fn go_on(&mut self, stream: u64, went: Went, out: &mut Outbox<'_, Self>) {
        if let Some(s) = self.streams.get_mut(&stream) {
            s.busy = true;
        }
        match went {
            Went::After(window) => {
                out.in_order(("stream", stream), window, Work(super::Task::Do(stream)));
            }
            Went::When(at, wide, want) => match self.memory.watch(at, wide, want) {
                Some(watch) => {
                    out.when(watch, Work(super::Task::Do(stream)));
                }
                // A kernel that spins on memory it cannot reach.
                None => self.crash(stream, CUresult::ILLEGAL_ADDRESS, out),
            },
            Went::Until(watch) => {
                out.when(watch, Work(super::Task::Do(stream)));
            }
            Went::Ended | Went::Crashed(_) | Went::Blocked => {}
        }
    }

    /// What the head needs before it is done.
    fn begin(&mut self, stream: u64, head: Op, out: &mut Outbox<'_, Self>) -> Went {
        match head {
            Op::Kernel(_) => match out.reach::<Launch>() {
                Some(Launch::Crash) => {
                    self.crash(stream, CUresult::ILLEGAL_ADDRESS, out);
                    Went::Blocked
                }
                Some(Launch::Slow(longer)) => Went::After(Window::new(KERNEL.least() + longer, KERNEL.most() + longer)),
                None => Went::After(self.kernel),
            },
            Op::Wait { at, want, wide } => Went::When(at, wide, want),
            Op::Take { semaphore, value } => self.semaphores.get(&semaphore).map_or(Went::Ended, |s| Went::Until(s.word.watch(value))),
            Op::Event { event, record } => {
                // An event destroyed meanwhile holds nobody.
                let ended = self.events.get(&event).is_none_or(|e| e.ended() >= record);
                if ended { Went::Ended } else { Went::Blocked }
            }
            Op::Join(streams) => {
                let behind = |(id, given): &(u64, u64)| self.streams.get(id).is_some_and(|s| s.ended < *given);
                if streams.iter().any(behind) { Went::Blocked } else { Went::Ended }
            }
            Op::Call(call) => {
                let late = match out.reach::<Callback>() {
                    Some(Callback::Late(by)) => by,
                    None => Duration::ZERO,
                };
                self.ask(
                    Due {
                        stream,
                        call,
                        status: CUresult::SUCCESS,
                        from: out.now() + late,
                    },
                    out,
                );
                if let Some(s) = self.streams.get_mut(&stream) {
                    s.busy = true;
                }
                Went::Blocked
            }
            Op::Copy { .. } | Op::Fill { .. } | Op::Write { .. } | Op::Record { .. } | Op::Signal { .. } => Went::After(self.usual),
        }
    }

    /// Asks the library's thread for a call of the program's.
    fn ask(&mut self, due: Due, out: &mut Outbox<'_, Self>) {
        self.calls.push_back(due);
        if let Some(thread) = &self.thread {
            out.wake(thread);
        }
    }

    /// The time the head of `stream` took has passed, or its word holds.
    pub(super) fn perform(&mut self, stream: u64, out: &mut Outbox<'_, Self>) {
        if self.sticky.is_some() {
            return;
        }
        let Some(head) = self.streams.get_mut(&stream).and_then(|s| s.queue.front_mut()) else { return };
        let went = if let Op::Kernel(run) = head {
            let (went, run) = step(&self.memory, run, self.kernel);
            *head = Op::Kernel(run);
            went
        } else {
            let head = head.clone();
            self.effect(head, out)
        };
        match went {
            Went::Ended => {
                self.end(stream);
                self.resume(stream, out);
            }
            Went::Crashed(code) => self.crash(stream, code, out),
            went => self.go_on(stream, went, out),
        }
    }

    fn effect(&mut self, head: Op, out: &mut Outbox<'_, Self>) -> Went {
        let reached = match head {
            Op::Take { semaphore, value } => {
                // Another waiter may have taken a binary one first.
                let held = self.semaphores.get(&semaphore).filter(|s| !s.word.take(value));
                return held.map_or(Went::Ended, |s| Went::Until(s.word.watch(value)));
            }
            Op::Signal { semaphore, value } => {
                self.signal(semaphore, value, out);
                true
            }
            Op::Copy { to, from, len } => self.copy(&to, &from, len),
            Op::Fill { at, len, byte } => {
                self.memory.publish();
                self.memory.write(at, &vec![byte; len])
            }
            Op::Write { at, value, wide, fenced } => {
                if fenced {
                    self.memory.publish();
                }
                self.memory.store_word(at, value, wide)
            }
            Op::Record { event, record } => {
                self.memory.publish();
                if let Some(e) = self.events.get_mut(&event) {
                    e.end(record, out.now());
                }
                true
            }
            Op::Wait { .. } | Op::Kernel(_) | Op::Event { .. } | Op::Join(_) | Op::Call(_) => true,
        };
        // What was there when the call was made is gone: the program freed it under the stream.
        if reached { Went::Ended } else { Went::Crashed(CUresult::ILLEGAL_ADDRESS) }
    }

    fn copy(&self, to: &Place, from: &Place, len: usize) -> bool {
        self.memory.publish();
        let read;
        let bytes: &[u8] = match from {
            Place::Read(bytes) => bytes,
            Place::Device(at) => {
                let mut into = vec![0; len];
                if !self.memory.read(*at, &mut into) {
                    return false;
                }
                read = into;
                &read
            }
            Place::Host(_) => return false,
        };
        match to {
            Place::Device(at) => self.memory.write(*at, bytes),
            Place::Host(HostPlace(at)) => {
                // SAFETY: `HostPlace::new`'s contract: the call that gave it is waiting.
                unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), *at, len) };
                true
            }
            Place::Read(_) => false,
        }
    }

    /// The head of `stream` has ended.
    fn end(&mut self, stream: u64) {
        if let Some(s) = self.streams.get_mut(&stream) {
            s.queue.pop_front();
            s.ended += 1;
            s.busy = false;
        }
    }

    /// Goes on with `stream`, and with every stream that waited for other work to end.
    fn resume(&mut self, stream: u64, out: &mut Outbox<'_, Self>) {
        self.start(stream, out);
        loop {
            let ended: u64 = self.streams.values().map(|s| s.ended).sum();
            let waiting = |s: &Stream| !s.busy && matches!(s.queue.front(), Some(Op::Event { .. } | Op::Join(_)));
            let blocked: Vec<u64> = self.streams.iter().filter(|(_, s)| waiting(s)).map(|(id, _)| *id).collect();
            for stream in blocked {
                self.start(stream, out);
            }
            if self.streams.values().map(|s| s.ended).sum::<u64>() == ended {
                return;
            }
        }
    }

    /// The call the library's thread is to make next; `Err` says when, if not now.
    pub(crate) fn next_call(&mut self, now: Timestamp) -> Option<Result<Due, Timestamp>> {
        let due = *self.calls.front()?;
        if due.from > now {
            return Some(Err(due.from));
        }
        self.calls.pop_front();
        self.calling += 1;
        Some(Ok(due))
    }
    /// The program's function has returned.
    pub(crate) fn called(&mut self, due: &Due, out: &mut Outbox<'_, Self>) {
        self.calling -= 1;
        if self.sticky.is_none() {
            self.end(due.stream);
            self.resume(due.stream, out);
        }
    }

    /// Marks `stream` destroyed: what it was given still ends.
    pub(crate) fn destroy_stream(&mut self, stream: u64, out: &mut Outbox<'_, Self>) {
        if let Some(s) = self.streams.get_mut(&stream) {
            s.destroyed = true;
        }
        self.start(stream, out);
    }

    /// The kernel at the head of `stream` has crashed. Nothing says so yet: the other streams
    /// go on until the driver has noticed.
    fn crash(&mut self, stream: u64, code: CUresult, out: &mut Outbox<'_, Self>) {
        if self.crashed.is_some() {
            return;
        }
        self.crashed = Some(stream);
        out.in_order(("crash", 0), SILENT, Work(super::Task::Tell(code)));
    }

    /// The driver has noticed: CUDA is over for the process. Work still queued is dropped, but
    /// for the callbacks that are told of it.
    pub(super) fn tell(&mut self, code: CUresult, out: &mut Outbox<'_, Self>) {
        self.sticky = Some(code);
        let now = out.now();
        self.calls.retain(|due| matches!(due.call.function, Function::Told(_)));
        let mut told: Vec<Due> = Vec::new();
        for (id, s) in &mut self.streams {
            let asked = s.busy && matches!(s.queue.front(), Some(Op::Call(_)));
            for op in s.queue.drain(..).skip(usize::from(asked)) {
                if let Op::Call(call @ Call { function: Function::Told(_), .. }) = op {
                    told.push(Due {
                        stream: *id,
                        call,
                        status: code,
                        from: now,
                    });
                }
            }
            s.ended = s.given;
        }
        for due in told {
            self.ask(due, out);
        }
    }
}

/// Runs one step of a kernel.
fn step(memory: &super::Memory, run: &Run, window: Window) -> (Went, Run) {
    let mut kernel = Kernel {
        memory,
        arguments: &run.arguments,
        grid: run.grid,
        block: run.block,
        step: run.step,
        crashed: None,
    };
    let went = match run.twin.run(&mut kernel) {
        Ok(Step::Done) => Went::Ended,
        Ok(Step::Again) => Went::After(window),
        Ok(Step::Until(at, want)) => Went::When(at, true, want),
        Err(code) => Went::Crashed(code),
    };
    (went, Run { step: run.step + 1, ..run.clone() })
}

/// The times of a card's work, as a scenario may set them.
pub(super) const fn times() -> (Window, Window) {
    (USUAL, KERNEL)
}
