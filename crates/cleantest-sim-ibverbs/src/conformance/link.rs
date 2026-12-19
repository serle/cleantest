//! Two connected queue pairs, one a side: [`Link`], and each side's [`End`].

use core::ptr;
use core::time::Duration;
use std::io;
use std::os::fd::{AsFd as _, BorrowedFd};

use cleantest_conformance::Stop;
use devlib::lease::{Leases, SubmitError};
use devlib_ibverbs::abi::{self, ibv_access_flags, ibv_qp_state, ibv_wc_status, ibv_wr_opcode};
use devlib_ibverbs::{AsyncEvent, CardBuffer, CompChannel, Completion, Completions, ConnectSpec, Cq, CqSpec, Pd, Qp, QpSpec};
use worldports::{Clock, World};

use crate::conformance::memory::{Lent, Memory};
use crate::conformance::tables::{Device, Library};

/// No step takes longer than this, a dead peer's retries apart.
pub(crate) const PATIENCE: Duration = Duration::from_secs(5);
/// How long nothing must happen for a case to say that nothing does.
pub(crate) const QUIET: Duration = Duration::from_millis(200);
/// How many requests each queue of a pair is made for.
pub(crate) const DEPTH: u32 = 16;
/// How many requests a side may have out: both queues' worth.
const OUT: usize = 64;

/// Stops the case as failed where `holds` is false.
pub(crate) fn require(holds: bool, why: impl FnOnce() -> String) -> Result<(), Stop> {
    if holds { Ok(()) } else { Err(Stop::Failed(why())) }
}

/// One side of the rig: its device, open, with its functions and its address.
pub(crate) struct Side<W: World> {
    pub(crate) name: String,
    pub(crate) pd: Pd<W>,
    pub(crate) ops: Device<W>,
    pub(crate) gid_index: u8,
    pub(crate) gid: [u8; 16],
}

/// How a case wants its two pairs.
#[derive(Clone, Copy)]
pub(crate) struct LinkSpec {
    /// What the peer may do through each pair.
    pub(crate) pair_access: ibv_access_flags,
    /// What each side's memory is registered for.
    pub(crate) memory_access: ibv_access_flags,
    pub(crate) timeout: u8,
    pub(crate) retry_cnt: u8,
    pub(crate) rnr_retry: u8,
    /// How many completions each side's queue is asked to hold.
    pub(crate) cqe: u32,
}

impl Default for LinkSpec {
    fn default() -> Self {
        let remote = ibv_access_flags::REMOTE_WRITE | ibv_access_flags::REMOTE_READ;
        let connect = ConnectSpec::default();
        Self {
            pair_access: remote,
            memory_access: ibv_access_flags::LOCAL_WRITE | remote,
            timeout: connect.timeout,
            retry_cnt: connect.retry_cnt,
            rnr_retry: connect.rnr_retry,
            cqe: 64,
        }
    }
}

/// One side's queue pair, its completions and its memory.
pub(crate) struct End<'s, W: World> {
    pub(crate) side: &'s Side<W>,
    /// `None` once the case destroyed it.
    qp: Option<Qp<W>>,
    pub(crate) done: Completions<W, Lent, OUT>,
    pub(crate) channel: CompChannel<W>,
    /// Last: no pair or request names it by the time it goes.
    pub(crate) memory: Memory<W>,
}

/// Two pairs connected to each other.
pub(crate) struct Link<'s, W: World> {
    pub(crate) a: End<'s, W>,
    pub(crate) b: End<'s, W>,
}

impl<'s, W: World> Link<'s, W> {
    /// Makes a pair on each side and connects the two.
    pub(crate) fn connect(verbs: &Library<W>, [a, b]: [&'s Side<W>; 2], spec: LinkSpec) -> Result<Self, Stop> {
        let link = Self {
            a: End::new(verbs, a, spec)?,
            b: End::new(verbs, b, spec)?,
        };
        link.a.connect(verbs, &link.b, spec)?;
        link.b.connect(verbs, &link.a, spec)?;
        // What an earlier case left on the devices' files is not this one's.
        while link.a.event(verbs)?.is_some() || link.b.event(verbs)?.is_some() {}
        Ok(link)
    }
}

impl<'s, W: World> End<'s, W> {
    fn new(verbs: &Library<W>, side: &'s Side<W>, spec: LinkSpec) -> Result<Self, Stop> {
        let made = |what: &str, e: &io::Error| Stop::Failed(format!("{}: {what} was not made: {e}", side.name));
        let device = side.pd.device();
        let channel = CompChannel::new(verbs, device).map_err(|e| made("a channel", e.error()))?;
        let cq = CqSpec {
            device,
            cqe: spec.cqe,
            channel: Some(&channel),
            comp_vector: 0,
            cq_context: ptr::null_mut(),
        };
        let cq = Cq::new(verbs, cq).map_err(|e| made("a completion queue", e.error()))?;
        // SAFETY: no pair names the queue yet, and every request on it goes through this value,
        // but for `fill`'s, which ask for no completion.
        let done = unsafe { Completions::new(cq, Leases::new()) };
        let qp = QpSpec {
            pd: &side.pd,
            send_cq: done.cq(),
            recv_cq: done.cq(),
            srq: None,
            cap: abi::ibv_qp_cap {
                max_send_wr: DEPTH,
                max_recv_wr: DEPTH,
                max_send_sge: 1,
                max_recv_sge: 1,
                max_inline_data: 0,
            },
            qp_type: abi::ibv_qp_type::RC,
            sq_sig_all: false,
            qp_context: ptr::null_mut(),
        };
        let qp = Qp::new(verbs, qp).map_err(|e| made("a queue pair", e.error()))?;
        let memory = Memory::register(verbs, &side.pd, spec.memory_access)?;
        Ok(Self {
            side,
            qp: Some(qp),
            done,
            channel,
            memory,
        })
    }

    fn connect(&self, verbs: &Library<W>, peer: &Self, spec: LinkSpec) -> Result<(), Stop> {
        let psn = |qp: &Qp<W>| 0x100 + qp.qp_num() % 0x100;
        let spec = ConnectSpec {
            gid_index: self.side.gid_index,
            access: spec.pair_access,
            peer_qp_num: peer.qp().qp_num(),
            peer_psn: psn(peer.qp()),
            peer_gid: peer.side.gid,
            psn: psn(self.qp()),
            timeout: spec.timeout,
            retry_cnt: spec.retry_cnt,
            rnr_retry: spec.rnr_retry,
            ..ConnectSpec::default()
        };
        self.qp()
            .connect(verbs, &spec)
            .map_err(|e| Stop::Environment(format!("{} does not connect to {}: {e}: {}", self.side.name, peer.side.name, e.error())))
    }

    /// The pair, which the case has not destroyed.
    pub(crate) fn qp(&self) -> &Qp<W> {
        self.qp.as_ref().expect("the case destroyed no pair it uses")
    }

    /// Destroys the pair: its peer is dead from here. Answers how many requests that ended.
    pub(crate) fn destroy(&mut self) -> Result<u32, Stop> {
        let qp = self.qp.take().expect("a pair is destroyed once");
        self.done.destroy(qp).map_err(|e| Stop::Failed(format!("{}: the pair did not go: {}", self.side.name, e.error())))
    }

    fn world(&self) -> &W {
        self.side.ops.world()
    }

    fn posted(&self, what: &str, answer: Result<(), SubmitError<Lent>>) -> Result<(), Stop> {
        answer.map_err(|e| Stop::Failed(format!("{}: {what} was not posted: {e}", self.side.name)))
    }

    /// Posts a receive into `lent`.
    pub(crate) fn recv(&self, lent: Lent) -> Result<(), Stop> {
        // SAFETY: the functions are this device's.
        let answer = unsafe { self.done.recv(&self.side.ops, self.qp(), lent) };
        self.posted("a receive", answer)
    }

    /// Posts a receive with no memory.
    pub(crate) fn recv_nothing(&self) -> Result<(), Stop> {
        // SAFETY: the functions are this device's.
        let answer = unsafe { self.done.recv_credit(&self.side.ops, self.qp(), Lent::NOTHING) };
        self.posted("a receive with no memory", answer)
    }

    /// Posts a send of `lent`'s bytes.
    pub(crate) fn send(&self, lent: Lent) -> Result<(), Stop> {
        // SAFETY: the functions are this device's.
        let answer = unsafe { self.done.send(&self.side.ops, self.qp(), lent) };
        self.posted("a send", answer)
    }

    /// Posts `opcode` with `lent`'s bytes, to or from `remote` under `rkey`, with `word` as
    /// its immediate word or the key it invalidates.
    pub(crate) fn remote(&self, opcode: ibv_wr_opcode, lent: Lent, (remote_addr, rkey): (u64, u32), word: u32) -> Result<(), Stop> {
        let mut sge = CardBuffer::sge(&lent);
        let mut wr = abi::ibv_send_wr {
            sg_list: &raw mut sge,
            num_sge: i32::from(lent.len != 0),
            opcode,
            imm_data: word,
            ..Default::default()
        };
        wr.wr.rdma = abi::ibv_send_wr_rdma { remote_addr, rkey };
        // SAFETY: the functions are this device's; the one piece is `lent`'s own registered
        // range, and `sge` lives through the call.
        let answer = unsafe { self.done.post_send(&self.side.ops, self.qp(), &mut wr, lent) };
        self.posted("a request", answer)
    }

    /// The next completion, waited for at most `within`; `None` where none came.
    pub(crate) fn completion(&self, within: Duration) -> Result<Option<(Lent, Completion)>, Stop> {
        let w = self.world();
        let deadline = w.clock().now() + within;
        let found = w.spin_poll_by(deadline, || {
            // SAFETY: the functions are this device's.
            match unsafe { self.done.poll(&self.side.ops) } {
                Ok(_) => self.done.next().map(Ok),
                Err(code) => Some(Err(code)),
            }
        });
        found.transpose().map_err(|code| Stop::Failed(format!("{}: the queue was not polled: {code}", self.side.name)))
    }

    /// The next completion, which must come, whatever its status.
    pub(crate) fn completed(&self, what: &str) -> Result<(Lent, Completion), Stop> {
        self.completion(PATIENCE)?.ok_or_else(|| Stop::Failed(format!("{}: no completion of {what}", self.side.name)))
    }

    /// The next completion, which must come and have `status`.
    pub(crate) fn expect(&self, what: &str, status: ibv_wc_status) -> Result<(Lent, Completion), Stop> {
        let (lent, record) = self.completed(what)?;
        require(record.wc.status == status, || {
            format!("{}: {what} ended {:?} (vendor {:#x}), not {status:?}", self.side.name, record.wc.status, record.wc.vendor_err)
        })?;
        Ok((lent, record))
    }

    /// That no completion comes.
    pub(crate) fn expect_none(&self, what: &str) -> Result<(), Stop> {
        match self.completion(QUIET)? {
            None => Ok(()),
            Some((_, record)) => Err(Stop::Failed(format!("{}: {what}, yet a completion came: {record:?}", self.side.name))),
        }
    }

    /// The pair's state, as the library answers it.
    pub(crate) fn state(&self, verbs: &Library<W>) -> Result<ibv_qp_state, Stop> {
        let mut now = abi::ibv_qp_attr::default();
        let mut with = abi::ibv_qp_init_attr::default();
        let which = abi::ibv_qp_attr_mask::STATE.bits().cast_signed();
        // SAFETY: the pair is live and both structures are valid for the write.
        let code = unsafe { verbs.ibv_query_qp(self.qp().as_ptr(), &raw mut now, which, &raw mut with) };
        require(code == 0, || format!("{}: ibv_query_qp answered {code}", self.side.name))?;
        Ok(now.qp_state)
    }

    /// The device's next asynchronous event, where one waits.
    pub(crate) fn event(&self, verbs: &Library<W>) -> Result<Option<AsyncEvent>, Stop> {
        self.side
            .pd
            .device()
            .next_async_event(verbs)
            .map_err(|e| Stop::Failed(format!("{}: the events were not read: {e}", self.side.name)))
    }

    /// The device's next asynchronous event, waited for at most `within`.
    pub(crate) fn event_by(&self, verbs: &Library<W>, within: Duration) -> Result<Option<AsyncEvent>, Stop> {
        let w = self.world();
        w.spin_poll_by(w.clock().now() + within, || self.event(verbs).transpose()).transpose()
    }

    /// The file of this side's completion channel.
    pub(crate) fn channel_fd(&self) -> BorrowedFd<'_> {
        self.channel.as_fd()
    }

    /// Lets `by` pass.
    pub(crate) fn pause(&self, by: Duration) {
        self.world().clock().sleep_by(self.now() + by);
    }

    /// Now, on the suite's clock.
    pub(crate) fn now(&self) -> worldports::Timestamp {
        self.world().clock().now()
    }
}

impl<W: World> Drop for End<'_, W> {
    /// Destroys the pair through its ledger, so that a case that stopped with requests out
    /// leaves nothing behind for the next.
    fn drop(&mut self) {
        if let Some(qp) = self.qp.take() {
            // A pair the library keeps stays open with its queue: the case's end says why.
            let _kept = self.done.destroy(qp);
        }
    }
}
