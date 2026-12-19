//! Completion channels and queues, and shared receive queues.

use core::{
    ffi::{c_int, c_uint, c_void},
    ptr, slice,
};

use cleantest_sim::provider::{Provider, fake};
use devlib_ibverbs as verbs;
use devlib_ibverbs::abi::{ibv_comp_channel, ibv_context, ibv_cq, ibv_pd, ibv_recv_wr, ibv_srq, ibv_srq_attr, ibv_srq_attr_mask, ibv_srq_init_attr, ibv_wc};

use super::{EINVAL, Refused, answer, card_of, code, discard, event_descriptor, gone, made, receive_of, settle, wait_for};

#[fake(entry = verbs::ibv_create_comp_channel, on = context)]
pub(super) extern "C" fn ibv_create_comp_channel(e: &Provider<'_>, context: *mut ibv_context) -> Result<*mut ibv_comp_channel, Refused> {
    let card = card_of(e, context, "ibv_create_comp_channel")?;
    let fd = event_descriptor()?;
    let channel = e.card(card, |nic, _| nic.create_channel(context.addr(), fd));
    made(e, card, channel)
}

#[fake(entry = verbs::ibv_destroy_comp_channel, on = channel)]
pub(super) extern "C" fn ibv_destroy_comp_channel(e: &Provider<'_>, channel: *mut ibv_comp_channel) -> Result<c_int, Refused> {
    let card = card_of(e, channel, "ibv_destroy_comp_channel")?;
    answer(e.card(card, |nic, _| nic.destroy_channel(channel.addr())))?;
    gone(e, channel);
    Ok(0)
}

#[fake(entry = verbs::ibv_create_cq, on = context)]
pub(super) extern "C" fn ibv_create_cq(
    e: &Provider<'_>,
    context: *mut ibv_context,
    cqe: c_int,
    cq_context: *mut c_void,
    channel: *mut ibv_comp_channel,
    comp_vector: c_int,
) -> Result<*mut ibv_cq, Refused> {
    let card = card_of(e, context, "ibv_create_cq")?;
    if comp_vector != 0 {
        return Err(EINVAL);
    }
    let told = (!channel.is_null()).then(|| channel.addr());
    let cq = e.card(card, |nic, _| nic.create_queue(context.addr(), cqe, cq_context, told));
    made(e, card, cq)
}

#[fake(entry = verbs::ibv_resize_cq, on = cq)]
pub(super) extern "C" fn ibv_resize_cq(e: &Provider<'_>, cq: *mut ibv_cq, cqe: c_int) -> Result<c_int, Refused> {
    let card = card_of(e, cq, "ibv_resize_cq")?;
    answer(e.card(card, |nic, _| nic.resize_queue(cq.addr(), cqe)))
}

/// Destroys a queue once every event taken of it is acknowledged.
#[fake(entry = verbs::ibv_destroy_cq, on = cq)]
pub(super) extern "C" fn ibv_destroy_cq(e: &Provider<'_>, cq: *mut ibv_cq) -> Result<c_int, Refused> {
    let card = card_of(e, cq, "ibv_destroy_cq")?;
    // SAFETY: the queue is live, found just above.
    let context = unsafe { (*cq).context };
    // SAFETY: a queue's context outlives it.
    let events = unsafe { (*context).async_fd };
    settle(e, card, cq.addr(), "ibv_destroy_cq")?;
    let (waiting, told) = e.card(card, |nic, _| nic.destroy_queue(cq.addr())).map_err(code)?;
    // SAFETY: the context is open, and so is its descriptor.
    unsafe { discard(e, events, waiting) };
    if let Some((fd, n)) = told {
        // SAFETY: the queue's channel is live: it is destroyed after its queues.
        unsafe { discard(e, fd, n) };
    }
    gone(e, cq);
    Ok(0)
}

/// Takes the channel's next event, waiting for it unless the program made the descriptor
/// non-blocking.
#[fake(entry = verbs::ibv_get_cq_event, on = channel)]
pub(super) unsafe extern "C" fn ibv_get_cq_event(e: &Provider<'_>, channel: *mut ibv_comp_channel, cq: *mut *mut ibv_cq, cq_context: *mut *mut c_void) -> Result<c_int, Refused> {
    let card = card_of(e, channel, "ibv_get_cq_event")?;
    // SAFETY: the channel is live, found just above.
    let fd = unsafe { (*channel).fd };
    // SAFETY: the card keeps the descriptor open while the channel is.
    let told = unsafe { wait_for(e, fd, || e.card(card, |nic, _| nic.take_told(channel.addr()))) }?;
    // SAFETY: a queue a channel tells of is live.
    let about = unsafe { (*told).cq_context };
    // SAFETY: the caller's place for the queue.
    unsafe { cq.write(told) };
    // SAFETY: the caller's place for the word.
    unsafe { cq_context.write(about) };
    Ok(0)
}

#[fake(entry = verbs::ibv_ack_cq_events, on = cq)]
pub(super) extern "C" fn ibv_ack_cq_events(e: &Provider<'_>, cq: *mut ibv_cq, nevents: c_uint) {
    let Ok(card) = card_of(e, cq, "ibv_ack_cq_events") else { return };
    if !e.card(card, |nic, _| nic.acknowledge_told(cq.addr(), nevents)) {
        e.fail(format!("ibv_ack_cq_events: {nevents} events acknowledged, more than were taken"));
    }
}

#[fake(entry = verbs::req_notify_cq, on = cq)]
pub(super) extern "C" fn req_notify_cq(e: &Provider<'_>, cq: *mut ibv_cq, solicited_only: c_int) -> Result<c_int, Refused> {
    let card = card_of(e, cq, "ibv_req_notify_cq")?;
    answer(e.card(card, |nic, out| nic.arm(cq.addr(), solicited_only != 0, out)))
}

#[fake(entry = verbs::poll_cq, on = cq)]
pub(super) unsafe extern "C" fn poll_cq(e: &Provider<'_>, cq: *mut ibv_cq, num_entries: c_int, wc: *mut ibv_wc) -> Result<c_int, Refused> {
    let card = card_of(e, cq, "ibv_poll_cq")?;
    let room = usize::try_from(num_entries).map_err(|_| EINVAL)?;
    let taken = e.card(card, |nic, out| nic.poll(cq.addr(), room, out)).map_err(code)?;
    if taken.is_empty() {
        e.nothing_yet();
    }
    // SAFETY: the caller has room for `num_entries`, and no more were taken.
    unsafe { ptr::copy_nonoverlapping(taken.as_ptr(), wc, taken.len()) };
    Ok(c_int::try_from(taken.len()).unwrap_or(c_int::MAX))
}

#[fake(entry = verbs::ibv_create_srq, on = pd)]
pub(super) unsafe extern "C" fn ibv_create_srq(e: &Provider<'_>, pd: *mut ibv_pd, srq_init_attr: *mut ibv_srq_init_attr) -> Result<*mut ibv_srq, Refused> {
    let card = card_of(e, pd, "ibv_create_srq")?;
    // SAFETY: the caller's structure, which the call reads and writes back.
    let init = unsafe { &mut *srq_init_attr };
    let (srq, given) = e.card(card, |nic, _| nic.create_shared(pd.addr(), init.srq_context, init.attr)).map_err(code)?;
    init.attr = given;
    made(e, card, Ok(srq))
}

/// Changes a shared queue's limit. Its size cannot be changed here: `EOPNOTSUPP`.
#[fake(entry = verbs::ibv_modify_srq, on = srq)]
pub(super) unsafe extern "C" fn ibv_modify_srq(e: &Provider<'_>, srq: *mut ibv_srq, srq_attr: *mut ibv_srq_attr, srq_attr_mask: c_int) -> Result<c_int, Refused> {
    let card = card_of(e, srq, "ibv_modify_srq")?;
    let asks = |bit: ibv_srq_attr_mask| srq_attr_mask.cast_unsigned() & bit.bits() != 0;
    if asks(ibv_srq_attr_mask::MAX_WR) {
        return Err(code(libc::EOPNOTSUPP));
    }
    if asks(ibv_srq_attr_mask::LIMIT) {
        // SAFETY: the caller's structure.
        let limit = unsafe { (*srq_attr).srq_limit };
        answer(e.card(card, |nic, out| nic.limit_shared(srq.addr(), limit, out)))?;
    }
    Ok(0)
}

#[fake(entry = verbs::ibv_query_srq, on = srq)]
pub(super) unsafe extern "C" fn ibv_query_srq(e: &Provider<'_>, srq: *mut ibv_srq, srq_attr: *mut ibv_srq_attr) -> Result<c_int, Refused> {
    let card = card_of(e, srq, "ibv_query_srq")?;
    let attr = e.card(card, |nic, _| nic.query_shared(srq.addr())).map_err(code)?;
    // SAFETY: the caller's place for the structure.
    unsafe { srq_attr.write(attr) };
    Ok(0)
}

#[fake(entry = verbs::ibv_destroy_srq, on = srq)]
pub(super) extern "C" fn ibv_destroy_srq(e: &Provider<'_>, srq: *mut ibv_srq) -> Result<c_int, Refused> {
    let card = card_of(e, srq, "ibv_destroy_srq")?;
    // SAFETY: the queue is live, found just above.
    let context = unsafe { (*srq).context };
    // SAFETY: a queue's context outlives it.
    let events = unsafe { (*context).async_fd };
    settle(e, card, srq.addr(), "ibv_destroy_srq")?;
    let waiting = e.card(card, |nic, _| nic.destroy_shared(srq.addr())).map_err(code)?;
    // SAFETY: the context is open, and so is its descriptor.
    unsafe { discard(e, events, waiting) };
    gone(e, srq);
    Ok(0)
}

#[fake(entry = verbs::post_srq_recv, on = srq, refused = none_posted)]
pub(super) unsafe extern "C" fn post_srq_recv(e: &Provider<'_>, srq: *mut ibv_srq, recv_wr: *mut ibv_recv_wr, bad_recv_wr: *mut *mut ibv_recv_wr) -> Result<c_int, Refused> {
    // SAFETY: the caller's chain of requests, and its place for the one refused.
    unsafe {
        super::post_each(
            recv_wr,
            bad_recv_wr,
            |wr: &ibv_recv_wr| wr.next,
            |wr| {
                let card = card_of(e, srq, "ibv_post_srq_recv")?;
                let receive = receive_of(wr)?;
                e.card(card, |nic, _| nic.post_shared(srq.addr(), receive)).map_err(code)
            },
        )
    }
}

/// A refused call posted none of its receives, and names the first.
unsafe fn none_posted(_: *mut ibv_srq, recv_wr: *mut ibv_recv_wr, bad_recv_wr: *mut *mut ibv_recv_wr) {
    // SAFETY: the caller's place for the request refused.
    unsafe { bad_recv_wr.write(recv_wr) };
}

/// The pieces of memory a request lists.
///
/// # Safety
///
/// `list` is valid for reads of `count` pieces.
pub(super) unsafe fn pieces_of(list: *const verbs::abi::ibv_sge, count: c_int) -> Result<Vec<crate::nic::Piece>, Refused> {
    let count = usize::try_from(count).map_err(|_| EINVAL)?;
    if count == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: by the function's contract.
    let list = unsafe { slice::from_raw_parts(list, count) };
    let piece = |s: &verbs::abi::ibv_sge| crate::nic::Piece {
        addr: s.addr,
        len: s.length,
        key: s.lkey,
    };
    Ok(list.iter().map(piece).collect())
}
