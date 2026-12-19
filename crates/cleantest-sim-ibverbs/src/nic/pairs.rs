//! A queue pair as the card keeps it: its state, the requests and receives posted to it, and
//! the calls of the library on it.

use core::{ffi::c_void, mem, time::Duration};
use std::collections::VecDeque;

use cleantest_sim::{
    device::{Card, Outbox},
    fabric::LinkAddress,
};
use devlib_ibverbs::abi::{
    ibv_access_flags, ibv_cq, ibv_pd, ibv_qp, ibv_qp_attr, ibv_qp_attr_mask as Mask, ibv_qp_cap, ibv_qp_init_attr, ibv_qp_state as State, ibv_qp_type, ibv_wc, ibv_wc_opcode, ibv_wc_status,
    ibv_wr_opcode,
};
use worldports::Timestamp;

use super::{
    Errno, RdmaNic, address_of,
    asks::{Asking, End},
    driven::{DrivenSends, Piece},
    queues::Done,
    serves::Serving,
    wire::{Chunk, Place},
};
use crate::{
    model::{MAX_PIECES, MAX_REQUESTS},
    object::Object,
};

/// A posted receive.
#[derive(Clone, Debug)]
pub(crate) struct Receive {
    pub(crate) wr_id: u64,
    pub(crate) pieces: Vec<Piece>,
}

/// A posted send request, copied whole at the post.
#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub(crate) wr_id: u64,
    pub(crate) pieces: Vec<Piece>,
    /// The bytes, where the program asked for them to be taken at the post.
    pub(crate) inline: Option<Vec<u8>>,
    pub(crate) signalled: bool,
    pub(crate) solicited: bool,
    pub(crate) verb: Verb,
    /// Its first block in the send queue, as the card counts them: given as it is queued.
    pub(crate) block: u16,
    /// How many blocks it takes there.
    pub(crate) blocks: u32,
}

/// What a request does.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Verb {
    Send {
        word: Word,
    },
    Write {
        addr: u64,
        key: u32,
        word: Option<u32>,
    },
    Read {
        addr: u64,
        key: u32,
    },
    Swap {
        addr: u64,
        key: u32,
        compare: u64,
        swap: u64,
    },
    Add {
        addr: u64,
        key: u32,
        add: u64,
    },
    Bind {
        window: usize,
        region: usize,
        key: u32,
        range: (u64, u64),
        access: ibv_access_flags,
    },
    Invalidate {
        key: u32,
    },
}

/// The word a send carries beside its bytes.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Word {
    None,
    Immediate(u32),
    /// A key of the peer's, taken away as the message lands.
    Invalidates(u32),
}

impl Verb {
    pub(super) const fn completes_as(self) -> ibv_wc_opcode {
        match self {
            Self::Send { .. } => ibv_wc_opcode::SEND,
            Self::Write { .. } => ibv_wc_opcode::RDMA_WRITE,
            Self::Read { .. } => ibv_wc_opcode::RDMA_READ,
            Self::Swap { .. } => ibv_wc_opcode::COMP_SWAP,
            Self::Add { .. } => ibv_wc_opcode::FETCH_ADD,
            Self::Bind { .. } => ibv_wc_opcode::BIND_MW,
            Self::Invalidate { .. } => ibv_wc_opcode::LOCAL_INV,
        }
    }
    /// Whether the answer brings bytes back into the request's own pieces.
    pub(super) const fn brings_back(self) -> bool {
        matches!(self, Self::Read { .. } | Self::Swap { .. } | Self::Add { .. })
    }
}

/// The pair at the other end.
#[derive(Clone, Copy, Debug)]
pub(super) struct Remote {
    /// Its card's address, and this card's that it is sent from.
    pub(super) address: LinkAddress,
    pub(super) from: LinkAddress,
    pub(super) pair: u32,
}

/// A change of a pair's attributes: the structure, and which of it counts.
pub(crate) struct Moved {
    pub(crate) attr: ibv_qp_attr,
    pub(crate) mask: u32,
}

/// A request on its way.
#[derive(Debug)]
pub(super) struct Sent {
    pub(super) seq: u64,
    pub(super) request: Request,
    /// When the card has read it from the queue.
    pub(super) ready: Timestamp,
    /// Some of it has left the port.
    pub(super) left: bool,
    /// How it ended, until those before it have.
    pub(super) end: Option<End>,
    /// Its end is on its way to the completion queue.
    pub(super) settled: bool,
    /// How many of the bytes it asked for came, and whether that is all.
    pub(super) got: u64,
    pub(super) answered: bool,
    /// Of those, a few that stay in the card until it completes, or the ones on their way into
    /// memory.
    pub(super) held: Vec<u8>,
    pub(super) chunks: Vec<Chunk>,
}

impl Sent {
    /// The first byte that is missing: of what it asks for, or of it at the peer.
    pub(super) const fn missing(&self) -> Place {
        Place { seq: self.seq, offset: self.got }
    }
    /// Ends it once everything it asked for is here.
    pub(super) fn close(&mut self) {
        if self.answered && self.chunks.is_empty() && self.end.is_none() {
            self.end = Some(End::Done {
                brought: self.got,
                held: mem::take(&mut self.held),
            });
        }
    }
}

/// A reliable connection's queue pair.
pub(super) struct Pair {
    object: Object<ibv_qp>,
    pub(super) context: usize,
    pub(super) domain: usize,
    pub(super) send_cq: usize,
    pub(super) recv_cq: usize,
    pub(super) shared: Option<usize>,
    pub(super) cap: ibv_qp_cap,
    pub(super) signal_all: bool,
    /// How many blocks the send queue has, how many were posted to it, and how many receives
    /// to the other.
    pub(super) blocks: u32,
    pub(super) posted: u32,
    pub(super) received: u32,
    /// The program writes the send queue itself.
    pub(super) driven: Option<Box<dyn DrivenSends>>,
    pub(super) attr: ibv_qp_attr,
    pub(super) peer: Option<Remote>,
    pub(super) sends: VecDeque<Sent>,
    pub(super) receives: VecDeque<Receive>,
    next_seq: u64,
    /// How often the pair was reset: work given in an earlier life is nobody's.
    pub(super) life: u32,
    pub(super) ask: Asking,
    pub(super) serve: Serving,
    /// Places of the send and the receive queue taken, until the program polls.
    sends_used: u32,
    receives_used: u32,
    /// Ended requests that asked for no completion, whose places the next completion frees.
    pub(super) untold: u32,
    /// The library does not know the pair is in error, so a send goes to a card that answers
    /// nothing.
    pub(super) unaware: bool,
}

impl Pair {
    pub(super) const fn state(&self) -> State {
        self.attr.qp_state
    }
    pub(super) fn access(&self) -> u32 {
        self.attr.qp_access_flags
    }
    pub(super) fn at(&self) -> usize {
        self.object.at()
    }
    /// Gives back the places a polled completion frees.
    pub(super) const fn retire(&mut self, sends: u32, receive: bool) {
        self.sends_used = self.sends_used.saturating_sub(sends);
        if receive {
            self.receives_used = self.receives_used.saturating_sub(1);
        }
    }
    /// Writes the state the library knows into the program's structure.
    fn tell(&self) {
        // SAFETY: the structure is live, and the library writes the field under this lock.
        unsafe { (*self.object.as_ptr()).state = self.attr.qp_state };
    }
}

/// What each move needs given, beside the state.
const TO_INIT: u32 = Mask::PKEY_INDEX.bits() | Mask::PORT.bits() | Mask::ACCESS_FLAGS.bits();
const TO_RTR: u32 = Mask::AV.bits() | Mask::PATH_MTU.bits() | Mask::DEST_QPN.bits() | Mask::RQ_PSN.bits() | Mask::MAX_DEST_RD_ATOMIC.bits() | Mask::MIN_RNR_TIMER.bits();
const TO_RTS: u32 = Mask::TIMEOUT.bits() | Mask::RETRY_CNT.bits() | Mask::RNR_RETRY.bits() | Mask::SQ_PSN.bits() | Mask::MAX_QP_RD_ATOMIC.bits();

impl RdmaNic {
    fn pair(&mut self, at: usize) -> Result<(u32, &mut Pair), Errno> {
        self.pairs.iter_mut().find(|(_, p)| p.at() == at).map(|(n, p)| (*n, p)).ok_or(libc::EINVAL)
    }

    /// Makes a pair, and answers the sizes it was given. Only reliable connections:
    /// `EOPNOTSUPP` for another type.
    ///
    /// Pairs are numbered across `cards`, the machine's, so no two have one number.
    pub(crate) fn create_pair(&mut self, pd: *mut ibv_pd, init: &ibv_qp_init_attr, cards: &[Card<Self>], out: &mut Outbox<'_, Self>) -> Result<(*mut ibv_qp, ibv_qp_cap), Errno> {
        let number = self.new_pair(cards, out);
        self.alive()?;
        if init.qp_type != ibv_qp_type::RC {
            return Err(libc::EOPNOTSUPP);
        }
        let wanted = init.cap;
        let fits = wanted.max_send_wr <= MAX_REQUESTS
            && wanted.max_recv_wr <= MAX_REQUESTS
            && wanted.max_send_sge <= MAX_PIECES
            && wanted.max_recv_sge <= MAX_PIECES
            && wanted.max_inline_data <= self.model.max_inline;
        let known = |cq: *mut ibv_cq| self.completions.contains_key(&cq.addr());
        let shared = (!init.srq.is_null()).then(|| init.srq.addr());
        if !fits || !known(init.send_cq) || !known(init.recv_cq) || shared.is_some_and(|s| !self.shared.contains_key(&s)) {
            return Err(libc::EINVAL);
        }
        let wanted = ibv_qp_cap {
            max_recv_wr: if shared.is_some() { 0 } else { wanted.max_recv_wr },
            ..wanted
        };
        let (cap, blocks) = self.model.sizes_for(&wanted);
        self.domain(pd.addr())?.users += 1;
        for cq in [init.send_cq, init.recv_cq] {
            if let Some(q) = self.completions.get_mut(&cq.addr()) {
                q.users += 1;
            }
        }
        if let Some(s) = shared.and_then(|s| self.shared.get_mut(&s)) {
            s.users += 1;
        }
        // SAFETY: the card owns the domain's structure, which is live.
        let context = unsafe { (*pd).context };
        let object = Object::new(ibv_qp {
            context,
            qp_context: init.qp_context,
            pd,
            send_cq: init.send_cq,
            recv_cq: init.recv_cq,
            srq: shared.map_or(core::ptr::null_mut(), |s| self.shared_ptr(s)),
            handle: self.handle(),
            qp_num: number,
            state: State::RESET,
            qp_type: init.qp_type,
            ..Default::default()
        });
        let at = object.as_ptr();
        let pair = Pair {
            object,
            context: context.addr(),
            domain: pd.addr(),
            send_cq: init.send_cq.addr(),
            recv_cq: init.recv_cq.addr(),
            shared,
            cap,
            signal_all: init.sq_sig_all != 0,
            blocks,
            posted: 0,
            received: 0,
            driven: None,
            attr: ibv_qp_attr { cap, ..Default::default() },
            peer: None,
            sends: VecDeque::new(),
            receives: VecDeque::new(),
            next_seq: 0,
            life: 0,
            ask: Asking::default(),
            serve: Serving::default(),
            sends_used: 0,
            receives_used: 0,
            untold: 0,
            unaware: false,
        };
        self.pairs.insert(number, pair);
        Ok((at, cap))
    }

    /// Destroys a pair, with its completions in both queues. How many waiting events went with
    /// it.
    pub(crate) fn destroy_pair(&mut self, at: usize) -> Result<u32, Errno> {
        let (number, _) = self.pair(at)?;
        let Some(gone) = self.pairs.remove(&number) else { return Err(libc::EINVAL) };
        self.clean(gone.send_cq, number);
        self.clean(gone.recv_cq, number);
        if let Some(s) = gone.shared.and_then(|s| self.shared.get_mut(&s)) {
            s.users -= 1;
        }
        // A window serves the pair it was bound through, and no other.
        self.unbind(number);
        self.domain(gone.domain)?.users -= 1;
        Ok(self.forget(gone.context, at))
    }

    /// Moves a pair to a state, or changes what it was given.
    pub(crate) fn modify_pair(&mut self, at: usize, moved: &Moved, out: &mut Outbox<'_, Self>) -> Result<(), Errno> {
        let from_gid = self.gid(moved.attr.ah_attr.grh.sgid_index.into());
        let end = self.end;
        let (number, pair) = self.pair(at)?;
        let given = |bits: u32| moved.mask & bits == bits;
        let from = pair.state();
        let to = if given(Mask::STATE.bits()) { moved.attr.qp_state } else { from };
        if given(Mask::CUR_STATE.bits()) && moved.attr.cur_qp_state != from {
            return Err(libc::EINVAL);
        }
        let may = match (from, to) {
            (_, State::RESET | State::ERR) => true,
            (State::RESET | State::INIT, State::INIT) => from == State::INIT || given(TO_INIT),
            (State::INIT, State::RTR) => given(TO_RTR),
            (State::RTR, State::RTS) => given(TO_RTS),
            (State::RTS, State::RTS) => true,
            _ => false,
        };
        let path = &moved.attr.ah_attr;
        let bad_path = given(Mask::AV.bits()) && (path.is_global == 0 || from_gid.is_none());
        let bad_port = (given(Mask::PORT.bits()) && moved.attr.port_num != 1) || (given(Mask::PKEY_INDEX.bits()) && moved.attr.pkey_index != 0);
        if !may || bad_path || bad_port {
            return Err(libc::EINVAL);
        }
        // SAFETY: every bit pattern is 16 bytes.
        let address = address_of(&unsafe { path.grh.dgid.raw });
        if given(Mask::AV.bits()) && !out.reaches(end, &address) {
            // No host has the address, so it did not resolve.
            return Err(libc::ETIMEDOUT);
        }
        take_given(&mut pair.attr, moved);
        if let (true, Some((from, _))) = (given(Mask::DEST_QPN.bits() | Mask::AV.bits()), from_gid) {
            pair.peer = Some(Remote {
                address,
                from: address_of(&from),
                pair: moved.attr.dest_qp_num,
            });
        }
        pair.attr.qp_state = to;
        match to {
            State::ERR if from != State::ERR => self.flush(number, out),
            State::RESET => self.reset(number, out),
            _ => {}
        }
        let (_, pair) = self.pair(at)?;
        pair.unaware = false;
        pair.tell();
        Ok(())
    }

    /// Takes everything posted back, with no completion.
    fn reset(&mut self, number: u32, out: &mut Outbox<'_, Self>) {
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        pair.stop(out);
        pair.life += 1;
        (pair.serve, pair.next_seq, pair.peer) = (Serving::default(), 0, None);
        pair.sends.clear();
        pair.receives.clear();
        (pair.sends_used, pair.receives_used, pair.untold) = (0, 0, 0);
        (pair.posted, pair.received) = (0, 0);
        if let Some(half) = pair.driven.as_mut() {
            half.reset();
        }
        for queue in [pair.send_cq, pair.recv_cq] {
            if let Some(q) = self.completions.get_mut(&queue) {
                q.drop_of(number);
            }
        }
    }

    /// What a pair is now and was made with; the library learns its state by this.
    pub(crate) fn query_pair(&mut self, at: usize) -> Result<(ibv_qp_attr, ibv_qp_init_attr), Errno> {
        let (_, pair) = self.pair(at)?;
        // A send the card took in silence is in front of every later one.
        if pair.sends.is_empty() {
            pair.unaware = false;
        }
        pair.tell();
        // SAFETY: the structure is live.
        let made = unsafe { &*pair.object.as_ptr() };
        let about: *mut c_void = made.qp_context;
        let init = ibv_qp_init_attr {
            qp_context: about,
            send_cq: made.send_cq,
            recv_cq: made.recv_cq,
            srq: made.srq,
            cap: pair.cap,
            qp_type: made.qp_type,
            sq_sig_all: i32::from(pair.signal_all),
        };
        let mut attr = pair.attr;
        attr.cur_qp_state = attr.qp_state;
        Ok((attr, init))
    }

    /// Posts a receive.
    pub(crate) fn post_receive(&mut self, at: usize, receive: Receive, out: &mut Outbox<'_, Self>) -> Result<(), Errno> {
        let (number, pair) = self.pair(at)?;
        if pair.state() == State::RESET || pair.shared.is_some() || receive.pieces.len() > pair.cap.max_recv_sge as usize {
            return Err(libc::EINVAL);
        }
        if pair.receives_used >= pair.cap.max_recv_wr {
            return Err(libc::ENOMEM);
        }
        pair.receives_used += 1;
        pair.received = pair.received.wrapping_add(1);
        if pair.state() == State::ERR {
            let (queue, done) = (pair.recv_cq, flushed_receive(number, receive.wr_id, true));
            self.complete(queue, done, out);
        } else {
            pair.receives.push_back(receive);
        }
        Ok(())
    }

    /// Posts a send request. `ENOMEM` where the queue's places are all taken: a request keeps
    /// its place until a later completion, or its own, is polled.
    pub(crate) fn post_request(&mut self, at: usize, mut request: Request, out: &mut Outbox<'_, Self>) -> Result<(), Errno> {
        let model = self.model;
        let (number, pair) = self.pair(at)?;
        let atomic = matches!(request.verb, Verb::Swap { .. } | Verb::Add { .. });
        let windowed = matches!(request.verb, Verb::Bind { .. } | Verb::Invalidate { .. });
        if (atomic && !model.atomics) || (windowed && !model.windows) {
            return Err(libc::EOPNOTSUPP);
        }
        let too_long = request.inline.as_ref().is_some_and(|b| b.len() > pair.cap.max_inline_data as usize);
        if !matches!(pair.state(), State::RTS | State::ERR) || request.pieces.len() > pair.cap.max_send_sge as usize || too_long {
            return Err(libc::EINVAL);
        }
        if pair.sends_used >= pair.cap.max_send_wr {
            return Err(libc::ENOMEM);
        }
        if let Some(half) = pair.driven.as_mut()
            && !half.posted(request.blocks)
        {
            out.fail(format_args!("pair {number:#x}: ibv_post_send on a send queue the program writes itself"));
            return Err(libc::EINVAL);
        }
        pair.sends_used += 1;
        request.signalled |= pair.signal_all;
        self.enqueue(number, request, out);
        Ok(())
    }

    /// Takes a request that is in the send queue: it goes to the peer, or ends at once in a pair
    /// in error.
    pub(super) fn enqueue(&mut self, number: u32, mut request: Request, out: &mut Outbox<'_, Self>) {
        let latency = self.latency;
        let Some(pair) = self.pairs.get_mut(&number) else { return };
        request.block = (pair.posted & 0xffff) as u16;
        pair.posted = pair.posted.wrapping_add(request.blocks);
        if pair.state() == State::ERR && !pair.unaware {
            let (queue, done) = (pair.send_cq, ended(number, &request, ibv_wc_status::WR_FLUSH_ERR, 0, 1));
            return self.complete(queue, done, out);
        }
        // The card reads the queue in order.
        let wait = if out.is_alone() { out.draw_from(latency) } else { Duration::ZERO };
        let ready = (out.now() + wait).max(pair.sends.back().map_or(Timestamp::ZERO, |s| s.ready));
        let seq = pair.next_seq;
        pair.next_seq += 1;
        pair.sends.push_back(Sent {
            seq,
            request,
            ready,
            left: false,
            end: None,
            settled: false,
            got: 0,
            answered: false,
            held: Vec::new(),
            chunks: Vec::new(),
        });
        self.send_next(number, out);
    }
}

/// Copies what the mask says was given.
fn take_given(to: &mut ibv_qp_attr, moved: &Moved) {
    let from = &moved.attr;
    let given = |bit: Mask| moved.mask & bit.bits() != 0;
    macro_rules! take {
        ($($bit:ident => $($field:ident),+;)*) => {
            $(if given(Mask::$bit) { $(to.$field = from.$field;)+ })*
        };
    }
    take! {
        ACCESS_FLAGS => qp_access_flags;
        PKEY_INDEX => pkey_index;
        PORT => port_num;
        AV => ah_attr;
        PATH_MTU => path_mtu;
        TIMEOUT => timeout;
        RETRY_CNT => retry_cnt;
        RNR_RETRY => rnr_retry;
        RQ_PSN => rq_psn;
        MAX_QP_RD_ATOMIC => max_rd_atomic;
        MIN_RNR_TIMER => min_rnr_timer;
        SQ_PSN => sq_psn;
        MAX_DEST_RD_ATOMIC => max_dest_rd_atomic;
        DEST_QPN => dest_qp_num;
    }
}

/// The completion of a send request, which frees `places` of the queue.
pub(super) fn ended(pair: u32, request: &Request, status: ibv_wc_status, vendor_err: u32, places: u32) -> Done {
    Done {
        wc: ibv_wc {
            wr_id: request.wr_id,
            status,
            opcode: request.verb.completes_as(),
            vendor_err,
            qp_num: pair,
            ..Default::default()
        },
        sends: places,
        receive: false,
        solicited: false,
        block: request.block,
        carried: None,
    }
}

/// The completion of a receive the pair's end flushed; `own`: it was the pair's own, not a
/// shared queue's.
pub(super) fn flushed_receive(pair: u32, wr_id: u64, own: bool) -> Done {
    Done {
        wc: ibv_wc {
            wr_id,
            status: ibv_wc_status::WR_FLUSH_ERR,
            opcode: ibv_wc_opcode::RECV,
            qp_num: pair,
            ..Default::default()
        },
        sends: 0,
        receive: own,
        solicited: false,
        block: 0,
        carried: None,
    }
}

/// The verb a request's operation code and fields ask for; `None` for one a reliable
/// connection here does not have.
///
/// # Safety
///
/// `wr` is a request of that operation: the union's member and the window's fields are the
/// operation's.
pub(crate) unsafe fn verb_of(wr: &devlib_ibverbs::abi::ibv_send_wr) -> Option<Verb> {
    // SAFETY: plain words, valid for any bits.
    let rdma = unsafe { wr.wr.rdma };
    // SAFETY: as above.
    let atomic = unsafe { wr.wr.atomic };
    Some(match wr.opcode {
        ibv_wr_opcode::SEND => Verb::Send { word: Word::None },
        ibv_wr_opcode::SEND_WITH_IMM => Verb::Send { word: Word::Immediate(wr.imm_data) },
        ibv_wr_opcode::SEND_WITH_INV => Verb::Send { word: Word::Invalidates(wr.imm_data) },
        ibv_wr_opcode::RDMA_WRITE => Verb::Write {
            addr: rdma.remote_addr,
            key: rdma.rkey,
            word: None,
        },
        ibv_wr_opcode::RDMA_WRITE_WITH_IMM => Verb::Write {
            addr: rdma.remote_addr,
            key: rdma.rkey,
            word: Some(wr.imm_data),
        },
        ibv_wr_opcode::RDMA_READ => Verb::Read {
            addr: rdma.remote_addr,
            key: rdma.rkey,
        },
        ibv_wr_opcode::ATOMIC_CMP_AND_SWP => Verb::Swap {
            addr: atomic.remote_addr,
            key: atomic.rkey,
            compare: atomic.compare_add,
            swap: atomic.swap,
        },
        ibv_wr_opcode::ATOMIC_FETCH_AND_ADD => Verb::Add {
            addr: atomic.remote_addr,
            key: atomic.rkey,
            add: atomic.compare_add,
        },
        ibv_wr_opcode::BIND_MW => Verb::Bind {
            window: wr.bind_mw.mw.addr(),
            region: wr.bind_mw.bind_info.mr.addr(),
            key: wr.bind_mw.rkey,
            range: (wr.bind_mw.bind_info.addr, wr.bind_mw.bind_info.length),
            access: ibv_access_flags(wr.bind_mw.bind_info.mw_access_flags),
        },
        ibv_wr_opcode::LOCAL_INV => Verb::Invalidate { key: wr.imm_data },
        _ => return None,
    })
}
