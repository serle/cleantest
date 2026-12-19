//! What each kind of request carries, and where it lands.

use cleantest_conformance::{Armed, Stop};
use devlib_ibverbs::abi::{ibv_wc_flags, ibv_wc_opcode};
use devlib_mlx5dv::{Sq, Wqe};
use worldports::World;

use crate::conformance::link::{INLINE, LinkSpec, QUIET, local, pattern, polled, receive, require, send as send_through_verbs};
use crate::conformance::suite::Bench;

/// Posts a request whose bytes are borrowed from the link's memory.
fn post<W: World>(sq: &mut Sq<W>, wqe: &Wqe<'_>, what: &str) -> Result<(), Stop> {
    // SAFETY: the memory is the link's, deregistered after the pair is gone; a case reads it
    // only once the request completed; nothing sends on the pair through verbs.
    unsafe { sq.post(wqe) }.map_err(|e| Stop::Failed(format!("{what}: {e}")))
}

/// Sends of registered memory, of copied bytes and of nothing land whole in the peer's receive,
/// with the immediate where there is one.
pub(super) fn send<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut link = bench.link(LinkSpec::default())?;
    let data = pattern(200, 1);
    for which in 0..5 {
        link.memory.write(0, &data);
        link.far.memory.write(0, &[0; 256]);
        receive(link.b, &link.far.qp, &link.far.memory, 0, 256)?;
        let own = local(&link.memory, &link.sq, 0, 200)?;
        let (wqe, expected, immediate): (_, &[u8], _) = match which {
            0 => (Wqe::send(own), &data, None),
            1 => (Wqe::send_imm(own, 0x0102_0304), &data, Some(0x0102_0304)),
            2 => (Wqe::send_inline(&data[..61]), &data[..61], None),
            3 => (Wqe::send_empty(), &[], None),
            _ => (Wqe::send_imm_empty(9).solicited(), &[], Some(9)),
        };
        post(&mut link.sq, &wqe.signalled(), &format!("send {which}"))?;
        let done = link.done("a send")?;
        require(done.why.is_none(), || format!("send {which} ended {done:?}"))?;
        let wc = polled(link.b, &link.far.receives)?;
        let word = (wc.wc_flags & ibv_wc_flags::WITH_IMM.bits() != 0).then(|| u32::from_be(wc.imm_data));
        require((wc.byte_len as usize, word) == (expected.len(), immediate), || {
            format!("send {which} arrived as {} bytes with {word:?}", wc.byte_len)
        })?;
        require(link.far.memory.read(0, expected.len()) == expected, || format!("send {which}: other bytes arrived"))?;
    }
    Ok(())
}

/// The near pair's receives go on through verbs, and it sends by itself after them.
pub(super) fn receives_stay<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut link = bench.link(LinkSpec::default())?;
    let data = pattern(64, 2);
    receive(link.a, link.sq.qp(), &link.memory, 0, 64)?;
    link.far.memory.write(0, &data);
    send_through_verbs(link.b, &link.far.qp, &link.far.memory, 0, 64)?;
    polled(link.b, &link.far.sends)?;
    let wc = polled(link.a, &link.receives)?;
    require(wc.byte_len == 64 && link.memory.read(0, 64) == data, || format!("{} bytes arrived", wc.byte_len))?;
    let there = link.far.memory.remote(512);
    link.run(&Wqe::rdma_write_inline(&[5; 8], there).signalled())?;
    require(link.far.memory.read(512, 8) == [5; 8], || "the write did not land".into())
}

/// Writes, with and without an immediate, and reads, of bytes and of none.
pub(super) fn write_and_read<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut link = bench.link(LinkSpec::default())?;
    let there = link.far.memory.remote(0);
    for (seed, immediate) in [(3, None), (4, Some(77))] {
        let data = pattern(1000, seed);
        link.memory.write(0, &data);
        let own = local(&link.memory, &link.sq, 0, 1000)?;
        let wqe = match immediate {
            None => Wqe::rdma_write(own, there),
            Some(word) => {
                receive(link.b, &link.far.qp, &link.far.memory, 4096, 64)?;
                Wqe::rdma_write_imm(own, there, word)
            }
        };
        post(&mut link.sq, &wqe.signalled(), "a write")?;
        let done = link.done("a write")?;
        require(done.why.is_none(), || format!("a write ended {done:?}"))?;
        require(link.far.memory.read(0, 1000) == data, || "other bytes were written".into())?;
        if let Some(word) = immediate {
            let wc = polled(link.b, &link.far.receives)?;
            let seen = (wc.opcode, wc.byte_len, u32::from_be(wc.imm_data));
            require(seen == (ibv_wc_opcode::RECV_RDMA_WITH_IMM, 1000, word), || format!("the immediate arrived as {seen:?}"))?;
        }
    }
    let data = pattern(1000, 5);
    link.far.memory.write(0, &data);
    let own = local(&link.memory, &link.sq, 0, 1000)?;
    post(&mut link.sq, &Wqe::rdma_read(own, there), "a read")?;
    let done = link.done("a read")?;
    require((done.why, done.byte_len, &done.carried) == (None, 1000, &None), || format!("a read ended {done:?}"))?;
    require(link.memory.read(0, 1000) == data, || "other bytes were read".into())?;
    link.run(&Wqe::rdma_write_empty(there).signalled())?;
    link.run(&Wqe::rdma_read_empty(there)).map(drop)
}

/// An atomic changes the peer's word and brings back what it was, in this machine's byte order.
pub(super) fn atomics<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const FIRST: u64 = 0x0102_0304_0506_0708;
    let mut link = bench.link(LinkSpec::default())?;
    link.far.memory.write(0, &FIRST.to_ne_bytes());
    let there = link.far.memory.remote(0);
    // An add, a swap that finds another value, and one that finds its own.
    for (which, was, now) in [(0, FIRST, FIRST + 0x10), (1, FIRST + 0x10, FIRST + 0x10), (2, FIRST + 0x10, 99)] {
        let old = local(&link.memory, &link.sq, 0, 8)?;
        let wqe = match which {
            0 => Wqe::atomic_fa(old, there, 0x10),
            1 => Wqe::atomic_cs(old, there, FIRST, 99),
            _ => Wqe::atomic_cs(old, there, FIRST + 0x10, 99),
        };
        post(&mut link.sq, &wqe, "an atomic")?;
        let done = link.done("an atomic")?;
        require((done.why, &done.carried) == (None, &None), || format!("an atomic ended {done:?}"))?;
        let held = (link.memory.read(0, 8), link.far.memory.read(0, 8));
        require(held == (was.to_ne_bytes().to_vec(), now.to_ne_bytes().to_vec()), || format!("atomic {which} left {held:?}"))?;
    }
    Ok(())
}

/// On a pair made with `sq_sig_all`, an answer of 32 bytes or fewer is in the completion, an
/// atomic's big-endian, and the request's own memory is left alone. The flag makes no request
/// here complete.
pub(super) fn answer_in_completion<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const HELD: u64 = 0x0102_0304_0506_0708;
    let mut link = bench.link(LinkSpec {
        sq_sig_all: true,
        ..LinkSpec::default()
    })?;
    let there = link.far.memory.remote(0);
    let data = pattern(64, 6);
    link.far.memory.write(0, &data);
    for bytes in [1, 8, 31, 32, 33, 64] {
        link.memory.write(0, &[0; 64]);
        let own = local(&link.memory, &link.sq, 0, bytes)?;
        post(&mut link.sq, &Wqe::rdma_read(own, there), "a read")?;
        let done = link.done("a read")?;
        let landed = link.memory.read(0, bytes);
        let expected = if bytes <= 32 {
            (Some(data[..bytes].to_vec()), vec![0; bytes])
        } else {
            (None, data[..bytes].to_vec())
        };
        require((&done.carried, &landed) == (&expected.0, &expected.1), || {
            format!("a read of {bytes} bytes ended {done:?}, with {landed:?} in memory")
        })?;
    }
    link.far.memory.write(0, &HELD.to_ne_bytes());
    let old = local(&link.memory, &link.sq, 0, 8)?;
    post(&mut link.sq, &Wqe::atomic_fa(old, there, 1), "an atomic")?;
    let done = link.done("an atomic")?;
    require(done.carried.as_deref() == Some(&HELD.to_be_bytes()), || format!("an atomic ended {done:?}"))?;
    link.post(&Wqe::rdma_write_empty(there)).map_err(|e| Stop::Failed(format!("a write: {e}")))?;
    let silent = link.completion(QUIET);
    require(silent.is_none(), || format!("a write that asked for no completion has one: {silent:?}"))
}

/// Copied bytes of every length land whole and alone, at every place of the queue, rung for and
/// pushed into the register.
pub(super) fn inline_every_length<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    for push in [false, true] {
        let mut link = bench.link(LinkSpec { push, ..LinkSpec::default() })?;
        let there = link.far.memory.remote(0);
        for n in 1..=INLINE as usize {
            let data = pattern(n, n);
            link.far.memory.write(0, &[0xee; 256]);
            link.run(&Wqe::rdma_write_inline(&data, there).signalled())?;
            let landed = link.far.memory.read(0, 256);
            require(landed[..n] == data && landed[n..].iter().all(|b| *b == 0xee), || format!("{n} bytes, pushed: {push}: {landed:?}"))?;
        }
    }
    Ok(())
}
