//! Queue pairs, and posting to them.

use core::{ffi::c_int, ptr, slice};

use cleantest_sim::provider::{Provider, fake};
use devlib_ibverbs as verbs;
use devlib_ibverbs::abi::{ibv_pd, ibv_qp, ibv_qp_attr, ibv_qp_init_attr, ibv_recv_wr, ibv_send_flags, ibv_send_wr};

use super::{Refused, card_of, code, discard, gone, made, pieces_of, settle};
use crate::nic::{Moved, Piece, Receive, Request, Verb, verb_of};

#[fake(entry = verbs::ibv_create_qp, on = pd)]
pub(super) unsafe extern "C" fn ibv_create_qp(e: &Provider<'_>, pd: *mut ibv_pd, qp_init_attr: *mut ibv_qp_init_attr) -> Result<*mut ibv_qp, Refused> {
    let card = card_of(e, pd, "ibv_create_qp")?;
    // SAFETY: the caller's structure, which the call reads and writes back.
    let init = unsafe { &mut *qp_init_attr };
    let cards: Vec<_> = e.cards().into_iter().map(|(_, card)| card).collect();
    let (qp, given) = e.card(card, |nic, out| nic.create_pair(pd, init, &cards, out)).map_err(code)?;
    init.cap = given;
    made(e, card, Ok(qp))
}

#[fake(entry = verbs::ibv_modify_qp, on = qp)]
pub(super) unsafe extern "C" fn ibv_modify_qp(e: &Provider<'_>, qp: *mut ibv_qp, attr: *mut ibv_qp_attr, attr_mask: c_int) -> Result<c_int, Refused> {
    let card = card_of(e, qp, "ibv_modify_qp")?;
    // SAFETY: the caller's structure.
    let attr = unsafe { attr.read() };
    let moved = Moved {
        attr,
        mask: attr_mask.cast_unsigned(),
    };
    super::answer(e.card(card, |nic, out| nic.modify_pair(qp.addr(), &moved, out)))
}

#[fake(entry = verbs::ibv_query_qp, on = qp)]
pub(super) unsafe extern "C" fn ibv_query_qp(e: &Provider<'_>, qp: *mut ibv_qp, attr: *mut ibv_qp_attr, _attr_mask: c_int, init_attr: *mut ibv_qp_init_attr) -> Result<c_int, Refused> {
    let card = card_of(e, qp, "ibv_query_qp")?;
    let (now, made_with) = e.card(card, |nic, _| nic.query_pair(qp.addr())).map_err(code)?;
    // SAFETY: the caller's place for the structure.
    unsafe { attr.write(now) };
    // SAFETY: as above.
    unsafe { init_attr.write(made_with) };
    Ok(0)
}

/// Destroys a pair once every event taken of it is acknowledged. What was posted to it ends
/// with no completion.
#[fake(entry = verbs::ibv_destroy_qp, on = qp)]
pub(super) extern "C" fn ibv_destroy_qp(e: &Provider<'_>, qp: *mut ibv_qp) -> Result<c_int, Refused> {
    let card = card_of(e, qp, "ibv_destroy_qp")?;
    // SAFETY: the pair is live, found just above.
    let context = unsafe { (*qp).context };
    // SAFETY: a pair's context outlives it.
    let events = unsafe { (*context).async_fd };
    settle(e, card, qp.addr(), "ibv_destroy_qp")?;
    let waiting = e.card(card, |nic, _| nic.destroy_pair(qp.addr())).map_err(code)?;
    // SAFETY: the context is open, and so is its descriptor.
    unsafe { discard(e, events, waiting) };
    gone(e, qp);
    Ok(0)
}

/// Posts a chain of requests one by one, and stops at the first refused, which `bad` is told.
///
/// # Safety
///
/// `wr` is a chain of live requests, and `bad` is valid for a write.
pub(super) unsafe fn post_each<T>(mut wr: *mut T, bad: *mut *mut T, next: impl Fn(&T) -> *mut T, mut post: impl FnMut(&T) -> Result<(), Refused>) -> Result<c_int, Refused> {
    while !wr.is_null() {
        // SAFETY: not null, so a live request of the chain.
        let request = unsafe { &*wr };
        if let Err(refused) = post(request) {
            // SAFETY: the caller's place.
            unsafe { bad.write(wr) };
            return Err(refused);
        }
        wr = next(request);
    }
    Ok(0)
}

/// A receive, copied from the program's.
pub(super) fn receive_of(wr: &ibv_recv_wr) -> Result<Receive, Refused> {
    Ok(Receive {
        wr_id: wr.wr_id,
        // SAFETY: the request lists as many pieces as it says.
        pieces: unsafe { pieces_of(wr.sg_list, wr.num_sge) }?,
    })
}

fn request_of(wr: &ibv_send_wr) -> Result<Request, Refused> {
    let asks = |flag: ibv_send_flags| wr.send_flags & flag.bits() != 0;
    // SAFETY: the program filled the fields its operation has.
    let verb = unsafe { verb_of(wr) }.ok_or(code(libc::EOPNOTSUPP))?;
    // SAFETY: the request lists as many pieces as it says.
    let pieces = unsafe { pieces_of(wr.sg_list, wr.num_sge) }?;
    let inline: Option<Vec<u8>> = asks(ibv_send_flags::INLINE).then(|| pieces.iter().flat_map(copied).collect());
    Ok(Request {
        wr_id: wr.wr_id,
        block: 0,
        blocks: blocks_of(verb, pieces.len(), inline.as_ref().map(Vec::len)),
        inline,
        pieces,
        signalled: asks(ibv_send_flags::SIGNALED),
        solicited: asks(ibv_send_flags::SOLICITED),
        verb,
    })
}

/// How many blocks of 64 bytes a request takes in a send queue, in segments of 16: its head, what
/// its verb adds, and each piece, or the bytes copied in with their length before them.
fn blocks_of(verb: Verb, pieces: usize, inline: Option<usize>) -> u32 {
    let verbs_own = match verb {
        Verb::Send { .. } => 0,
        Verb::Write { .. } | Verb::Read { .. } => 1,
        Verb::Swap { .. } | Verb::Add { .. } => 2,
        Verb::Bind { .. } => 11,
        Verb::Invalidate { .. } => 7,
    };
    let data = match inline {
        Some(0) => 0,
        Some(bytes) => (4 + bytes).div_ceil(16),
        None => pieces,
    };
    u32::try_from((1 + verbs_own + data).div_ceil(4)).unwrap_or(u32::MAX)
}

/// An inline piece's bytes, taken at the post by its address alone: it needs no registration.
fn copied(piece: &Piece) -> Vec<u8> {
    let at = usize::try_from(piece.addr).unwrap_or_default();
    if piece.len == 0 || at == 0 {
        return Vec::new();
    }
    // SAFETY: the program says the bytes there are its own, readable for the post.
    unsafe { slice::from_raw_parts(ptr::with_exposed_provenance::<u8>(at), piece.len as usize) }.to_vec()
}

#[fake(entry = verbs::post_send, on = qp, refused = no_send_posted)]
pub(super) unsafe extern "C" fn post_send(e: &Provider<'_>, qp: *mut ibv_qp, wr: *mut ibv_send_wr, bad_wr: *mut *mut ibv_send_wr) -> Result<c_int, Refused> {
    // SAFETY: the caller's chain of requests, and its place for the one refused.
    unsafe {
        post_each(
            wr,
            bad_wr,
            |wr: &ibv_send_wr| wr.next,
            |wr| {
                let card = card_of(e, qp, "ibv_post_send")?;
                let request = request_of(wr)?;
                e.card(card, |nic, out| nic.post_request(qp.addr(), request, out)).map_err(code)
            },
        )
    }
}

/// A refused call posted none of its requests, and names the first.
unsafe fn no_send_posted(_: *mut ibv_qp, wr: *mut ibv_send_wr, bad_wr: *mut *mut ibv_send_wr) {
    // SAFETY: the caller's place for the request refused.
    unsafe { bad_wr.write(wr) };
}

#[fake(entry = verbs::post_recv, on = qp, refused = no_receive_posted)]
pub(super) unsafe extern "C" fn post_recv(e: &Provider<'_>, qp: *mut ibv_qp, wr: *mut ibv_recv_wr, bad_wr: *mut *mut ibv_recv_wr) -> Result<c_int, Refused> {
    // SAFETY: the caller's chain of requests, and its place for the one refused.
    unsafe {
        post_each(
            wr,
            bad_wr,
            |wr: &ibv_recv_wr| wr.next,
            |wr| {
                let card = card_of(e, qp, "ibv_post_recv")?;
                let receive = receive_of(wr)?;
                e.card(card, |nic, out| nic.post_receive(qp.addr(), receive, out)).map_err(code)
            },
        )
    }
}

/// A refused call posted none of its receives, and names the first.
unsafe fn no_receive_posted(_: *mut ibv_qp, wr: *mut ibv_recv_wr, bad_wr: *mut *mut ibv_recv_wr) {
    // SAFETY: the caller's place for the request refused.
    unsafe { bad_wr.write(wr) };
}
