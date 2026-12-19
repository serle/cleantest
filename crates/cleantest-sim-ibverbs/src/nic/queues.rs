//! What a program is told by: completion queues, their channels, shared receive queues and the
//! device's asynchronous events.

use core::ffi::{c_int, c_void};
use std::{
    collections::{BTreeMap, VecDeque},
    os::fd::{AsRawFd as _, OwnedFd},
};

use cleantest_sim::device::Outbox;
use devlib_ibverbs::abi::{ibv_comp_channel, ibv_cq, ibv_event_type, ibv_pd, ibv_srq, ibv_srq_attr, ibv_wc, ibv_wc_opcode, ibv_wc_status};

use super::{
    Errno, RdmaNic,
    driven::{DrivenCompletion, DrivenCompletions},
    pairs::Receive,
};
use crate::{
    model::{MAX_COMPLETIONS, MAX_PIECES, MAX_REQUESTS},
    object::Object,
};

/// What one event adds to a descriptor's count: each read takes one.
const ONE: [u8; 8] = 1_u64.to_ne_bytes();

/// A context's asynchronous events and the descriptor that is readable while one waits.
#[derive(Debug)]
pub(super) struct Events {
    fd: OwnedFd,
    waiting: VecDeque<(ibv_event_type, usize)>,
    /// Taken and not acknowledged, by the object each is about.
    owed: BTreeMap<usize, u32>,
}

impl Events {
    pub(super) fn new(fd: OwnedFd) -> Self {
        Self {
            fd,
            waiting: VecDeque::new(),
            owed: BTreeMap::new(),
        }
    }
    pub(super) fn raise(&mut self, kind: ibv_event_type, element: usize, out: &mut Outbox<'_, RdmaNic>) {
        self.waiting.push_back((kind, element));
        out.write(&self.fd, &ONE);
    }
}

/// A completion channel.
#[derive(Debug)]
pub(super) struct Channel {
    object: Object<ibv_comp_channel>,
    pub(super) context: usize,
    fd: OwnedFd,
    /// The queues that told it of a completion, in order.
    waiting: VecDeque<usize>,
}

/// A completion as a queue holds it, with what polling it gives back.
pub(super) struct Done {
    pub(super) wc: ibv_wc,
    /// How many places of the pair's send queue it frees: its own, and those of the requests
    /// before it that asked for no completion.
    pub(super) sends: u32,
    /// Whether it frees a place of the pair's receive queue.
    pub(super) receive: bool,
    pub(super) solicited: bool,
    /// The first block of the request it is of.
    pub(super) block: u16,
    /// What a read or an atomic brought back, where the completion itself holds it.
    pub(super) carried: Option<Vec<u8>>,
}

impl Done {
    /// The completion as a queue the program reads itself is given it.
    pub(super) fn driven(&self) -> DrivenCompletion<'_> {
        DrivenCompletion {
            pair: self.wc.qp_num,
            block: self.block,
            opcode: self.wc.opcode,
            status: self.wc.status,
            vendor_err: self.wc.vendor_err,
            byte_len: self.wc.byte_len,
            carried: self.carried.as_deref(),
        }
    }
}

/// A completion queue.
pub(super) struct Queue {
    object: Object<ibv_cq>,
    pub(super) context: usize,
    channel: Option<usize>,
    pub(super) holds: usize,
    pub(super) ready: VecDeque<Done>,
    /// How many completions were polled from it.
    pub(super) taken: u32,
    /// The program reads the queue itself.
    pub(super) driven: Option<Box<dyn DrivenCompletions>>,
    /// Armed for any completion, or for solicited ones alone.
    armed: Option<Armed>,
    /// A completion was added since the channel was last told.
    untold: bool,
    overrun: bool,
    /// The pairs that complete into it, once for each of their two queues.
    pub(super) users: u32,
    /// Channel events taken and not acknowledged.
    owed: u32,
}

#[derive(Clone, Copy, Debug)]
enum Armed {
    Any,
    Solicited,
}

/// A shared receive queue.
pub(super) struct Shared {
    object: Object<ibv_srq>,
    pub(super) domain: usize,
    context: usize,
    pub(super) receives: VecDeque<Receive>,
    attr: ibv_srq_attr,
    pub(super) users: u32,
}

impl Queue {
    pub(super) fn number(&self) -> u32 {
        // SAFETY: the structure is live, and nothing writes the field.
        unsafe { (*self.object.as_ptr()).handle }
    }
    /// Takes a pair's completions out.
    pub(super) fn drop_of(&mut self, pair: u32) {
        self.ready.retain(|d| d.wc.qp_num != pair);
    }
}

/// What a wait for an event found.
#[derive(Debug)]
pub(crate) enum Taken<T> {
    Event(T),
    /// What the event was about is gone, and the event with it.
    Nothing,
}

impl RdmaNic {
    // Asynchronous events.

    /// Takes the context's next event, which its program owes an acknowledgement for.
    pub(crate) fn take_event(&mut self, context: usize) -> Taken<(ibv_event_type, usize)> {
        let Some(c) = self.contexts.get_mut(&context) else { return Taken::Nothing };
        let Some((kind, element)) = c.events.waiting.pop_front() else { return Taken::Nothing };
        if !per_device(kind) {
            *c.events.owed.entry(element).or_insert(0) += 1;
        }
        Taken::Event((kind, element))
    }

    /// Acknowledges one event about `element`; whether one was owed.
    pub(crate) fn acknowledge(&mut self, kind: ibv_event_type, element: usize) -> bool {
        if per_device(kind) {
            return true;
        }
        let Some(owed) = self.contexts.values_mut().find_map(|c| c.events.owed.get_mut(&element)) else {
            return false;
        };
        let was = *owed;
        *owed = was.saturating_sub(1);
        was > 0
    }

    /// How many events about the object are taken and not acknowledged: its destroy waits for
    /// them.
    pub(crate) fn owed(&self, element: usize) -> u32 {
        let channel = self.completions.get(&element).map_or(0, |q| q.owed);
        channel + self.contexts.values().filter_map(|c| c.events.owed.get(&element)).sum::<u32>()
    }

    /// Tells the object's context, where it has one.
    pub(super) fn raise(&mut self, context: usize, kind: ibv_event_type, element: usize, out: &mut Outbox<'_, Self>) {
        if let Some(c) = self.contexts.get_mut(&context) {
            c.events.raise(kind, element, out);
        }
    }

    /// The events waiting about an object that goes: they go with it. How many, for the caller
    /// to take from the descriptor's count.
    pub(super) fn forget(&mut self, context: usize, element: usize) -> u32 {
        let Some(c) = self.contexts.get_mut(&context) else { return 0 };
        let before = c.events.waiting.len();
        c.events.waiting.retain(|(kind, about)| per_device(*kind) || *about != element);
        c.events.owed.remove(&element);
        u32::try_from(before - c.events.waiting.len()).unwrap_or(u32::MAX)
    }

    // Channels.

    /// Makes a completion channel on `fd`, an event descriptor.
    pub(crate) fn create_channel(&mut self, context: usize, fd: OwnedFd) -> Result<*mut ibv_comp_channel, Errno> {
        self.alive()?;
        let object = Object::new(ibv_comp_channel {
            context: self.context_ptr(context),
            fd: fd.as_raw_fd(),
            refcnt: 0,
        });
        let at = object.as_ptr();
        self.channels.insert(
            object.at(),
            Channel {
                object,
                context,
                fd,
                waiting: VecDeque::new(),
            },
        );
        Ok(at)
    }

    /// Destroys a channel: `EBUSY` while a queue tells it.
    pub(crate) fn destroy_channel(&mut self, channel: usize) -> Result<(), Errno> {
        if self.completions.values().any(|q| q.channel == Some(channel)) {
            return Err(libc::EBUSY);
        }
        self.channels.remove(&channel).map(drop).ok_or(libc::EINVAL)
    }

    /// Takes the channel's next event: the queue it is about, which is owed an acknowledgement.
    pub(crate) fn take_told(&mut self, channel: usize) -> Taken<*mut ibv_cq> {
        let Some(at) = self.channels.get_mut(&channel).and_then(|c| c.waiting.pop_front()) else {
            return Taken::Nothing;
        };
        let Some(queue) = self.completions.get_mut(&at) else { return Taken::Nothing };
        queue.owed += 1;
        Taken::Event(queue.object.as_ptr())
    }

    /// Acknowledges `n` channel events of `queue`; whether that many were owed.
    pub(crate) fn acknowledge_told(&mut self, queue: usize, n: u32) -> bool {
        let Some(q) = self.completions.get_mut(&queue) else { return false };
        let enough = q.owed >= n;
        q.owed = q.owed.saturating_sub(n);
        enough
    }

    // Completion queues.

    /// Makes a completion queue for at least `wanted` completions.
    pub(crate) fn create_queue(&mut self, context: usize, wanted: c_int, about: *mut c_void, channel: Option<usize>) -> Result<*mut ibv_cq, Errno> {
        self.alive()?;
        let wanted = self.holds(wanted)?;
        let told = match channel {
            None => core::ptr::null_mut(),
            Some(at) => self.channels.get(&at).ok_or(libc::EINVAL)?.object.as_ptr(),
        };
        let object = Object::new(ibv_cq {
            context: self.context_ptr(context),
            channel: told,
            cq_context: about,
            handle: self.handle(),
            cqe: wanted.cast_signed(),
            ..Default::default()
        });
        let at = object.as_ptr();
        self.completions.insert(
            object.at(),
            Queue {
                object,
                context,
                channel,
                holds: wanted as usize,
                ready: VecDeque::new(),
                taken: 0,
                driven: None,
                armed: None,
                untold: false,
                overrun: false,
                users: 0,
                owed: 0,
            },
        );
        Ok(at)
    }

    fn holds(&self, wanted: c_int) -> Result<u32, Errno> {
        let wanted = u32::try_from(wanted).map_err(|_| libc::EINVAL)?;
        if wanted == 0 || wanted > MAX_COMPLETIONS {
            return Err(libc::EINVAL);
        }
        Ok(self.model.completions_for(wanted))
    }

    /// Makes a queue hold at least `wanted`; `EINVAL` for fewer than wait in it.
    pub(crate) fn resize_queue(&mut self, queue: usize, wanted: c_int) -> Result<(), Errno> {
        let holds = self.holds(wanted)?;
        let q = self.completions.get_mut(&queue).ok_or(libc::EINVAL)?;
        if q.ready.len() > holds as usize {
            return Err(libc::EINVAL);
        }
        q.holds = holds as usize;
        // SAFETY: the structure is live, and the library writes the field under this lock.
        unsafe { (*q.object.as_ptr()).cqe = holds.cast_signed() };
        Ok(())
    }

    /// Destroys a queue: `EBUSY` while a pair completes into it. How many waiting events went
    /// with it: the context's, and its channel's with that channel's descriptor.
    pub(crate) fn destroy_queue(&mut self, queue: usize) -> Result<(u32, Option<(c_int, u32)>), Errno> {
        let q = self.completions.get(&queue).ok_or(libc::EINVAL)?;
        if q.users > 0 {
            return Err(libc::EBUSY);
        }
        let (context, channel) = (q.context, q.channel);
        self.completions.remove(&queue);
        let told = channel.and_then(|c| self.channels.get_mut(&c)).map(|c| {
            let before = c.waiting.len();
            c.waiting.retain(|at| *at != queue);
            (c.fd.as_raw_fd(), u32::try_from(before - c.waiting.len()).unwrap_or(u32::MAX))
        });
        Ok((self.forget(context, queue), told))
    }

    /// Arms a queue: the next completion added to it tells its channel, once, and so does one
    /// that waits in it already, where the queue is armed for any.
    pub(crate) fn arm(&mut self, queue: usize, solicited: bool, out: &mut Outbox<'_, Self>) -> Result<(), Errno> {
        self.library_reads(queue, "ibv_req_notify_cq", out)?;
        self.arm_for(queue, solicited, out);
        Ok(())
    }

    /// `EINVAL` for a queue that is none, or one the program reads itself, which fails the test.
    fn library_reads(&self, queue: usize, call: &str, out: &mut Outbox<'_, Self>) -> Result<(), Errno> {
        let q = self.completions.get(&queue).ok_or(libc::EINVAL)?;
        if q.driven.is_some() {
            out.fail(format_args!("{call} on completion queue {}, which the program reads itself", q.number()));
            return Err(libc::EINVAL);
        }
        Ok(())
    }

    pub(super) fn arm_for(&mut self, queue: usize, solicited: bool, out: &mut Outbox<'_, Self>) {
        let again = self.model.measured.tells_again;
        let Some(q) = self.completions.get_mut(&queue) else { return };
        // Armed for any completion stays so when it is armed again for solicited ones.
        q.armed = match q.armed {
            Some(Armed::Any) => Some(Armed::Any),
            _ if solicited => Some(Armed::Solicited),
            _ => Some(Armed::Any),
        };
        let waits = q.driven.as_ref().map_or(!q.ready.is_empty(), |half| half.waits());
        if waits && !solicited && (again || q.untold) {
            self.tell(queue, out);
        }
    }

    /// Tells a queue's channel of a completion, and disarms the queue.
    fn tell(&mut self, queue: usize, out: &mut Outbox<'_, Self>) {
        let Some(q) = self.completions.get_mut(&queue) else { return };
        q.armed = None;
        q.untold = false;
        if let Some(half) = q.driven.as_mut() {
            half.told();
        }
        if let Some(channel) = q.channel.and_then(|c| self.channels.get_mut(&c)) {
            channel.waiting.push_back(queue);
            out.write(&channel.fd, &ONE);
        }
    }

    /// Takes up to `n` completions, and gives each one's places back to its pair.
    pub(crate) fn poll(&mut self, queue: usize, n: usize, out: &mut Outbox<'_, Self>) -> Result<Vec<ibv_wc>, Errno> {
        self.library_reads(queue, "ibv_poll_cq", out)?;
        let q = self.completions.get_mut(&queue).ok_or(libc::EINVAL)?;
        let n = n.min(q.ready.len());
        let taken: Vec<Done> = q.ready.drain(..n).collect();
        q.taken = q.taken.wrapping_add(u32::try_from(n).unwrap_or(u32::MAX));
        let give_back = |done: Done| {
            if let Some(pair) = self.pairs.get_mut(&done.wc.qp_num) {
                pair.retire(done.sends, done.receive);
            }
            done.wc
        };
        Ok(taken.into_iter().map(give_back).collect())
    }

    /// Adds a completion. One more than the queue holds is lost, with every one after it, and
    /// the program is told `CQ_ERR` once.
    pub(super) fn complete(&mut self, queue: usize, done: Done, out: &mut Outbox<'_, Self>) {
        let Some(q) = self.completions.get_mut(&queue) else { return };
        if q.overrun {
            return;
        }
        if q.driven.is_some() && done.wc.opcode.0 >= ibv_wc_opcode::RECV.0 {
            return out.fail("a receive completed to a queue the program reads itself, which is not simulated");
        }
        let full = match q.driven.as_mut() {
            Some(half) => !half.write(&done.driven()),
            None => q.ready.len() >= q.holds,
        };
        if full {
            q.overrun = true;
            let context = q.context;
            return self.raise(context, ibv_event_type::CQ_ERR, queue, out);
        }
        let tells = match q.armed {
            None => false,
            Some(Armed::Any) => true,
            Some(Armed::Solicited) => done.solicited || done.wc.status != ibv_wc_status::SUCCESS,
        };
        if q.driven.is_none() {
            q.ready.push_back(done);
        }
        q.untold = true;
        if tells {
            self.tell(queue, out);
        }
    }

    /// Takes a destroyed pair's completions out of a queue.
    pub(super) fn clean(&mut self, queue: usize, pair: u32) {
        if let Some(q) = self.completions.get_mut(&queue) {
            q.drop_of(pair);
            q.users -= 1;
        }
    }

    // Shared receive queues.

    /// Makes a shared receive queue, and answers what it was given: `attr` as the library
    /// writes it back.
    pub(crate) fn create_shared(&mut self, domain: usize, about: *mut c_void, mut attr: ibv_srq_attr) -> Result<(*mut ibv_srq, ibv_srq_attr), Errno> {
        self.alive()?;
        if attr.max_wr == 0 || attr.max_wr > MAX_REQUESTS || attr.max_sge > MAX_PIECES {
            return Err(libc::EINVAL);
        }
        self.domain(domain)?.users += 1;
        attr.max_wr = self.model.shared_for(attr.max_wr);
        attr.srq_limit = 0;
        let pd: *mut ibv_pd = self.domain(domain)?.object.as_ptr();
        // SAFETY: the card owns the structure, which is live.
        let context = unsafe { (*pd).context };
        let object = Object::new(ibv_srq {
            context,
            srq_context: about,
            pd,
            handle: self.handle(),
            ..Default::default()
        });
        let at = object.as_ptr();
        self.shared.insert(
            object.at(),
            Shared {
                object,
                domain,
                context: context.addr(),
                receives: VecDeque::new(),
                attr,
                users: 0,
            },
        );
        Ok((at, attr))
    }

    /// Arms a shared queue's limit: `SRQ_LIMIT_REACHED`, once, when fewer receives wait in it.
    pub(crate) fn limit_shared(&mut self, shared: usize, limit: u32, out: &mut Outbox<'_, Self>) -> Result<(), Errno> {
        let s = self.shared.get_mut(&shared).ok_or(libc::EINVAL)?;
        if limit > s.attr.max_wr {
            return Err(libc::EINVAL);
        }
        s.attr.srq_limit = limit;
        self.check_limit(shared, out);
        Ok(())
    }

    pub(super) fn check_limit(&mut self, shared: usize, out: &mut Outbox<'_, Self>) {
        let Some(s) = self.shared.get_mut(&shared) else { return };
        if s.receives.len() < s.attr.srq_limit as usize {
            s.attr.srq_limit = 0;
            let context = s.context;
            self.raise(context, ibv_event_type::SRQ_LIMIT_REACHED, shared, out);
        }
    }

    pub(crate) fn query_shared(&self, shared: usize) -> Result<ibv_srq_attr, Errno> {
        self.shared.get(&shared).map(|s| s.attr).ok_or(libc::EINVAL)
    }

    /// Destroys a shared queue: `EBUSY` while a pair receives from it. How many waiting events
    /// went with it.
    pub(crate) fn destroy_shared(&mut self, shared: usize) -> Result<u32, Errno> {
        let s = self.shared.get(&shared).ok_or(libc::EINVAL)?;
        if s.users > 0 {
            return Err(libc::EBUSY);
        }
        let (domain, context) = (s.domain, s.context);
        self.shared.remove(&shared);
        self.domain(domain)?.users -= 1;
        Ok(self.forget(context, shared))
    }

    /// Posts a receive any pair of the queue may take.
    pub(crate) fn post_shared(&mut self, shared: usize, receive: Receive) -> Result<(), Errno> {
        let s = self.shared.get_mut(&shared).ok_or(libc::EINVAL)?;
        if receive.pieces.len() > s.attr.max_sge as usize {
            return Err(libc::EINVAL);
        }
        if s.receives.len() >= s.attr.max_wr as usize {
            return Err(libc::ENOMEM);
        }
        s.receives.push_back(receive);
        Ok(())
    }

    pub(super) fn shared_ptr(&self, shared: usize) -> *mut ibv_srq {
        self.shared.get(&shared).map_or(core::ptr::null_mut(), |s| s.object.as_ptr())
    }
}

/// Whether an event is about the device or its port, so nothing is owed an acknowledgement
/// before its destroy. A kind the header does not name is the device's.
const fn per_device(kind: ibv_event_type) -> bool {
    matches!(kind, ibv_event_type::DEVICE_FATAL | ibv_event_type::PORT_ACTIVE | ibv_event_type::PORT_ERR) || kind.0 > ibv_event_type::WQ_FATAL.0
}
