//! The transmit side: what reaches the far end, what the port takes, and when it gives packets
//! back.

use core::time::Duration;
use std::iter;

use cleantest_conformance::{Armed, Stop};

use crate::{
    conformance::{
        bench::{Bench, PATIENCE, QUIET, RING, Running, Shape, require, same},
        far::packet,
        frame::{EVERYBODY, frame},
    },
    model::{Reclaim, SEVERAL_BUFFERS},
};

/// Waits until the card is done with every packet that the far end has.
const DONE: Duration = Duration::from_millis(2);

/// Sends `n` frames, sees them at the far end in order, and waits until the card is done.
fn through<A: Armed>(running: &Running<'_, '_, A>, n: u32, len: usize) -> Result<(), Stop> {
    let numbers = running.sends(n, len)?;
    same("packets taken", numbers.len(), n as usize)?;
    let first = numbers.first().copied().unwrap_or(0);
    let got = running.bench.far_gets(first, numbers.len(), len, PATIENCE)?;
    // A cable carries no frame shorter than 60 bytes.
    let wanted: Vec<_> = numbers.into_iter().map(|n| (n, len.max(60))).collect();
    same("the frames at the far end", got, wanted)?;
    running.bench.rest(DONE);
    Ok(())
}

/// Frames arrive in the order they were handed over, whole; a short one is padded with zeros,
/// and is counted by the bytes the program gave or with its padding, as the driver counts.
pub(super) fn send<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&bench.plain())?;
    let before = bench.stats()?;
    let mut bytes = 0;
    for (n, len) in [(5, 60), (32, 100), (7, 1514), (2, 20)] {
        through(&running, n, len)?;
        let counted = if bench.model.checks_length { len.max(60) } else { len };
        bytes += u64::from(n) * counted as u64;
    }
    let after = bench.stats()?;
    same("frames and bytes counted", (after.opackets - before.opackets, after.obytes - before.obytes), (46, bytes))?;
    running.stop()
}

/// A packet of two buffers arrives as one frame, from a port that was asked to send such.
pub(super) fn chain<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&Shape {
        tx_offloads: SEVERAL_BUFFERS,
        ..bench.plain()
    })?;
    let number = bench.numbers(1).start;
    let whole = frame(EVERYBODY, number, 264);
    let head = packet(&bench.dpdk, bench.pool.as_ptr(), &whole[..64])?;
    let tail = packet(&bench.dpdk, bench.pool.as_ptr(), &whole[64..])?;
    // SAFETY: both packets are the suite's alone.
    let m = unsafe { &mut *head };
    (m.next, m.nb_segs, m.pkt_len) = (tail, 2, 264);
    same("packets taken", running.hand_over(&mut [head]), 1)?;
    same("the frame at the far end", bench.far_gets(number, 1, 264, PATIENCE)?, vec![(number, 264)])?;
    running.stop()
}

/// A frame longer than the MTU is taken and never arrives, and the next one does.
pub(super) fn over_mtu<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&bench.plain())?;
    let before = bench.stats()?.oerrors;
    let long = running.sends(1, 1600)?;
    same("packets taken", long.len(), 1)?;
    let after = running.sends(1, 60)?;
    same("the frames at the far end", bench.far_gets(long[0], 2, 60, QUIET)?, vec![(after[0], 60)])?;
    let errors = bench.stats()?.oerrors - before;
    same("errors counted", errors, u64::from(bench.model.checks_length))?;
    running.stop()
}

/// A burst longer than the ring is taken from the front as far as it fits, and what was taken
/// arrives.
pub(super) fn full_ring<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&bench.plain())?;
    let numbers = running.sends(512, 1500)?;
    let ring = usize::from(RING);
    let fits = match bench.model.reclaim {
        Reclaim::ByCompletion(_) => ring..=ring,
        // A chunk may be sent while the burst still runs.
        Reclaim::WhenShort(chunk) => ring - 1..=ring - 1 + chunk,
    };
    require(fits.contains(&numbers.len()), || format!("{} packets were taken, not {fits:?}", numbers.len()))?;
    let got = bench.far_gets(numbers[0], numbers.len(), 1500, PATIENCE)?;
    let wanted: Vec<_> = numbers.into_iter().map(|n| (n, 1500)).collect();
    same("the frames at the far end", got, wanted)?;
    running.stop()
}

/// Packets that were sent stay out until a later burst by the driver's rule: no time alone
/// gives one back.
pub(super) fn free_order<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&bench.plain())?;
    let still: [usize; 5] = match bench.model.reclaim {
        Reclaim::ByCompletion(_) => [10, 11, 51, 64, 1],
        Reclaim::WhenShort(_) => [10, 11, 51, 115, 116],
    };
    for (n, still) in iter::zip([10, 1, 40, 64, 1], still) {
        through(&running, n, 60)?;
        let out = bench.pool.in_use() as usize - running.held();
        same(&format!("packets out after {n} more"), out, still)?;
    }
    running.stop()
}
