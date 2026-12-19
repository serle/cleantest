//! The simulated ring's operations and completions, and the push: a `RingOp` checked whole,
//! then taken into the submission queue with its claims retired into the books.

use core::{net::SocketAddr, sync::atomic::Ordering, time::Duration};
use std::{format, io, panic::Location, string::String, vec::Vec};

use worldports::{
    FixedSlice, HandBackError, Interest, NvmeCompletion, NvmeNamespace, OpKind, PolledRefusal, Readiness, RecvMeta, RingIssuer, RingOp, RwFlags, SendFlags, SendMeta, Shutdown, SyncKind, Timestamp,
    Token,
};

use super::{
    book::{Refusal, refused},
    core::{Made, RingCore},
    time::Class,
};

/// Who a completion is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Owner {
    /// The program, with its token.
    Program(Token),
    /// The ring's own cancel of a fixed file it is closing.
    Close,
    /// The release of a registered range's entry: `(index, generation)`.
    Release(u32, u32),
}

/// What an operation does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Work {
    Nop,
    /// A read into the op's slot, at an offset or the file's cursor.
    Read {
        at: Option<u64>,
        flags: RwFlags,
    },
    /// A write of the op's slot.
    Write {
        at: Option<u64>,
        flags: RwFlags,
    },
    /// A read into `len` bytes at `addr`, a registered range's.
    ReadFixed {
        at: u64,
        addr: usize,
        len: usize,
        flags: RwFlags,
    },
    /// A write of `len` bytes at `addr`.
    WriteFixed {
        at: u64,
        addr: usize,
        len: usize,
        flags: RwFlags,
    },
    Fsync {
        data: bool,
    },
    SyncRange,
    Poll {
        interest: Interest,
    },
    /// A receive into a slot of pool `group`, its completion lending what came beside the bytes
    /// when `meta`.
    Recv {
        group: u16,
        meta: bool,
    },
    /// A receive into the area of zero-copy receive queue `queue`.
    RecvZc {
        queue: u32,
    },
    /// A send of the op's slot, with what goes beside its bytes.
    Send {
        meta: Option<SendMeta>,
    },
    /// An accept into the table's accept range.
    Accept,
    Connect {
        to: SocketAddr,
    },
    Shutdown {
        how: Shutdown,
    },
    Timeout {
        deadline: Timestamp,
    },
    /// A wait on the word at address `word`; `changed` when it held another value at the push.
    FutexWait {
        word: usize,
        changed: bool,
    },
    /// A wake of at most `n` waiters of the word at address `word`.
    FutexWake {
        word: usize,
        n: u32,
    },
    Cancel {
        target: Token,
    },
    /// Cancels every operation naming fixed file `index`.
    CancelFile {
        index: u32,
    },
    /// An NVMe read of the op's slot's `len` bytes from block `slba`.
    NvmeRead {
        slba: u64,
        len: usize,
    },
    /// An NVMe write of the op's slot's `len` bytes at block `slba`.
    NvmeWrite {
        slba: u64,
        len: usize,
    },
    NvmeFlush,
}

impl Op {
    /// Whether it runs only once something else is ready. A connect does when another machine is to
    /// answer it, as its first look finds.
    pub(crate) const fn waits(&self) -> bool {
        self.work.waits() || (matches!(self.work, Work::Connect { .. }) && self.looked.is_some())
    }
}

impl Work {
    /// Whether the operation runs only once something else is ready, however late that is.
    pub(crate) const fn waits(&self) -> bool {
        matches!(
            self,
            Self::Poll { .. } | Self::Recv { .. } | Self::RecvZc { .. } | Self::Send { .. } | Self::Accept | Self::FutexWait { .. }
        )
    }

    /// The opcode's name: the call `os.io_uring.<name>`.
    pub(crate) const fn opcode(&self) -> &'static str {
        match self {
            Self::Nop => "nop",
            Self::Read { .. } => "read",
            Self::Write { .. } => "write",
            Self::ReadFixed { .. } => "read_fixed",
            Self::WriteFixed { .. } => "write_fixed",
            Self::Fsync { data: false } => "fsync",
            Self::Fsync { data: true } => "fdatasync",
            Self::SyncRange => "sync_file_range",
            Self::Poll { .. } => "poll",
            Self::Recv { meta: false, .. } => "recv",
            Self::Recv { meta: true, .. } => "recvmsg",
            Self::RecvZc { .. } => "recv_zc",
            Self::Send { meta: None } => "send",
            Self::Send { meta: Some(_) } => "sendmsg",
            Self::Accept => "accept",
            Self::Connect { .. } => "connect",
            Self::Shutdown { .. } => "shutdown",
            Self::Timeout { .. } => "timeout",
            Self::FutexWait { .. } => "futex_wait",
            Self::FutexWake { .. } => "futex_wake",
            Self::Cancel { .. } => "async_cancel",
            Self::CancelFile { .. } => "async_cancel",
            Self::NvmeRead { .. } => "nvme_read",
            Self::NvmeWrite { .. } => "nvme_write",
            Self::NvmeFlush => "nvme_flush",
        }
    }

    pub(crate) const fn class(&self) -> Class {
        match self {
            Self::Nop | Self::Timeout { .. } | Self::FutexWait { .. } | Self::FutexWake { .. } | Self::Cancel { .. } | Self::CancelFile { .. } => Class::Nop,
            Self::Read { .. } | Self::Write { .. } | Self::ReadFixed { .. } | Self::WriteFixed { .. } | Self::SyncRange => Class::File,
            Self::Fsync { .. } => Class::Sync,
            Self::Poll { .. } | Self::Recv { .. } | Self::RecvZc { .. } | Self::Send { .. } | Self::Accept | Self::Connect { .. } | Self::Shutdown { .. } => Class::Socket,
            Self::NvmeRead { .. } | Self::NvmeWrite { .. } | Self::NvmeFlush => Class::Nvme,
        }
    }
}

/// Where an operation stands in a chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    /// Not in a chain, or a chain's first.
    Free,
    /// A later operation of chain `0`, submitted at its predecessor's completion.
    After(u64),
}

/// One operation, pushed or in flight.
#[derive(Debug)]
pub(crate) struct Op {
    pub(crate) owner: Owner,
    pub(crate) work: Work,
    pub(crate) class: Class,
    /// The fixed-file entry it names.
    pub(crate) file: Option<u32>,
    /// The slot it holds.
    pub(crate) slot: Option<u32>,
    /// The registered range's entry and slice it uses.
    pub(crate) fixed: Option<(u32, FixedSlice)>,
    pub(crate) multishot: bool,
    /// The chain it is in, `0` for none.
    pub(crate) chain: u64,
    pub(crate) link: Link,
    /// Submitted: its execution instant and latency are drawn.
    pub(crate) armed: bool,
    pub(crate) exec_at: Timestamp,
    pub(crate) latency: Duration,
    /// When a waiting operation last found nothing ready.
    pub(crate) looked: Option<Timestamp>,
    /// What a multishot poll last posted.
    pub(crate) seen: Option<Readiness>,
    /// An NVMe flush's: the crash model's records of the writes completed when it was
    /// submitted, which it makes durable.
    pub(crate) covered: Vec<u64>,
    pub(crate) seq: u64,
}

/// How an operation ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Bytes(usize),
    Errno(i32),
    /// A timeout that fired.
    TimedOut,
}

impl Answer {
    pub(crate) fn of(r: io::Result<usize>) -> Self {
        match r {
            Ok(n) => Self::Bytes(n),
            Err(e) => Self::Errno(e.raw_os_error().unwrap_or(libc::EIO)),
        }
    }
    pub(crate) fn to_result(self) -> io::Result<usize> {
        match self {
            Self::Bytes(n) => Ok(n),
            Self::Errno(e) => Err(io::Error::from_raw_os_error(e)),
            Self::TimedOut => Err(io::Error::from(io::ErrorKind::TimedOut)),
        }
    }
}

/// One completion, due at its instant.
#[derive(Debug)]
pub(crate) struct Done {
    pub(crate) owner: Owner,
    pub(crate) answer: Answer,
    pub(crate) due: Timestamp,
    pub(crate) seq: u64,
    /// The slot it lends: a read's or a receive's bytes, or a write's slot back.
    pub(crate) slot: Option<u32>,
    /// Whether `bytes()` shows the slot's bytes (a read, a receive).
    pub(crate) shows: bool,
    /// The fixed-file entry its operation named, unnamed at the reap of its last completion.
    pub(crate) file: Option<u32>,
    /// The registered range's entry and slice, handed back once.
    pub(crate) fixed: Option<(u32, FixedSlice)>,
    pub(crate) more: bool,
    pub(crate) no_buffers: bool,
    pub(crate) readiness: Option<Readiness>,
    pub(crate) nvme: Option<NvmeCompletion>,
    /// What arrived beside a `recvmsg`'s bytes.
    pub(crate) meta: Option<RecvMeta>,
    /// The entry an accept filled and its generation, until the program takes it.
    pub(crate) accepted: Option<(u32, u32)>,
    /// A zero-copy receive's piece: its queue, its offset in the area and its length, until taken.
    pub(crate) zcrx: Option<(u32, u64, u32)>,
}

impl Done {
    /// A completion of `op`, due at `due`, answering `answer`, with no slot.
    pub(crate) fn of(op: &Op, answer: Answer, due: Timestamp, seq: u64) -> Self {
        Self {
            owner: op.owner,
            answer,
            due,
            seq,
            slot: None,
            shows: false,
            file: None,
            fixed: None,
            more: false,
            no_buffers: false,
            readiness: None,
            nvme: None,
            meta: None,
            accepted: None,
            zcrx: None,
        }
    }
}

/// An operation checked, its claims read but not yet taken.
struct Plan {
    work: Work,
    file: Option<u32>,
    slot: Option<u32>,
    fixed: Option<(u32, FixedSlice)>,
    multishot: bool,
}

/// The most blocks one NVMe read or write moves.
const MAX_BLOCKS: usize = 65_536;

/// What a send has beside its bytes: `meta`, with the destination `to` if it names one.
fn beside(to: Option<SocketAddr>, meta: Option<SendMeta>) -> Option<SendMeta> {
    if to.is_none() && meta.is_none() {
        return None;
    }
    let meta = meta.unwrap_or_default();
    Some(SendMeta { to: to.or(meta.to), ..meta })
}

/// Whether a polled ring runs `kind`.
const fn runs_polled<I: RingIssuer>(kind: &OpKind<'_, I>) -> bool {
    matches!(
        kind,
        OpKind::Nop
            | OpKind::Read { .. }
            | OpKind::Write { .. }
            | OpKind::ReadFixed { .. }
            | OpKind::WriteFixed { .. }
            | OpKind::NvmeRead { .. }
            | OpKind::NvmeWrite { .. }
            | OpKind::NvmeFlush { .. }
            | OpKind::NvmeRaw { .. }
    )
}

impl RingCore {
    /// Reads `kind`'s claims and checks them, taking nothing.
    #[track_caller]
    fn plan<I: RingIssuer>(&self, kind: &OpKind<'_, I>) -> io::Result<Plan> {
        if self.made == Made::Polled && !runs_polled(kind) {
            return Err(PolledRefusal::Operation.into());
        }
        let file = |f| -> io::Result<u32> {
            let (i, generation, _) = self.identity.read_fixed_file(f)?;
            self.books.check_file(i, generation).map_err(refused)?;
            Ok(i)
        };
        let slot = |s| -> io::Result<u32> {
            let (i, generation) = self.identity.read_slot(s)?;
            self.books.check_lent(i, generation).map_err(refused)?;
            Ok(i)
        };
        let fixed = |s: &FixedSlice| -> io::Result<(u32, FixedSlice, usize, usize)> {
            let (i, generation, offset, len) = self.identity.read_fixed_slice(s)?;
            let (addr, range) = self.books.check_buffer(i, generation).map_err(refused)?;
            if offset.saturating_add(len as usize) > range {
                return Err(refused(Refusal::PastEnd));
            }
            Ok((i, *s, addr + offset, len as usize))
        };
        let plain = |work, file| Plan {
            work,
            file,
            slot: None,
            fixed: None,
            multishot: false,
        };
        Ok(match kind {
            OpKind::Nop => plain(Work::Nop, None),
            OpKind::Read { file: f, offset, slot: s, flags, .. } => Plan {
                work: Work::Read { at: *offset, flags: *flags },
                file: Some(file(f)?),
                slot: Some(slot(s)?),
                fixed: None,
                multishot: false,
            },
            OpKind::Write { file: f, offset, slot: s, flags, .. } => Plan {
                work: Work::Write { at: *offset, flags: *flags },
                file: Some(file(f)?),
                slot: Some(slot(s)?),
                fixed: None,
                multishot: false,
            },
            OpKind::ReadFixed { file: f, offset, slice, flags, .. } => {
                let f = file(f)?;
                let (i, s, addr, len) = fixed(slice)?;
                Plan {
                    work: Work::ReadFixed {
                        at: *offset,
                        addr,
                        len,
                        flags: *flags,
                    },
                    file: Some(f),
                    slot: None,
                    fixed: Some((i, s)),
                    multishot: false,
                }
            }
            OpKind::WriteFixed { file: f, offset, slice, flags, .. } => {
                let f = file(f)?;
                let (i, s, addr, len) = fixed(slice)?;
                Plan {
                    work: Work::WriteFixed {
                        at: *offset,
                        addr,
                        len,
                        flags: *flags,
                    },
                    file: Some(f),
                    slot: None,
                    fixed: Some((i, s)),
                    multishot: false,
                }
            }
            OpKind::Fsync { file: f, kind, .. } => plain(Work::Fsync { data: *kind == SyncKind::Data }, Some(file(f)?)),
            OpKind::SyncFileRange { file: f, .. } => plain(Work::SyncRange, Some(file(f)?)),
            OpKind::Poll { file: f, interest, multishot, .. } => Plan {
                multishot: *multishot,
                ..plain(Work::Poll { interest: *interest }, Some(file(f)?))
            },
            OpKind::Recv { file: f, group, .. } | OpKind::RecvMsg { file: f, group, .. } => {
                let g = self.identity.read_group(*group)?;
                if usize::from(g) >= self.books.pools.len() {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "no such receive pool"));
                }
                Plan {
                    multishot: matches!(kind, OpKind::Recv { multishot: true, .. }),
                    ..plain(
                        Work::Recv {
                            group: g,
                            meta: matches!(kind, OpKind::RecvMsg { .. }),
                        },
                        Some(file(f)?),
                    )
                }
            }
            OpKind::Send { file: f, slot: s, to, meta, .. } => {
                if meta.is_some_and(|m| m.flags.contains(SendFlags::ZEROCOPY)) {
                    // As production: the ring's zero-copy send is an operation of its own.
                    return Err(io::Error::new(io::ErrorKind::Unsupported, "a zero-copy send on a ring"));
                }
                Plan {
                    slot: Some(slot(s)?),
                    ..plain(Work::Send { meta: beside(*to, *meta) }, Some(file(f)?))
                }
            }
            OpKind::Accept { file: f, multishot, .. } => Plan {
                multishot: *multishot,
                ..plain(Work::Accept, Some(file(f)?))
            },
            OpKind::Connect { file: f, addr, .. } => plain(Work::Connect { to: *addr }, Some(file(f)?)),
            OpKind::Shutdown { file: f, how, .. } => plain(Work::Shutdown { how: *how }, Some(file(f)?)),
            OpKind::Timeout { deadline, .. } => plain(Work::Timeout { deadline: *deadline }, None),
            OpKind::FutexWait { word, expected, .. } => plain(
                Work::FutexWait {
                    word: word.as_ptr().addr(),
                    changed: word.load(Ordering::Acquire) != *expected,
                },
                None,
            ),
            OpKind::FutexWake { word, n, .. } => plain(Work::FutexWake { word: word.as_ptr().addr(), n: *n }, None),
            OpKind::Cancel { target, .. } => plain(Work::Cancel { target: *target }, None),
            OpKind::NvmeRead { .. } | OpKind::NvmeWrite { .. } | OpKind::NvmeFlush { .. } | OpKind::NvmeRaw { .. } if !self.big => {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "an NVMe operation needs a ring with `big_entries`"));
            }
            OpKind::NvmeRead {
                file: f, namespace, slba, slot: s, ..
            }
            | OpKind::NvmeWrite {
                file: f, namespace, slba, slot: s, ..
            } => {
                let f = file(f)?;
                self.nvme_entry(f, namespace)?;
                if namespace.metadata_size() != 0 {
                    return Err(io::Error::new(io::ErrorKind::Unsupported, "an NVMe read or write on a namespace formatted with metadata"));
                }
                let i = slot(s)?;
                let len = self.books.slots[i as usize].len;
                let lba = namespace.lba_size() as usize;
                if len == 0 || !len.is_multiple_of(lba) || len / lba > MAX_BLOCKS {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "an NVMe transfer is 1 to 65,536 whole blocks"));
                }
                let work = if matches!(kind, OpKind::NvmeRead { .. }) {
                    Work::NvmeRead { slba: *slba, len }
                } else {
                    Work::NvmeWrite { slba: *slba, len }
                };
                Plan {
                    work,
                    file: Some(f),
                    slot: Some(i),
                    fixed: None,
                    multishot: false,
                }
            }
            OpKind::NvmeFlush { file: f, namespace, .. } => {
                let f = file(f)?;
                self.nvme_entry(f, namespace)?;
                plain(Work::NvmeFlush, Some(f))
            }
            OpKind::CancelFixedFile { file: f, .. } => {
                let (i, generation, _) = self.identity.read_fixed_file(f)?;
                self.books.check_file(i, generation).map_err(refused)?;
                plain(Work::CancelFile { index: i }, None)
            }
            OpKind::RecvZc { file: f, queue, .. } => {
                let f = file(f)?;
                Plan {
                    multishot: true,
                    ..plain(Work::RecvZc { queue: self.zcrx_queue(queue)? }, Some(f))
                }
            }
            other => return Err(self.unserved(other)),
        })
    }

    /// Records the decline of an opcode the world does not run, and answers `Unsupported`.
    #[track_caller]
    fn unserved<I: RingIssuer>(&self, kind: &OpKind<'_, I>) -> io::Error {
        let name = match kind {
            OpKind::NvmeRaw { .. } => "uring_cmd",
            _ => "unknown",
        };
        if let Some(process) = self.world.upgrade() {
            let why = match name {
                "uring_cmd" => "a raw NVMe command is the device's own: the simulated namespace runs the typed read, write and flush",
                _ => "the simulated ring does not know this opcode",
            };
            let _ = process.journal.decline("os", format!("io_uring.{name}"), why.into(), Location::caller());
        }
        io::Error::new(io::ErrorKind::Unsupported, format!("the simulated ring does not run `{name}`"))
    }

    /// Checks that fixed-file entry `i` is the generic device of the namespace `ns` names.
    fn nvme_entry(&self, i: u32, ns: &NvmeNamespace) -> io::Result<()> {
        match self.books.files[i as usize].nvme {
            Some(d) if d.names(ns) => Ok(()),
            _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "the namespace is another device's than the fixed file's")),
        }
    }

    /// Whether the queues have room for `n` more operations.
    fn room(&self, n: usize) -> io::Result<()> {
        if self.sq.len() + n > self.entries as usize || self.outstanding() + n > self.cq_cap() {
            return Err(io::Error::new(io::ErrorKind::ResourceBusy, "the submission queue is full, or the completion queue has no room"));
        }
        Ok(())
    }

    /// Takes a checked operation into the submission queue: its slot to the kernel, its entry
    /// and range named.
    fn take<I: RingIssuer>(&mut self, op: RingOp<'_, I>, plan: Plan, chain: u64, link: Link) {
        let (kind, token) = op.into_parts();
        if let Some(i) = plan.slot {
            let s = match kind {
                OpKind::Read { slot, .. } | OpKind::Write { slot, .. } | OpKind::Send { slot, .. } | OpKind::NvmeRead { slot, .. } | OpKind::NvmeWrite { slot, .. } => slot,
                _ => unreachable!("a plan holds a slot only for an operation that carries one"),
            };
            let _ = self.identity.retire_slot(s);
            self.books.slots[i as usize].place = super::book::Place::Kernel;
        } else {
            drop(kind);
        }
        if let Some(f) = plan.file {
            self.books.files[f as usize].naming += 1;
        }
        if let Some((b, _)) = plan.fixed {
            self.books.buffers[b as usize].fixed_out += 1;
        }
        let seq = self.next_seq();
        if let Work::FutexWait { word, changed: false } = plan.work {
            self.futex_waits(seq, word);
        }
        self.sq.push_back(Op {
            owner: Owner::Program(token),
            class: plan.work.class(),
            work: plan.work,
            file: plan.file,
            slot: plan.slot,
            fixed: plan.fixed,
            multishot: plan.multishot,
            chain,
            link,
            armed: false,
            exec_at: Timestamp::ZERO,
            latency: Duration::ZERO,
            looked: None,
            seen: None,
            covered: Vec::new(),
            seq,
        });
    }

    /// `ring_push`.
    #[track_caller]
    #[expect(clippy::result_large_err, reason = "the contract's own shape: a refusal hands the operation back whole")]
    pub(crate) fn push<'f, I: RingIssuer>(&mut self, op: RingOp<'f, I>) -> Result<(), HandBackError<RingOp<'f, I>>> {
        let checked = self.live().and_then(|()| self.room(1)).and_then(|()| self.plan(op.kind()));
        match checked {
            Ok(plan) => {
                self.take(op, plan, 0, Link::Free);
                self.pushed();
                Ok(())
            }
            Err(error) => Err(HandBackError { error, value: op }),
        }
    }

    /// `ring_push_chain`: all or none.
    #[track_caller]
    pub(crate) fn push_chain<'f, I: RingIssuer, const N: usize>(&mut self, ops: [RingOp<'f, I>; N]) -> Result<(), HandBackError<[RingOp<'f, I>; N]>> {
        let checked = (|| {
            self.live()?;
            if N > self.entries as usize {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "a chain longer than the submission queue"));
            }
            self.room(N)?;
            let mut plans = Vec::with_capacity(N);
            for op in &ops {
                let plan = self.plan(op.kind())?;
                if op.multishot() {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "a multishot operation in a chain"));
                }
                if let Some(s) = plan.slot
                    && plans.iter().any(|p: &Plan| p.slot == Some(s))
                {
                    return Err(refused(Refusal::RepeatedSlot));
                }
                plans.push(plan);
            }
            Ok(plans)
        })();
        let plans = match checked {
            Ok(plans) => plans,
            Err(error) => return Err(HandBackError { error, value: ops }),
        };
        self.chains += 1;
        let chain = self.chains;
        for (k, (op, plan)) in ops.into_iter().zip(plans).enumerate() {
            self.take(op, plan, chain, if k == 0 { Link::Free } else { Link::After(chain) });
        }
        self.pushed();
        Ok(())
    }

    /// The journal's words for an operation's answer.
    pub(crate) fn shown(answer: Answer) -> String {
        match answer {
            Answer::Bytes(n) => format!("{n}"),
            Answer::Errno(e) => crate::shm::errno_name(&io::Error::from_raw_os_error(e)),
            Answer::TimedOut => "ETIME".into(),
        }
    }
}
