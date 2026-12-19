//! The completion queue's channel, and a queue nobody empties.

use core::ptr;
use core::time::Duration;

use cleantest_conformance::{Armed, Stop};
use devlib_ibverbs::Concerns;
use devlib_ibverbs::abi::ibv_event_type;
use devlib_mlx5dv::{Arm, Remote, Wqe};
use worldports::{Clock as _, World};

use crate::conformance::link::{Link, LinkSpec, PATIENCE, QUIET, require};
use crate::conformance::suite::Bench;

/// Takes the one event of a readable channel, acknowledges it, and counts it.
fn take<A: Armed>(bench: &Bench<'_, A>, link: &mut Link<'_, A::World>) -> Result<(), Stop> {
    let (mut of, mut word) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: the channel is live and readable, and both places are valid for a write.
    let code = unsafe { bench.verbs.ibv_get_cq_event(link.channel.as_ptr(), &raw mut of, &raw mut word) };
    require(code == 0 && ptr::eq(of, link.cq.as_ptr()), || format!("ibv_get_cq_event answered {code}, for another queue or none"))?;
    // SAFETY: one event of this live queue was taken, and is acknowledged once.
    unsafe { bench.verbs.ibv_ack_cq_events(of, 1) };
    link.cq.event_taken();
    Ok(())
}

fn post<W: World>(link: &mut Link<'_, W>, there: Remote) -> Result<(), Stop> {
    let wqe = Wqe::rdma_write_inline(&[1; 4], there).signalled();
    link.post(&wqe).map_err(|e| Stop::Failed(format!("not posted: {e}")))
}

/// An armed queue tells its channel once, and again when it is armed after the event was
/// counted; armed for solicited completions, of a failure and of no plain success.
pub(super) fn arm_once<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut link = bench.link(LinkSpec::default())?;
    let there = link.far.memory.remote(0);
    // More rounds than the two bits the card counts events in.
    for round in 0..6 {
        link.cq.arm(Arm::Next);
        require(!link.told(QUIET)?, || format!("round {round}: an event with no completion"))?;
        post(&mut link, there)?;
        require(link.told(PATIENCE)?, || format!("round {round}: no event"))?;
        take(bench, &mut link)?;
        link.done("what the event was for")?;
        post(&mut link, there)?;
        require(!link.told(QUIET)?, || format!("round {round}: an event nobody asked for"))?;
        link.done("the second write")?;
    }
    link.cq.arm(Arm::Solicited);
    post(&mut link, there)?;
    require(!link.told(QUIET)?, || "an event of a completion that was not solicited".into())?;
    link.done("the write nobody was told of")?;
    post(&mut link, Remote { iova: 0, rkey: 0 })?;
    require(link.told(PATIENCE)?, || "no event of a failure".into())?;
    take(bench, &mut link)
}

/// A queue armed while a completion waits in it tells of that one at once, and not again of the
/// same one; after it was taken, of the next.
pub(super) fn arm_over_waiting<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut link = bench.link(LinkSpec::default())?;
    let there = link.far.memory.remote(0);
    post(&mut link, there)?;
    require(!link.told(QUIET)?, || "an event of a queue never armed".into())?;
    link.cq.arm(Arm::Next);
    require(link.told(PATIENCE)?, || "no event of the completion that waits".into())?;
    take(bench, &mut link)?;
    link.cq.arm(Arm::Next);
    require(!link.told(QUIET)?, || "a second event of one completion".into())?;
    link.done("the write")?;
    post(&mut link, there)?;
    require(link.told(PATIENCE)?, || "no event of the next completion".into())?;
    take(bench, &mut link)
}

/// A queue nobody empties overruns, and the device says so.
pub(super) fn overrun<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut link = bench.link(LinkSpec { cqe: 4, ..LinkSpec::default() })?;
    let there = link.far.memory.remote(0);
    for _ in 0..15 {
        post(&mut link, there)?;
    }
    let ours = Concerns::Cq(link.cq.as_ptr());
    let device = bench.a.pd.device();
    let w = bench.armed.world();
    let next = |within: Duration| {
        let event = w.spin_poll_by(w.clock().now() + within, || device.next_async_event(&bench.verbs).transpose());
        event.transpose().map_err(|e| Stop::Failed(format!("the events were not read: {e}")))
    };
    while let Some(event) = next(PATIENCE)? {
        if (event.kind, event.concerns) == (ibv_event_type::CQ_ERR, ours) {
            while next(Duration::from_millis(50))?.is_some() {}
            return Ok(());
        }
    }
    Err(Stop::Failed("an overrun queue raised no CQ_ERR".into()))
}
