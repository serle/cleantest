//! What a connection does when something is wrong.

use core::time::Duration;

use cleantest_conformance::{Armed, Stop};
use devlib::lease::Ended;
use devlib_ibverbs::abi::{ibv_access_flags, ibv_event_type, ibv_qp_state, ibv_wc_status, ibv_wr_opcode};
use devlib_ibverbs::{Concerns, DeadPeer};
use worldports::{Clock, World};

use crate::conformance::cases::traffic::pattern;
use crate::conformance::link::{LinkSpec, PATIENCE, QUIET, require};
use crate::conformance::memory::Lent;
use crate::conformance::suite::Bench;

const OK: ibv_wc_status = ibv_wc_status::SUCCESS;
/// How far outside the samples a dead peer may be found, as a fraction of them: a timer of the
/// card's own, and the host's delay in polling.
const SLACK: u32 = 4;

/// The timer and the retries at which a dead peer was timed, the quickest first; the default
/// connection's where the provider was not.
fn timed<A: Armed>(bench: &Bench<'_, A>) -> Option<DeadPeer> {
    bench.facts(String::new).ok()?.dead_peer.first().copied()
}

/// Whether `took` is near the samples from `least` to `most`.
fn near(took: Duration, (least, most): (Duration, Duration)) -> bool {
    (least - least / SLACK..=most + most / SLACK).contains(&took)
}

/// Whether the world's clock goes on while a thread only computes, as a machine's does and a
/// scheduled run's does not.
fn runs_free<A: Armed>(bench: &Bench<'_, A>) -> bool {
    let clock = bench.a.ops.world().clock();
    let start = clock.now();
    (0..1000).any(|_| clock.now() != start)
}

/// Requires that what `attempt` times is near `window`.
///
/// The time is read when the thread sees the completion, so on a clock that runs free a thread
/// the system held back reads too long, and is asked again for as long as `TRYING`: the quickest
/// is the card's own time. No time may be too short, and where the clock waits for the program
/// the first is the card's.
fn in_time(free: bool, window: (Duration, Duration), what: &str, mut attempt: impl FnMut() -> Result<Duration, Stop>) -> Result<(), Stop> {
    const TRYING: Duration = Duration::from_secs(10);
    let (mut quickest, mut tried) = (Duration::MAX, Duration::ZERO);
    loop {
        let took = attempt()?;
        quickest = quickest.min(took);
        tried += took;
        if near(quickest, window) {
            return Ok(());
        }
        if !free || quickest < window.0 || tried >= TRYING {
            return Err(Stop::Failed(format!("{what} took {quickest:?} at the quickest, not {window:?}")));
        }
    }
}

fn toward_the_dead(timed: Option<DeadPeer>) -> LinkSpec {
    let plain = LinkSpec::default();
    LinkSpec {
        timeout: timed.map_or(plain.timeout, |t| t.timeout),
        retry_cnt: timed.map_or(plain.retry_cnt, |t| t.retry_cnt),
        ..plain
    }
}

/// With the peer's pair gone, the first send ends `RETRY_EXC_ERR` in the provider's time, and
/// every other request is flushed: each queue in its posting order. A request posted once
/// the library was asked for the pair's state is flushed too.
pub(super) fn flush_order<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let timed = timed(bench);
    let Some(DeadPeer { least, most, .. }) = timed else {
        return flushed(bench, timed).map(drop);
    };
    in_time(runs_free(bench), (least, most), "finding a dead peer", || flushed(bench, timed))
}

/// Runs [`flush_order`]'s requests once, and returns how long the dead peer took to be found.
fn flushed<A: Armed>(bench: &Bench<'_, A>, timed: Option<DeadPeer>) -> Result<Duration, Stop> {
    let mut link = bench.link(toward_the_dead(timed))?;
    link.b.destroy()?;
    let a = &link.a;
    let place = |n: usize| a.memory.lend(n * 64, 64);
    for n in 0..4 {
        a.recv(place(n))?;
    }
    let start = a.now();
    for n in 4..10 {
        a.send(place(n))?;
    }
    // Each queue's completions are in its own order; how the two mix is the provider's.
    let (mut sends, mut receives) = (4, 0);
    let mut took = Duration::ZERO;
    for _ in 0..10 {
        let (lent, record) = a.completed("a request to a dead peer")?;
        let next = if lent.addr >= place(4).addr { &mut sends } else { &mut receives };
        require(lent.addr == place(*next).addr, || format!("request {next} did not complete in its queue's order"))?;
        let want = if *next == 4 {
            took = a.now().saturating_since(start);
            (ibv_wc_status::RETRY_EXC_ERR, Ended::Device)
        } else {
            (ibv_wc_status::WR_FLUSH_ERR, Ended::Flushed)
        };
        require((record.wc.status, record.ended) == want, || format!("request {next} ended {record:?}, not {want:?}"))?;
        *next += 1;
    }
    let state = a.state(&bench.verbs)?;
    require(state == ibv_qp_state::ERR, || format!("the pair is {state:?} after its error"))?;
    // The library knows the state now, so later sends are flushed too.
    for n in 10..12 {
        a.send(place(n))?;
        let (lent, _) = a.expect("a send after the error", ibv_wc_status::WR_FLUSH_ERR)?;
        require(lent.addr == place(n).addr, || format!("send {n} was not flushed in its turn"))?;
    }
    Ok(took)
}

/// Whether the error of a dead peer comes with an asynchronous event, and which; and whether a
/// send posted after it, with nobody having asked for the pair's state, is flushed.
pub(super) fn dead_peer_event<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut link = bench.link(toward_the_dead(timed(bench)))?;
    link.b.destroy()?;
    let a = &link.a;
    a.remote(ibv_wr_opcode::RDMA_WRITE, Lent::NOTHING, (0, 0), 0)?;
    a.expect("a write of no bytes to a dead peer", ibv_wc_status::RETRY_EXC_ERR)?;
    let ours = Concerns::Qp(a.qp().as_ptr());
    let seen = a.event_by(&bench.verbs, QUIET)?;
    let facts = bench.facts(|| format!("{seen:?}"))?;
    require(seen.map(|e| (e.kind, e.concerns)) == facts.dead_peer_event.map(|kind| (kind, ours)), || {
        format!("the event was {seen:?}, not {:?}", facts.dead_peer_event)
    })?;
    a.send(a.memory.lend(0, 64))?;
    let late = a.completion(QUIET)?.map(|(_, record)| record.wc.status);
    let want = facts.flushes_after_error.then_some(ibv_wc_status::WR_FLUSH_ERR);
    require(late == want, || format!("a send posted after the error ended {late:?}, not {want:?}"))
}

/// A send that finds no receive until its retries run out ends the connection, with the
/// provider's status and in its time.
pub(super) fn no_receive<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let refused = || {
        let link = bench.link(LinkSpec { rnr_retry: 3, ..LinkSpec::default() })?;
        let start = link.a.now();
        link.a.send(link.a.memory.lend(0, 64))?;
        let (_, record) = link.a.completed("a send with no receive")?;
        let took = link.a.now().saturating_since(start);
        let seen = (record.wc.status, record.wc.vendor_err);
        require(seen.0 != OK, || "a send with no receive succeeded".into())?;
        let state = link.a.state(&bench.verbs)?;
        require(state == ibv_qp_state::ERR, || format!("the pair is {state:?} after {seen:?}"))?;
        let want = bench.facts(|| format!("{seen:?} in {took:?}"))?.no_receive;
        require(seen == want, || format!("a send with no receive ended {seen:x?}, not {want:x?}"))?;
        Ok(took)
    };
    let Ok(facts) = bench.facts(String::new) else {
        return refused().map(drop);
    };
    in_time(runs_free(bench), facts.no_receive_took, "three retries", refused)
}

/// On a connection told to try once and no more, a request to a dead peer fails in the
/// provider's time, or never: then nothing but a timer of the program's own finds the peer dead.
pub(super) fn retry_zero<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    for timeout in [8, 14] {
        let what = format!("timeout {timeout}: a dead peer, never retried,");
        let unretried = || {
            let mut link = bench.link(LinkSpec {
                timeout,
                retry_cnt: 0,
                ..LinkSpec::default()
            })?;
            link.b.destroy()?;
            let a = &link.a;
            let start = a.now();
            a.remote(ibv_wr_opcode::RDMA_WRITE, Lent::NOTHING, (0, 0), 0)?;
            let seen = a.completion(Duration::from_secs(1))?.map(|(_, record)| record.wc.status);
            let took = a.now().saturating_since(start);
            let want = bench.measured(|| format!("{seen:?} in {took:?}"))?.unretried;
            let as_measured = match (seen, want) {
                (None, None) => {
                    // For as long as nobody would wait, and not only for the second above.
                    a.pause(PATIENCE);
                    a.completion(Duration::ZERO)?.is_none()
                }
                (seen, want) => seen == want.map(|_| ibv_wc_status::RETRY_EXC_ERR),
            };
            require(as_measured, || format!("{what} ended {seen:?} in {took:?}, not {want:?}"))?;
            Ok(took)
        };
        match bench.measured(String::new).ok().and_then(|m| m.unretried) {
            Some(samples) => in_time(runs_free(bench), samples, &what, unretried)?,
            None => unretried().map(drop)?,
        }
    }
    Ok(())
}

/// A write under a key the peer never gave is refused and changes nothing. One under a good
/// key, to a pair that does not allow writes, is refused where the provider checks that.
pub(super) fn remote_access<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let write = ibv_wr_opcode::RDMA_WRITE;
    let link = bench.link(LinkSpec::default())?;
    let (a, b) = (&link.a, &link.b);
    a.memory.write(0, &pattern(1, 64));
    let (to, rkey) = (b.memory.mr.iova(), b.memory.mr.rkey());
    a.remote(write, a.memory.lend(0, 64), (to, rkey ^ 0x55), 0)?;
    a.expect("a write under a key never given", ibv_wc_status::REM_ACCESS_ERR)?;
    require(b.memory.read(0, 64) == [0; 64], || "the refused write landed".into())?;
    drop(link);

    let link = bench.link(LinkSpec {
        pair_access: ibv_access_flags::LOCAL_WRITE,
        ..LinkSpec::default()
    })?;
    let (a, b) = (&link.a, &link.b);
    a.memory.write(0, &pattern(1, 64));
    let to = (b.memory.mr.iova(), b.memory.mr.rkey());
    a.remote(write, a.memory.lend(0, 64), to, 0)?;
    let (_, record) = a.completed("a write to a pair that allows none")?;
    let landed = b.memory.read(0, 64) == pattern(1, 64);
    let seen = (record.wc.status, landed);
    let facts = bench.facts(|| format!("{seen:?}"))?;
    let want = if facts.checks_pair_access { (ibv_wc_status::REM_INV_REQ_ERR, false) } else { (OK, true) };
    require(seen == want, || format!("a write to a pair that allows none: (status, landed) {seen:?}, not {want:?}"))
}

/// Memory registered for reading alone is not written: by a read's answer, nor by a receive.
pub(super) fn read_only<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let spec = LinkSpec {
        memory_access: ibv_access_flags::REMOTE_READ,
        ..LinkSpec::default()
    };
    let before = pattern(3, 4096);
    let link = bench.link(spec)?;
    let (a, b) = (&link.a, &link.b);
    a.memory.write(0, &before);
    let from = (b.memory.mr.iova(), b.memory.mr.rkey());
    a.remote(ibv_wr_opcode::RDMA_READ, a.memory.lend(0, 4096), from, 0)?;
    let (_, record) = a.completed("a read into read-only memory")?;
    require(a.memory.read(0, 4096) == before, || "a read's answer wrote read-only memory".into())?;
    require(record.wc.status != OK, || "a read into read-only memory succeeded".into())?;
    drop(link);

    let link = bench.link(spec)?;
    let (a, b) = (&link.a, &link.b);
    b.memory.write(0, &before);
    b.recv(b.memory.lend(0, 4096))?;
    a.send(a.memory.lend(0, 4096))?;
    let (_, record) = b.completed("a receive into read-only memory")?;
    require(b.memory.read(0, 4096) == before, || "a receive wrote read-only memory".into())?;
    require(record.wc.status != OK, || "a receive into read-only memory succeeded".into())
}

/// A completion queue given more completions than it holds reports `CQ_ERR`, once nobody reads
/// it: the completions are lost, and nothing else says so.
pub(super) fn cq_overrun<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let link = bench.link(LinkSpec { cqe: 4, ..LinkSpec::default() })?;
    let a = &link.a;
    let cq = a.done.cq();
    require(cq.cqe() < 15, || format!("a queue asked for 4 holds {}", cq.cqe()))?;
    let to = (link.b.memory.mr.iova(), link.b.memory.mr.rkey());
    for _ in 0..15 {
        a.remote(ibv_wr_opcode::RDMA_WRITE, a.memory.lend(0, 64), to, 0)?;
    }
    let ours = Concerns::Cq(cq.as_ptr());
    let until = a.now() + PATIENCE;
    while let Some(event) = a.event_by(&bench.verbs, until.saturating_since(a.now()))? {
        if (event.kind, event.concerns) == (ibv_event_type::CQ_ERR, ours) {
            // What else it raises is the provider's, and is not left for the next case.
            while a.event_by(&bench.verbs, Duration::from_millis(50))?.is_some() {}
            return Ok(());
        }
    }
    Err(Stop::Failed("an overrun queue raised no CQ_ERR".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: (Duration, Duration) = (Duration::from_millis(6), Duration::from_millis(7));

    /// Times `ms` in turn, and returns how it ended and how many were asked for.
    fn timed_in(free: bool, ms: &[u64]) -> (bool, usize) {
        let mut asked = 0;
        let end = in_time(free, WINDOW, "it", || {
            asked += 1;
            Ok(Duration::from_millis(ms[(asked - 1).min(ms.len() - 1)]))
        });
        (end.is_ok(), asked)
    }

    #[test]
    fn a_long_time_is_asked_again_only_where_the_clock_runs_free() {
        assert_eq!(timed_in(true, &[20, 9, 7]), (true, 3));
        assert_eq!(timed_in(false, &[20, 9, 7]), (false, 1));
    }

    #[test]
    fn a_short_time_fails_at_once_and_one_always_long_fails_in_the_end() {
        assert_eq!(timed_in(true, &[20, 3, 7]), (false, 2));
        assert_eq!(timed_in(true, &[1000]), (false, 10));
    }
}
