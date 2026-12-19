//! The send queue itself: where it is, how it fills, wraps and fails.

use cleantest_conformance::{Armed, Stop};
use devlib_mlx5dv::abi::{mlx5_cqe_opcode, mlx5_cqe_syndrome, mlx5dv_cq, mlx5dv_obj, mlx5dv_obj_type, mlx5dv_qp};
use devlib_mlx5dv::{PostError, Wqe};

use crate::conformance::link::{DEPTH, LinkSpec, QUIET, receive, require};
use crate::conformance::suite::Bench;

/// The library says where a pair's and a queue's memory is, the same each time, with a place
/// more than the completions the queue was granted.
pub(super) fn found<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (sends, receives) = (bench.queue(&bench.a, DEPTH, None)?, bench.queue(&bench.a, DEPTH, None)?);
    let qp = bench.pair(&bench.a, &sends, &receives, false)?;
    let ask = || -> Result<(mlx5dv_qp, mlx5dv_cq), Stop> {
        let (mut pair, mut queue) = (mlx5dv_qp::default(), mlx5dv_cq::default());
        let mut asked = mlx5dv_obj::default();
        (asked.qp.r#in, asked.qp.out) = (qp.as_ptr(), &raw mut pair);
        (asked.cq.r#in, asked.cq.out) = (sends.as_ptr(), &raw mut queue);
        let both = mlx5dv_obj_type::QP.bits() | mlx5dv_obj_type::CQ.bits();
        // SAFETY: both objects are live and both places valid for a write.
        let code = unsafe { bench.direct.mlx5dv_init_obj(&raw mut asked, both.into()) };
        require(code == 0, || format!("mlx5dv_init_obj answered {code}"))?;
        Ok((pair, queue))
    };
    let ((pair, queue), again) = (ask()?, ask()?);
    let places = |(p, q): &(mlx5dv_qp, mlx5dv_cq)| (p.sq.buf, p.dbrec, p.bf.reg, q.buf, q.dbrec, q.cq_uar);
    require(places(&(pair, queue)) == places(&again), || "asked twice, the library named other places".into())?;
    let sizes = (pair.sq.wqe_cnt, pair.sq.stride, pair.rq.wqe_cnt, pair.rq.stride, pair.bf.size);
    require(sizes == (512, 64, 64, 16, 256), || format!("a pair of {DEPTH} requests has {sizes:?}"))?;
    let entries = (queue.cqe_cnt, queue.cqe_size);
    require(entries == (sends.cqe() + 1, 64), || format!("a queue of {} has {entries:?}", sends.cqe()))?;
    // SAFETY: the record is two words the program may read.
    let record = unsafe { pair.dbrec.cast::<[u32; 2]>().read() };
    require(record == [0, 0], || format!("a fresh pair's record holds {record:?}"))?;
    let mut nothing = mlx5dv_obj::default();
    // SAFETY: no kind is named, so nothing is read.
    let code = unsafe { bench.direct.mlx5dv_init_obj(&raw mut nothing, 0) };
    require(code == 22, || format!("asked of no object, mlx5dv_init_obj answered {code}"))
}

/// Requests of four blocks go round the queue, and round the card's 16-bit count of blocks.
pub(super) fn counters_wrap<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const ROUNDS: u32 = 17_000;
    let mut link = bench.link(LinkSpec { push: true, ..LinkSpec::default() })?;
    let room = link.sq.room();
    let (mut completions, mut next) = (0, 0_u32);
    let mut bytes = [0_u8; 200];
    for i in 0..ROUNDS {
        bytes[..4].copy_from_slice(&i.to_ne_bytes());
        let there = link.far.memory.remote((i as usize % 16) * 200);
        let mut wqe = Wqe::rdma_write_inline(&bytes, there);
        if i % 8 == 7 {
            wqe = wqe.signalled();
        }
        while let Err(e) = link.post(&wqe) {
            require(e == PostError::Full, || format!("write {i}: {e}"))?;
            let done = link.done("a write")?;
            // The one block before the next signalled request's end: the eighth of each eight.
            next = next.wrapping_add(if completions == 0 { 28 } else { 32 });
            require(done.why.is_none() && u32::from(done.block) == next & 0xffff, || format!("expected block {}: {done:?}", next & 0xffff))?;
            completions += 1;
        }
    }
    while completions < ROUNDS / 8 {
        let done = link.done("a write")?;
        require(done.why.is_none(), || format!("{done:?}"))?;
        completions += 1;
    }
    require(link.completion(QUIET).is_none(), || "more completions than were asked for".into())?;
    require(link.sq.room() == room, || format!("{} blocks of {room} came back", link.sq.room()))?;
    for i in ROUNDS - 16..ROUNDS {
        let last = link.far.memory.read((i as usize % 16) * 200, 4);
        require(last == i.to_ne_bytes(), || format!("write {i} is not the last at its place"))?;
    }
    Ok(())
}

/// A queue whose every block is taken takes no more, though each request was done, until a
/// completion is given back.
pub(super) fn full<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut link = bench.link(LinkSpec::default())?;
    let there = link.far.memory.remote(0);
    let room = link.sq.room();
    let write = Wqe::rdma_write_inline(&[1; 8], there);
    for i in 1..=room {
        let wqe = if i == room { write.signalled() } else { write };
        link.post(&wqe).map_err(|e| Stop::Failed(format!("write {i} of {room}: {e}")))?;
    }
    let over = link.post(&write);
    require(over == Err(PostError::Full), || format!("a write past the last block: {over:?}"))?;
    link.done("the last write")?;
    require(link.sq.room() == room, || format!("{} blocks of {room} came back", link.sq.room()))?;
    link.run(&write.signalled()).map(drop)
}

/// A request the peer refuses says why, and each one after it has a completion that says it was
/// flushed, though none asked for one.
pub(super) fn failure_flushes<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut link = bench.link(LinkSpec::default())?;
    let room = link.sq.room();
    let mut nowhere = link.far.memory.remote(0);
    nowhere.rkey ^= 0xff00;
    let failed = |e: PostError| Stop::Failed(format!("not posted: {e}"));
    // A send with no receive to go into, close behind a refused request, hides the refusal.
    for _ in 0..3 {
        receive(link.b, &link.far.qp, &link.far.memory, 0, 256)?;
    }
    link.post(&Wqe::rdma_write_inline(&[1; 8], nowhere)).map_err(failed)?;
    for _ in 0..3 {
        link.post(&Wqe::send_inline(&[2; 100])).map_err(failed)?;
    }
    let first = link.done("the refused write")?;
    let says = (first.opcode, first.why, first.block);
    require(says == (mlx5_cqe_opcode::REQ_ERR, Some(mlx5_cqe_syndrome::REMOTE_ACCESS_ERR), 0), || {
        format!("the refused write ended {first:?}")
    })?;
    for block in [1, 3, 5] {
        let done = link.done("a request after it")?;
        require((done.why, done.block) == (Some(mlx5_cqe_syndrome::WR_FLUSH_ERR), block), || {
            format!("the request at block {block} ended {done:?}")
        })?;
    }
    require(link.completion(QUIET).is_none(), || "more completions than requests".into())?;
    require(link.sq.room() == room, || format!("{} blocks of {room} came back", link.sq.room()))?;
    // A pair in error flushes what is posted to it from here on as well.
    link.post(&Wqe::send_inline(&[2; 8])).map_err(failed)?;
    let late = link.done("a request posted to a pair in error")?;
    require(late.why == Some(mlx5_cqe_syndrome::WR_FLUSH_ERR), || format!("it ended {late:?}"))
}

/// A post the world refuses wrote nothing and rang nothing.
pub(super) fn post_refused<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut link = bench.link(LinkSpec::default())?;
    let there = link.far.memory.remote(0);
    let room = link.sq.room();
    bench.armed.refuse_next("mlx5dv.post", "ENOMEM");
    let refused = link.post(&Wqe::rdma_write_inline(&[9; 8], there).signalled());
    require(refused == Err(PostError::Full), || format!("a refused post answered {refused:?}"))?;
    require(link.sq.room() == room, || "a refused post took room".into())?;
    require(link.completion(QUIET).is_none(), || "a refused post completed".into())?;
    link.run(&Wqe::rdma_write_inline(&[1; 8], there).signalled())?;
    require(link.far.memory.read(0, 8) == [1; 8], || "the next write did not land".into())
}
