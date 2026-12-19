//! Streams, the words and calls queued on them, and events.

use core::{
    ffi::{c_int, c_uint, c_void},
    time::Duration,
};

use cleantest_sim::{
    device::{Card, Want},
    provider::{Provider, fake},
};
use devlib_cuda as cuda;
use devlib_cuda::abi::{CUdeviceptr, CUevent, CUhostFn, CUresult, CUstream, CUstreamBatchMemOpParams, CUstreamBatchMemOpType, CUstreamCallback};

use super::{Answer, INVALID_HANDLE, INVALID_VALUE, Kind, NOT_READY, OK, Refused, caller, enter, gone, handle, healthy, no, number, object, put, until, working};
use crate::{
    gpu::{Call, Event, Function, Gpu, Op, Stream},
    model::{BATCH, QUEUE},
};

/// The stream a handle names, and its card: the context's own for a null one.
pub(super) fn stream(e: &Provider<'_>, on: CUstream, call: &str) -> Result<(Card<Gpu>, u64), Refused> {
    let (context, card) = working(e, call)?;
    if !on.is_null() {
        let (id, card) = object(e, on, Kind::Stream, call)?;
        return Ok((card, id));
    }
    let own = e.card(card, |gpu, _| gpu.contexts.get(&context).map(|c| c.stream));
    own.map(|id| (card, id)).ok_or(no(CUresult::INVALID_CONTEXT))
}

/// Queues `op` on a stream, waiting for room in it first. Answers how much it was given since it
/// was made.
pub(super) fn submit(e: &Provider<'_>, on: CUstream, call: &str, op: Op) -> Result<(Card<Gpu>, u64, u64), Refused> {
    let (card, id) = stream(e, on, call)?;
    if !matches!(op, Op::Call(_)) {
        until(e, card, call, |gpu, _| gpu.streams.get(&id).is_none_or(|s| s.entries() < QUEUE).then_some(()))?;
    }
    let given = e.card(card, |gpu, out| {
        gpu.push(id, op, out);
        gpu.streams.get(&id).map_or(0, Stream::given)
    });
    Ok((card, id, given))
}

/// Waits until stream `id` has ended its first `given` pieces.
pub(super) fn finished(e: &Provider<'_>, card: Card<Gpu>, id: u64, given: u64, call: &str) -> Result<(), Refused> {
    until(e, card, call, |gpu, _| gpu.streams.get(&id).is_none_or(|s| s.ended() >= given).then_some(()))
}

#[fake(entry = cuda::cuStreamCreate)]
pub(super) unsafe extern "C" fn cuStreamCreate(e: &Provider<'_>, phStream: *mut CUstream, Flags: c_uint) -> Result<CUresult, Refused> {
    // SAFETY: the caller's place for the stream.
    unsafe { create(e, phStream, Flags, "cuStreamCreate") }
}

/// A priority outside the card's range is taken as the nearest in it, and none changes an order
/// here.
#[fake(entry = cuda::cuStreamCreateWithPriority)]
pub(super) unsafe extern "C" fn cuStreamCreateWithPriority(e: &Provider<'_>, phStream: *mut CUstream, flags: c_uint, _: c_int) -> Result<CUresult, Refused> {
    // SAFETY: the caller's place for the stream.
    unsafe { create(e, phStream, flags, "cuStreamCreateWithPriority") }
}

/// # Safety
///
/// `into` is null or valid for the write.
unsafe fn create(e: &Provider<'_>, into: *mut CUstream, flags: c_uint, call: &str) -> Answer {
    let (context, card) = working(e, call)?;
    if flags > 1 || into.is_null() {
        return Err(INVALID_VALUE);
    }
    let id = number(e, Kind::Stream, card);
    e.card(card, |gpu, _| gpu.streams.insert(id, Stream::new(context, false, flags & 1 == 0)));
    // SAFETY: the caller's.
    unsafe { put(into, handle(id)) }
}

/// Destroys a stream, and waits for nothing: what it was given still runs, its calls included.
#[fake(entry = cuda::cuStreamDestroy_v2, on = hStream)]
pub(super) extern "C" fn cuStreamDestroy_v2(e: &Provider<'_>, hStream: CUstream) -> Result<CUresult, Refused> {
    if hStream.is_null() {
        working(e, "cuStreamDestroy")?;
        return Err(INVALID_HANDLE);
    }
    let (card, id) = stream(e, hStream, "cuStreamDestroy")?;
    e.card(card, |gpu, out| gpu.destroy_stream(id, out));
    gone(e, id);
    Ok(OK)
}

#[fake(entry = cuda::cuStreamQuery, on = hStream)]
pub(super) extern "C" fn cuStreamQuery(e: &Provider<'_>, hStream: CUstream) -> Result<CUresult, Refused> {
    let (card, id) = stream(e, hStream, "cuStreamQuery")?;
    let idle = e.card(card, |gpu, _| {
        let idle = gpu.streams.get(&id).is_none_or(Stream::is_idle);
        if idle {
            gpu.memory.publish();
        }
        idle
    });
    if idle {
        return Ok(OK);
    }
    e.nothing_yet();
    Err(NOT_READY)
}

#[fake(entry = cuda::cuStreamSynchronize, on = hStream)]
pub(super) extern "C" fn cuStreamSynchronize(e: &Provider<'_>, hStream: CUstream) -> Result<CUresult, Refused> {
    let (card, id) = stream(e, hStream, "cuStreamSynchronize")?;
    let given = e.card(card, |gpu, _| gpu.streams.get(&id).map_or(0, Stream::given));
    finished(e, card, id, given, "cuStreamSynchronize")?;
    healthy(e)?;
    e.card(card, |gpu, _| gpu.memory.publish());
    Ok(OK)
}

/// The piece of work that waits for the last record of an event.
#[fake(entry = cuda::cuStreamWaitEvent, on = hStream)]
pub(super) extern "C" fn cuStreamWaitEvent(e: &Provider<'_>, hStream: CUstream, hEvent: CUevent, Flags: c_uint) -> Result<CUresult, Refused> {
    stream(e, hStream, "cuStreamWaitEvent")?;
    let (event, card) = object(e, hEvent, Kind::Event, "cuStreamWaitEvent")?;
    if Flags != 0 {
        return Err(INVALID_VALUE);
    }
    let record = e.card(card, |gpu, _| gpu.events.get(&event).map_or(0, Event::recorded));
    submit(e, hStream, "cuStreamWaitEvent", Op::Event { event, record })?;
    Ok(OK)
}

/// A write of a word: aligned, in memory the card may write, with no flag but the one that
/// leaves the order open.
fn write(e: &Provider<'_>, card: Card<Gpu>, (at, value, wide): (CUdeviceptr, u64, bool), flags: c_uint) -> Result<Op, Refused> {
    word(e, card, at, wide)?;
    if flags > 1 {
        return Err(INVALID_VALUE);
    }
    Ok(Op::Write {
        at,
        value,
        wide,
        fenced: flags & 1 == 0,
    })
}

fn word(e: &Provider<'_>, card: Card<Gpu>, at: CUdeviceptr, wide: bool) -> Result<(), Refused> {
    let len = if wide { 8 } else { 4 };
    let is = at.is_multiple_of(len as u64) && e.card(card, |gpu, _| gpu.memory.reaches(at, len));
    if is { Ok(()) } else { Err(INVALID_VALUE) }
}

/// A wait for a word, by the comparison its flags name.
fn wait(e: &Provider<'_>, card: Card<Gpu>, (at, value, wide): (CUdeviceptr, u64, bool), flags: c_uint) -> Result<Op, Refused> {
    word(e, card, at, wide)?;
    let want = match flags {
        // The driver compares in a circle: `(word - value) >= 0`, signed.
        0 => {
            let half = 1_u64 << if wide { 63 } else { 31 };
            if value >= half {
                e.fail("a stream's wait for a word at or past half the range, which the driver compares in a circle, is not simulated");
            }
            Want::AtLeast(value)
        }
        1 => Want::Equal(value),
        2 => Want::AnyBit(value),
        3 => {
            e.fail("a stream's wait by `NOR` is not simulated");
            return Err(no(CUresult::NOT_SUPPORTED));
        }
        // `FLUSH`: this card has no such operation.
        _ if flags & (1 << 30) != 0 && flags & !(1 << 30) <= 3 => return Err(no(CUresult::NOT_SUPPORTED)),
        _ => return Err(INVALID_VALUE),
    };
    Ok(Op::Wait { at, want, wide })
}

type MakeWord = fn(&Provider<'_>, Card<Gpu>, (CUdeviceptr, u64, bool), c_uint) -> Result<Op, Refused>;

fn queue_word(e: &Provider<'_>, on: CUstream, word: (CUdeviceptr, u64, bool), flags: c_uint, make: MakeWord, call: &str) -> Answer {
    let (card, _) = stream(e, on, call)?;
    let op = make(e, card, word, flags)?;
    submit(e, on, call, op)?;
    Ok(OK)
}

#[fake(entry = cuda::cuStreamWriteValue32_v2, on = stream)]
pub(super) extern "C" fn cuStreamWriteValue32_v2(e: &Provider<'_>, stream: CUstream, addr: CUdeviceptr, value: u32, flags: c_uint) -> Result<CUresult, Refused> {
    queue_word(e, stream, (addr, value.into(), false), flags, write, "cuStreamWriteValue32")
}

#[fake(entry = cuda::cuStreamWriteValue64_v2, on = stream)]
pub(super) extern "C" fn cuStreamWriteValue64_v2(e: &Provider<'_>, stream: CUstream, addr: CUdeviceptr, value: u64, flags: c_uint) -> Result<CUresult, Refused> {
    queue_word(e, stream, (addr, value, true), flags, write, "cuStreamWriteValue64")
}

#[fake(entry = cuda::cuStreamWaitValue32_v2, on = stream)]
pub(super) extern "C" fn cuStreamWaitValue32_v2(e: &Provider<'_>, stream: CUstream, addr: CUdeviceptr, value: u32, flags: c_uint) -> Result<CUresult, Refused> {
    queue_word(e, stream, (addr, value.into(), false), flags, wait, "cuStreamWaitValue32")
}

#[fake(entry = cuda::cuStreamWaitValue64_v2, on = stream)]
pub(super) extern "C" fn cuStreamWaitValue64_v2(e: &Provider<'_>, stream: CUstream, addr: CUdeviceptr, value: u64, flags: c_uint) -> Result<CUresult, Refused> {
    queue_word(e, stream, (addr, value, true), flags, wait, "cuStreamWaitValue64")
}

/// Takes a batch whole, or not at all.
#[fake(entry = cuda::cuStreamBatchMemOp_v2, on = stream)]
pub(super) unsafe extern "C" fn cuStreamBatchMemOp_v2(e: &Provider<'_>, stream: CUstream, count: c_uint, paramArray: *mut CUstreamBatchMemOpParams, flags: c_uint) -> Result<CUresult, Refused> {
    type Is = CUstreamBatchMemOpType;
    let (card, _) = self::stream(e, stream, "cuStreamBatchMemOp")?;
    if count > BATCH || flags != 0 || (count > 0 && paramArray.is_null()) {
        return Err(INVALID_VALUE);
    }
    let mut ops = Vec::new();
    for i in 0..count as usize {
        // SAFETY: the caller's `count` operations.
        let asked = unsafe { paramArray.wrapping_add(i).read() };
        // SAFETY: every member begins with the operation.
        let operation = unsafe { asked.operation };
        let wide = matches!(operation, Is::WAIT_VALUE_64 | Is::WRITE_VALUE_64);
        ops.push(match operation {
            Is::WAIT_VALUE_32 | Is::WAIT_VALUE_64 => {
                // SAFETY: the operation says that this is the member.
                let w = unsafe { asked.waitValue };
                let value = if wide {
                    // SAFETY: the operation says the value is the wide one.
                    unsafe { w.value.value64 }
                } else {
                    // SAFETY: the operation says the value is the narrow one.
                    unsafe { w.value.value }.into()
                };
                wait(e, card, (w.address, value, wide), w.flags)?
            }
            Is::WRITE_VALUE_32 | Is::WRITE_VALUE_64 => {
                // SAFETY: as above.
                let w = unsafe { asked.writeValue };
                let value = if wide {
                    // SAFETY: the operation says the value is the wide one.
                    unsafe { w.value.value64 }
                } else {
                    // SAFETY: the operation says the value is the narrow one.
                    unsafe { w.value.value }.into()
                };
                write(e, card, (w.address, value, wide), w.flags)?
            }
            // This card has no such operation, and says so by its attribute.
            Is::FLUSH_REMOTE_WRITES => return Err(no(CUresult::NOT_SUPPORTED)),
            _ => return Err(INVALID_VALUE),
        });
    }
    for op in ops {
        submit(e, stream, "cuStreamBatchMemOp", op)?;
    }
    Ok(OK)
}

fn queue_call(e: &Provider<'_>, on: CUstream, call: Call, name: &str) -> Answer {
    let (card, _) = stream(e, on, name)?;
    let thread = caller(e);
    e.card(card, |gpu, _| gpu.thread = Some(thread));
    submit(e, on, name, Op::Call(call))?;
    Ok(OK)
}

#[fake(entry = cuda::cuLaunchHostFunc, on = hStream)]
pub(super) unsafe extern "C" fn cuLaunchHostFunc(e: &Provider<'_>, hStream: CUstream, function: CUhostFn, userData: *mut c_void) -> Result<CUresult, Refused> {
    if function.is_none() {
        return Err(INVALID_VALUE);
    }
    let function = Function::Host(function);
    queue_call(e, hStream, Call { function, data: userData }, "cuLaunchHostFunc")
}

#[fake(entry = cuda::cuStreamAddCallback, on = hStream)]
pub(super) unsafe extern "C" fn cuStreamAddCallback(e: &Provider<'_>, hStream: CUstream, callback: CUstreamCallback, userData: *mut c_void, flags: c_uint) -> Result<CUresult, Refused> {
    if callback.is_none() || flags != 0 {
        return Err(INVALID_VALUE);
    }
    let function = Function::Told(callback);
    queue_call(e, hStream, Call { function, data: userData }, "cuStreamAddCallback")
}

/// `BLOCKING_SYNC`, `DISABLE_TIMING`, and `INTERPROCESS`, which is only for an untimed event.
#[fake(entry = cuda::cuEventCreate)]
pub(super) unsafe extern "C" fn cuEventCreate(e: &Provider<'_>, phEvent: *mut CUevent, Flags: c_uint) -> Result<CUresult, Refused> {
    let (context, card) = working(e, "cuEventCreate")?;
    let untimed = Flags & 2 != 0;
    if Flags > 7 || (Flags & 4 != 0 && !untimed) || phEvent.is_null() {
        return Err(INVALID_VALUE);
    }
    let id = number(e, Kind::Event, card);
    e.card(card, |gpu, _| gpu.events.insert(id, Event::new(context, !untimed)));
    // SAFETY: the caller's place for the event.
    unsafe { put(phEvent, handle(id)) }
}

/// The event a handle names.
fn event(e: &Provider<'_>, of: CUevent, call: &str) -> Result<(u64, Card<Gpu>), Refused> {
    enter(e, call)?;
    healthy(e)?;
    object(e, of, Kind::Event, call)
}

#[fake(entry = cuda::cuEventDestroy_v2, on = hEvent)]
pub(super) extern "C" fn cuEventDestroy_v2(e: &Provider<'_>, hEvent: CUevent) -> Result<CUresult, Refused> {
    let (id, card) = event(e, hEvent, "cuEventDestroy")?;
    e.card(card, |gpu, _| gpu.events.remove(&id));
    gone(e, id);
    Ok(OK)
}

#[fake(entry = cuda::cuEventRecord, on = hEvent)]
pub(super) extern "C" fn cuEventRecord(e: &Provider<'_>, hEvent: CUevent, hStream: CUstream) -> Result<CUresult, Refused> {
    stream(e, hStream, "cuEventRecord")?;
    let (event, card) = event(e, hEvent, "cuEventRecord")?;
    let record = e.card(card, |gpu, _| gpu.events.get_mut(&event).map(Event::record)).ok_or(INVALID_HANDLE)?;
    submit(e, hStream, "cuEventRecord", Op::Record { event, record })?;
    Ok(OK)
}

/// An event never recorded is complete.
#[fake(entry = cuda::cuEventQuery, on = hEvent)]
pub(super) extern "C" fn cuEventQuery(e: &Provider<'_>, hEvent: CUevent) -> Result<CUresult, Refused> {
    let (id, card) = event(e, hEvent, "cuEventQuery")?;
    if e.card(card, |gpu, _| gpu.events.get(&id).is_none_or(Event::is_complete)) {
        Ok(OK)
    } else {
        e.nothing_yet();
        Err(NOT_READY)
    }
}

#[fake(entry = cuda::cuEventSynchronize, on = hEvent)]
pub(super) extern "C" fn cuEventSynchronize(e: &Provider<'_>, hEvent: CUevent) -> Result<CUresult, Refused> {
    let (id, card) = event(e, hEvent, "cuEventSynchronize")?;
    let record = e.card(card, |gpu, _| gpu.events.get(&id).map_or(0, Event::recorded));
    until(e, card, "cuEventSynchronize", |gpu, _| gpu.events.get(&id).is_none_or(|v| v.ended() >= record).then_some(()))?;
    healthy(e)?;
    Ok(OK)
}

/// The milliseconds between two records.
#[fake(entry = cuda::cuEventElapsedTime, on = hStart)]
pub(super) unsafe extern "C" fn cuEventElapsedTime(e: &Provider<'_>, pMilliseconds: *mut f32, hStart: CUevent, hEnd: CUevent) -> Result<CUresult, Refused> {
    let mut at = [None; 2];
    for (at, of) in at.iter_mut().zip([hStart, hEnd]) {
        let (id, card) = event(e, of, "cuEventElapsedTime")?;
        let (time, complete) = e.card(card, |gpu, _| gpu.events.get(&id).map_or((None, true), |v| (v.time(), v.is_complete())));
        if time.is_some() && !complete {
            return Err(NOT_READY);
        }
        *at = time;
    }
    let [Some(start), Some(end)] = at else { return Err(INVALID_HANDLE) };
    let (forward, back) = (end.saturating_since(start), start.saturating_since(end));
    let took = if back > Duration::ZERO { -back.as_secs_f32() } else { forward.as_secs_f32() };
    // SAFETY: the caller's place for the time.
    unsafe { put(pMilliseconds, took * 1000.0) }
}
