//! A ring buffer: records from a program on the port to a function of the process.

use core::{cell::RefCell, ops::ControlFlow, time::Duration};

use cleantest_conformance::Stop;
use devlib::lease::Inline;
use devlib_bpf::{RingBuffer, RingBufferSpec, codes};
use worldports::{Clock as _, World as _};

use super::{Bench, failed, maps, same};
use crate::conformance::{Judged, frame::Ask};

/// One record: the queue, the interface and the frame's number.
fn fields(record: &[u8]) -> (u32, u32, u64) {
    let half = |at: usize| record[at..].first_chunk().map_or(u32::MAX, |b| u32::from_ne_bytes(*b));
    let number = record[8..].first_chunk().map_or(u64::MAX, |b| u64::from_ne_bytes(*b));
    (half(0), half(4), number)
}

pub(super) fn records<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let object = bench.loaded()?;
    let on = bench.attached(&object, c"notify")?;
    let clock = bench.armed.world().clock();
    let wrong = RingBufferSpec {
        map: maps::map(bench, &object, c"seen")?,
    };
    let refused = RingBuffer::<_, Inline<fn(&[u8]) -> ControlFlow<()>>>::new(&bench.lib, wrong);
    let refused = refused.err().and_then(|e| e.error().raw_os_error());
    same("a reader of an array", &refused, &Some(codes::EINVAL.get()))?;

    let got = RefCell::new(Vec::new());
    let stop = RefCell::new(false);
    let mut handler = |record: &[u8]| {
        got.borrow_mut().push(fields(record));
        if *stop.borrow() { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
    };
    let spec = RingBufferSpec {
        map: maps::map(bench, &object, c"events")?,
    };
    let mut reader = RingBuffer::new(&bench.lib, spec).map_err(|e| failed("a reader")(&e))?;
    let empty = reader.consume(&bench.lib, &mut handler).map_err(|e| failed("an empty ring")(&e))?;
    let before = clock.now();
    let waited = reader.poll(&bench.lib, 20, &mut handler).map_err(|e| failed("a wait")(&e))?;
    let took = clock.now().saturating_since(before);
    same("an empty ring", &(empty, waited, took >= Duration::from_millis(19)), &(0, 0, true))?;

    let (port, queue) = (bench.port, bench.rig.queue);
    let sent: Vec<_> = (0..5).map(|_| (queue, port, bench.send(Ask::Drop))).collect();
    let until = clock.now() + Duration::from_secs(2);
    let mut given = 0;
    while given < 5 && clock.now() < until {
        given += reader.poll(&bench.lib, 100, &mut handler).map_err(|e| failed("a wait")(&e))?;
    }
    same("the records", &(given, got.take()), &(5, sent.clone()))?;
    let stack: Vec<_> = sent.iter().map(|(_, _, n)| (*n, 0)).collect();
    bench.came("frames told of", &stack, &[])?;

    // A handler that stops is given one record, which is gone, and the rest wait.
    let sent: Vec<_> = (0..3).map(|_| (queue, port, bench.send(Ask::Pass))).collect();
    let _ = bench.cable.stack(3);
    stop.replace(true);
    let one = reader.consume(&bench.lib, &mut handler).map_err(|e| failed("a stop")(&e))?;
    stop.replace(false);
    let rest = reader.consume(&bench.lib, &mut handler).map_err(|e| failed("the rest")(&e))?;
    same("a stop and the rest", &(one, rest, got.take()), &(1, 2, sent))?;
    drop(reader);
    bench.detached(on)
}

/// A full ring keeps what it has and loses what comes; room comes back with each record read.
pub(super) fn full<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    // A record of 16 bytes takes 24, and the last byte of the 4096 stays free.
    const ROOM: u32 = 4095 / 24;
    let object = bench.loaded()?;
    let on = bench.attached(&object, c"notify")?;
    let stats = maps::map(bench, &object, c"stats")?;
    let first = bench.number + 1;
    let half = ROOM / 2 + 5;
    for _ in 0..2 {
        for _ in 0..half {
            bench.send(Ask::Pass);
        }
        let _ = bench.cable.stack(half as usize);
    }
    let counts = || [0, 1].map(|key| maps::value(bench, stats, key).ok().flatten());
    same("records kept and lost", &counts(), &[Some(ROOM.into()), Some(10)])?;
    let mut numbers = Vec::new();
    let mut handler = |record: &[u8]| {
        numbers.push(fields(record).2);
        ControlFlow::Continue(())
    };
    let spec = RingBufferSpec {
        map: maps::map(bench, &object, c"events")?,
    };
    let mut reader = RingBuffer::new(&bench.lib, spec).map_err(|e| failed("a reader")(&e))?;
    reader.consume(&bench.lib, &mut handler).map_err(|e| failed("the records")(&e))?;
    drop(reader);
    same("the oldest are kept", &numbers, &(first..first + u64::from(ROOM)).collect())?;
    bench.send(Ask::Pass);
    let _ = bench.cable.stack(1);
    let counts = [0, 1].map(|key| maps::value(bench, stats, key).ok().flatten());
    same("room after a read", &counts, &[Some(u64::from(ROOM) + 1), Some(10)])?;
    bench.detached(on)
}
