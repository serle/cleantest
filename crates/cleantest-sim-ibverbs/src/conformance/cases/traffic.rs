//! What a healthy connection does.

use core::ptr;

use cleantest_conformance::{Armed, Stop};
use devlib::lease::Ended;
use devlib_ibverbs::CardBuffer;
use devlib_ibverbs::abi::{ibv_access_flags, ibv_qp_state, ibv_send_flags, ibv_send_wr, ibv_send_wr_rdma, ibv_wc_opcode, ibv_wc_status, ibv_wr_opcode};

use crate::conformance::link::{DEPTH, LinkSpec, QUIET, require};
use crate::conformance::memory::Lent;
use crate::conformance::suite::Bench;

const OK: ibv_wc_status = ibv_wc_status::SUCCESS;

/// The bytes of message `n`.
pub(super) fn pattern(n: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| i.to_le_bytes()[0] ^ n.wrapping_mul(0x5b).wrapping_add(1)).collect()
}

/// Eight sends into eight receives: both sides' completions come in posting order, and the
/// bytes are the ones sent.
pub(super) fn send_recv<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const LEN: usize = 256;
    let link = bench.link(LinkSpec::default())?;
    for n in 0..8 {
        link.b.recv(link.b.memory.lend(n * LEN, LEN))?;
    }
    for n in 0..8_u8 {
        let at = usize::from(n) * LEN;
        link.a.memory.write(at, &pattern(n, LEN));
        link.a.send(link.a.memory.lend(at, LEN))?;
    }
    for n in 0..8_u8 {
        let at = usize::from(n) * LEN;
        let (lent, sent) = link.a.expect("a send", OK)?;
        require(lent.addr == link.a.memory.lend(at, LEN).addr, || format!("send {n} did not complete in posting order"))?;
        require(sent.wc.opcode == ibv_wc_opcode::SEND, || format!("a send completed as {:?}", sent.wc.opcode))?;
        let (lent, got) = link.b.expect("a receive", OK)?;
        require(lent.addr == link.b.memory.lend(at, LEN).addr, || format!("receive {n} did not complete in posting order"))?;
        require((got.wc.opcode, got.wc.byte_len, got.ended) == (ibv_wc_opcode::RECV, 256, Ended::Device), || {
            format!("receive {n}: {got:?}")
        })?;
        require(link.b.memory.read(at, LEN) == pattern(n, LEN), || format!("message {n} arrived changed"))?;
    }
    Ok(())
}

/// A write lands with no completion at the peer, one with an immediate word ends a receive that
/// has no memory, and a read brings the peer's bytes back.
pub(super) fn write_and_read<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const LEN: usize = 4096;
    let link = bench.link(LinkSpec::default())?;
    let (a, b) = (&link.a, &link.b);
    let at = |from: usize| (b.memory.mr.iova() + from as u64, b.memory.mr.rkey());
    a.memory.write(0, &pattern(1, LEN));
    b.recv_nothing()?;
    a.remote(ibv_wr_opcode::RDMA_WRITE, a.memory.lend(0, LEN), at(0), 0)?;
    a.expect("a write", OK)?;
    b.expect_none("a write tells the peer nothing")?;
    require(b.memory.read(0, LEN) == pattern(1, LEN), || "the write did not land".into())?;

    // The word crosses in network order.
    let word = 7_u32.to_be();
    let with_word = ibv_wr_opcode::RDMA_WRITE_WITH_IMM;
    a.remote(with_word, a.memory.lend(0, LEN), at(LEN), word)?;
    a.expect("a write with an immediate word", OK)?;
    let (_, got) = b.expect("the receive an immediate word ends", OK)?;
    require((got.wc.opcode, got.wc.imm_data) == (ibv_wc_opcode::RECV_RDMA_WITH_IMM, word), || {
        format!("the immediate word arrived as {got:?}")
    })?;

    b.memory.write(2 * LEN, &pattern(2, LEN));
    a.remote(ibv_wr_opcode::RDMA_READ, a.memory.lend(LEN, LEN), at(2 * LEN), 0)?;
    a.expect("a read", OK)?;
    require(a.memory.read(LEN, LEN) == pattern(2, LEN), || "the read brought other bytes".into())
}

/// A read of no bytes under key 0 succeeds where the peer's pair allows reads.
pub(super) fn zero_length_read<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let link = bench.link(LinkSpec {
        pair_access: ibv_access_flags::REMOTE_READ,
        ..LinkSpec::default()
    })?;
    link.a.remote(ibv_wr_opcode::RDMA_READ, Lent::NOTHING, (0, 0), 0)?;
    link.a.expect("a read of no bytes", OK).map(drop)
}

/// A write of no bytes under key 0 succeeds and takes none of the peer's receives. Where the
/// peer's pair does not allow writes, a provider that checks that refuses it and the peer's
/// pair ends; one that does not lets it through.
pub(super) fn keepalive<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let write = ibv_wr_opcode::RDMA_WRITE;
    let link = bench.link(LinkSpec::default())?;
    link.b.recv(link.b.memory.lend(0, 64))?;
    for _ in 0..3 {
        link.a.remote(write, Lent::NOTHING, (0, 0), 0)?;
        link.a.expect("a write of no bytes", OK)?;
    }
    link.b.expect_none("a write of no bytes takes no receive")?;
    link.a.send(link.a.memory.lend(0, 64))?;
    link.b.expect("the receive, still there", OK)?;
    drop(link);

    let link = bench.link(LinkSpec {
        pair_access: ibv_access_flags::REMOTE_READ,
        ..LinkSpec::default()
    })?;
    link.a.remote(write, Lent::NOTHING, (0, 0), 0)?;
    let (_, record) = link.a.completed("a write of no bytes")?;
    let status = record.wc.status;
    let peer = link.b.state(&bench.verbs)?;
    let facts = bench.facts(|| format!("{status:?}, the peer's pair {peer:?}"))?;
    let want = if facts.checks_pair_access {
        (ibv_wc_status::REM_INV_REQ_ERR, ibv_qp_state::ERR)
    } else {
        (OK, ibv_qp_state::RTS)
    };
    require((status, peer) == want, || format!("without the grant: {status:?}, the peer's pair {peer:?}, not {want:?}"))
}

/// Requests that ask for no completion keep their places in the queue until a later one that
/// asks is polled: with none, the queue fills, and the next post answers `ENOMEM` and names the
/// request it stopped at.
pub(super) fn unsignalled_retire<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const ENOMEM: i32 = 12;
    // How many more a queue may take past the size its provider says it has.
    const DEEPEST: u32 = 4096;
    let link = bench.link(LinkSpec::default())?;
    let a = &link.a;
    let (to, rkey) = (link.b.memory.mr.iova(), link.b.memory.mr.rkey());
    // Posts one write that asks for no completion: the code, and whether `bad` names it.
    let post = || {
        let mut sge = CardBuffer::sge(&a.memory.lend(0, 64));
        let mut wr = ibv_send_wr {
            sg_list: &raw mut sge,
            num_sge: 1,
            opcode: ibv_wr_opcode::RDMA_WRITE,
            send_flags: ibv_send_flags::default().bits(),
            ..Default::default()
        };
        wr.wr.rdma = ibv_send_wr_rdma { remote_addr: to, rkey };
        let mut bad = ptr::null_mut();
        let at = &raw mut wr;
        // SAFETY: the pair is live; the request's one piece is registered memory that outlives
        // the pair; and it asks for no completion, so the ledger need not know of it.
        let code = unsafe { a.side.ops.post_send(a.qp().as_ptr(), at, &raw mut bad) };
        (code, ptr::eq(bad, at))
    };
    for _ in 1..DEPTH {
        let (code, _) = post();
        require(code == 0, || format!("an unsignalled write: {code}"))?;
    }
    a.remote(ibv_wr_opcode::RDMA_WRITE, a.memory.lend(64, 64), (to, rkey), 0)?;
    let (lent, _) = a.expect("the one signalled write", OK)?;
    require(lent.addr == a.memory.lend(64, 64).addr, || "another request's completion".into())?;
    a.expect_none("the others asked for none")?;

    // A provider may give a deeper queue than was asked for; its size is the pair's.
    let depth = a.qp().cap().max_send_wr;
    for n in 0..depth {
        let (code, _) = post();
        require(code == 0, || format!("write {n} of {depth} after the queue retired: {code}"))?;
    }
    let full = (0..DEEPEST).map(|_| post()).enumerate().find(|(_, (code, _))| *code != 0);
    require(matches!(full, Some((_, (ENOMEM, true)))), || {
        format!("a full queue of {depth} answered {full:?}, not ENOMEM at the request")
    })?;
    // The writes have ended by now, and still hold their places.
    a.pause(QUIET);
    let later = post();
    require(later == (ENOMEM, true), || format!("a queue of ended, unpolled requests answered {later:?}, not ENOMEM"))
}
