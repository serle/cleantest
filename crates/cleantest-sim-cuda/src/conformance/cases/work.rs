//! Streams: work of one is in order, two go on side by side, and a word, an event or a call of
//! the program's says where one has got to.

use core::{
    ffi::c_void,
    mem::size_of,
    ptr,
    sync::atomic::{AtomicU32, AtomicU64, Ordering},
    time::Duration,
};
use std::{
    sync::Mutex,
    thread::{self, ThreadId},
};

use cleantest_conformance::{Armed, Stop};
use devlib_cuda::abi::{CUevent, CUresult, CUstream, CUstreamBatchMemOpParams, CUstreamBatchMemOpType, CUstreamMemOpValue, CUstreamMemOpWaitValueParams, CUstreamMemOpWriteValueParams};

use crate::conformance::bench::{APART, Bench, EQUAL, Hold, Word, calls, require};

/// `CU_STREAM_WAIT_VALUE_GEQ` and `_AND`.
const AT_LEAST: u32 = 0;
const ANY_BIT: u32 = 2;
/// `CU_EVENT_DISABLE_TIMING`.
const UNTIMED: u32 = 2;

/// A word a stream writes after a kernel is seen after everything the kernel wrote.
pub(super) fn word_after_work<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let stream = bench.stream(APART)?;
    let (stored, said) = (bench.word(), bench.word());
    for n in 1..=64 {
        bench.store(stream.stream, stored.address, n)?;
        calls!(bench.gpu; cuStreamWriteValue64_v2(stream.stream, said.address, n, 0) => SUCCESS;);
        bench.comes(&said, n, "the word after a kernel")?;
        require(stored.read() == n, || format!("the word {n} came before the kernel's {}", stored.read()))?;
    }
    Ok(())
}

/// A stream that waits for another's event goes on after the work before it; one that does not
/// wait goes on meanwhile.
pub(super) fn stream_order<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (first, second, third) = (bench.stream(APART)?, bench.stream(APART)?, bench.stream(APART)?);
    let (stored, after, beside) = (bench.word(), bench.word(), bench.word());
    let event = Event::new(bench, 0)?;
    let hold = bench.hold(first.stream)?;
    bench.store(first.stream, stored.address, 1)?;
    calls!(bench.gpu;
        cuEventRecord(event.event, first.stream) => SUCCESS;
        cuStreamWaitEvent(second.stream, event.event, 0) => SUCCESS;
        cuStreamWriteValue64_v2(second.stream, after.address, 1, 0) => SUCCESS;
    );
    bench.store(third.stream, beside.address, 1)?;
    bench.comes(&beside, 1, "a stream that waits for nobody")?;
    bench.stays(&after, 0, "a stream that waits for a held one's event")?;
    drop(hold);
    bench.comes(&after, 1, "a stream whose event was recorded")?;
    require(stored.read() == 1, || "the event came before the work recorded ahead of it".into())
}

/// Each condition holds for what it says: at least, equal, any bit; in 32 and 64 bits.
pub(super) fn wait_for_word<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    for (how, want, misses, holds) in [(AT_LEAST, 5, 4, 6), (EQUAL, 5, 6, 5), (ANY_BIT, 0b110, 0b1001, 0b1010)] {
        for wide in [false, true] {
            let stream = bench.stream(APART)?;
            let (word, after) = (bench.word(), bench.word());
            // Whatever is found, the stream is let go: no case leaves one waiting.
            let let_go = LetGo(&word, holds);
            if wide {
                calls!(bench.gpu; cuStreamWaitValue64_v2(stream.stream, word.address, want, how) => SUCCESS;);
            } else {
                let want = u32::try_from(want).unwrap_or(0);
                calls!(bench.gpu; cuStreamWaitValue32_v2(stream.stream, word.address, want, how) => SUCCESS;);
            }
            calls!(bench.gpu; cuStreamWriteValue32_v2(stream.stream, after.address, 1, 0) => SUCCESS;);
            word.write(misses);
            bench.stays(&after, 0, "a wait whose condition does not hold")?;
            drop(let_go);
            bench.comes(&after, 1, "a wait whose condition holds")?;
        }
    }
    Ok(())
}

struct LetGo<'a, 'b>(&'a Word<'b>, u64);

impl Drop for LetGo<'_, '_> {
    fn drop(&mut self) {
        self.0.write(self.1);
    }
}

fn write_word(address: u64, value: u64, operation: CUstreamBatchMemOpType) -> CUstreamBatchMemOpParams {
    CUstreamBatchMemOpParams {
        writeValue: CUstreamMemOpWriteValueParams {
            operation,
            address,
            value: CUstreamMemOpValue { value64: value },
            ..CUstreamMemOpWriteValueParams::default()
        },
    }
}

/// A batch's operations run in order, and one with a wrong operation runs none.
pub(super) fn batch<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const { assert!(size_of::<CUstreamBatchMemOpParams>() == 48) };
    let stream = bench.stream(APART)?;
    let s = stream.stream;
    let (gate, before, after) = (bench.word(), bench.word(), bench.word());
    let wait = CUstreamBatchMemOpParams {
        waitValue: CUstreamMemOpWaitValueParams {
            operation: CUstreamBatchMemOpType::WAIT_VALUE_64,
            address: gate.address,
            value: CUstreamMemOpValue { value64: 1 },
            flags: EQUAL,
            ..CUstreamMemOpWaitValueParams::default()
        },
    };
    let wide = CUstreamBatchMemOpType::WRITE_VALUE_64;
    let mut three = [write_word(before.address, 1, wide), wait, write_word(after.address, 77, wide)];
    let mut wrong = [write_word(after.address, 9, wide), write_word(after.address, 9, CUstreamBatchMemOpType(99))];
    let mut many = vec![write_word(after.address, 9, wide); 256];
    calls!(bench.gpu;
        cuStreamBatchMemOp_v2(s, 2, wrong.as_mut_ptr(), 0) => INVALID_VALUE;
        cuStreamBatchMemOp_v2(s, 256, many.as_mut_ptr(), 0) => INVALID_VALUE;
        cuStreamBatchMemOp_v2(s, 1, many.as_mut_ptr(), 1) => INVALID_VALUE;
        cuStreamSynchronize(s) => SUCCESS;
    );
    require(after.read() == 0, || "a refused batch ran in part".into())?;
    let hold = Hold::at(gate);
    calls!(bench.gpu; cuStreamBatchMemOp_v2(s, 3, three.as_mut_ptr(), 0) => SUCCESS;);
    bench.comes(&before, 1, "the batch's first word")?;
    bench.stays(&after, 0, "the batch's word after its wait")?;
    drop(hold);
    bench.comes(&after, 77, "the batch's last word")
}

/// An event of the case's.
struct Event<'b, A: Armed> {
    bench: &'b Bench<'b, A>,
    event: CUevent,
}

impl<'b, A: Armed> Event<'b, A> {
    fn new(bench: &'b Bench<'_, A>, flags: u32) -> Result<Self, Stop> {
        let mut event: CUevent = ptr::null_mut();
        calls!(bench.gpu; cuEventCreate(&raw mut event, flags) => SUCCESS;);
        Ok(Self { bench, event })
    }
}

impl<A: Armed> Drop for Event<'_, A> {
    fn drop(&mut self) {
        // SAFETY: the case's event, destroyed once.
        let _ = unsafe { self.bench.gpu.cuEventDestroy_v2(self.event) };
    }
}

/// A stream and an event say "not yet" while work is ahead, and say so without waiting.
pub(super) fn not_ready<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let stream = bench.stream(APART)?;
    let event = Event::new(bench, 0)?;
    calls!(bench.gpu; cuStreamQuery(stream.stream) => SUCCESS;);
    let hold = bench.hold(stream.stream)?;
    calls!(bench.gpu;
        cuEventRecord(event.event, stream.stream) => SUCCESS;
        cuStreamQuery(stream.stream) => NOT_READY;
        cuEventQuery(event.event) => NOT_READY;
    );
    drop(hold);
    calls!(bench.gpu;
        cuEventSynchronize(event.event) => SUCCESS;
        cuEventQuery(event.event) => SUCCESS;
        cuStreamSynchronize(stream.stream) => SUCCESS;
        cuStreamQuery(stream.stream) => SUCCESS;
    );
    Ok(())
}

/// The context's own stream, the null one, and every stream made with no flag come one after
/// the other; one made apart goes on beside them.
pub(super) fn default_stream<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let own: CUstream = ptr::null_mut();
    let (blocking, apart) = (bench.stream(0)?, bench.stream(APART)?);
    for (held, waits) in [(blocking.stream, own), (own, blocking.stream)] {
        let (after, beside) = (bench.word(), bench.word());
        let hold = bench.hold(held)?;
        bench.store(waits, after.address, 1)?;
        bench.store(apart.stream, beside.address, 1)?;
        bench.comes(&beside, 1, "a stream made apart")?;
        bench.stays(&after, 0, "work behind the held stream")?;
        drop(hold);
        bench.comes(&after, 1, "work behind a stream let go")?;
    }
    Ok(())
}

/// The time between two events, once both have come, and only of events that keep it.
pub(super) fn elapsed<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let stream = bench.stream(APART)?;
    let s = stream.stream;
    let (start, end, untimed, never) = (Event::new(bench, 0)?, Event::new(bench, 0)?, Event::new(bench, UNTIMED)?, Event::new(bench, 0)?);
    let mut took = -1.0_f32;
    calls!(bench.gpu;
        cuEventRecord(start.event, s) => SUCCESS;
        cuEventRecord(untimed.event, s) => SUCCESS;
    );
    let hold = bench.hold(s)?;
    calls!(bench.gpu;
        cuEventRecord(end.event, s) => SUCCESS;
        cuEventElapsedTime(&raw mut took, start.event, end.event) => NOT_READY;
    );
    bench.let_go_after(hold, Duration::from_millis(20), |_| Ok(()))?;
    calls!(bench.gpu;
        cuStreamSynchronize(s) => SUCCESS;
        cuEventElapsedTime(&raw mut took, start.event, end.event) => SUCCESS;
    );
    require((19.0..2000.0).contains(&took), || format!("{took} ms over a stream held for 20"))?;
    calls!(bench.gpu;
        cuEventElapsedTime(&raw mut took, start.event, untimed.event) => INVALID_HANDLE;
        cuEventElapsedTime(&raw mut took, start.event, never.event) => INVALID_HANDLE;
    );
    Ok(())
}

/// A copy taken while a kernel runs has what the kernel had written by then, and not the rest.
pub(super) fn torn_copy<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const WORDS: usize = 1024;
    const BYTES: usize = WORDS * 8;
    const PRICE: u64 = 5_875_250;
    let vram = bench.vram(BYTES)?;
    let copy = bench.pinned(WORDS)?;
    let (writer, reader) = (bench.stream(APART)?, bench.stream(APART)?);
    let (said, gate) = (bench.word(), bench.word());
    calls!(bench.gpu;
        cuMemsetD8Async(vram.at, 0, BYTES, writer.stream) => SUCCESS;
        cuStreamSynchronize(writer.stream) => SUCCESS;
    );
    let at = [said.address, gate.address];
    let hold = Hold::at(gate);
    bench.halves(writer.stream, vram.at, WORDS as u64, PRICE, at)?;
    bench.comes(&said, 1, "the kernel's word that half is written")?;
    calls!(bench.gpu;
        cuMemcpyDtoHAsync_v2(copy.data(), vram.at, BYTES, reader.stream) => SUCCESS;
        cuStreamSynchronize(reader.stream) => SUCCESS;
        cuStreamQuery(writer.stream) => NOT_READY;
    );
    require(copy.holds(0..WORDS / 2, PRICE) && copy.holds(WORDS / 2..WORDS, 0), || {
        "a copy over a running kernel is not its first half".into()
    })?;
    drop(hold);
    calls!(bench.gpu;
        cuStreamSynchronize(writer.stream) => SUCCESS;
        cuMemcpyDtoHAsync_v2(copy.data(), vram.at, BYTES, reader.stream) => SUCCESS;
        cuStreamSynchronize(reader.stream) => SUCCESS;
    );
    require(copy.holds(0..WORDS, PRICE), || "a copy after the kernel is not all of it".into())
}

/// What the program's functions saw. Leaked by whoever makes one, since a call may come after
/// the case has stopped.
#[derive(Default)]
pub(super) struct Seen {
    pub(super) ran: AtomicU64,
    pub(super) status: AtomicU32,
    threads: Mutex<Vec<ThreadId>>,
}

impl Seen {
    pub(super) fn leaked() -> &'static Self {
        Box::leak(Box::default())
    }
    pub(super) fn data(&'static self) -> *mut c_void {
        ptr::from_ref(self).cast_mut().cast()
    }
    fn note(&self) {
        if let Ok(mut threads) = self.threads.lock() {
            threads.push(thread::current().id());
        }
        self.ran.fetch_add(1, Ordering::SeqCst);
    }
}

/// What `cuLaunchHostFunc` calls.
pub(super) unsafe extern "C" fn host(data: *mut c_void) {
    // SAFETY: a `Seen`, which is never freed.
    unsafe { &*data.cast::<Seen>() }.note();
}

/// What `cuStreamAddCallback` calls.
pub(super) unsafe extern "C" fn callback(_: CUstream, status: CUresult, data: *mut c_void) {
    // SAFETY: as above.
    let seen = unsafe { &*data.cast::<Seen>() };
    seen.status.store(status.0, Ordering::SeqCst);
    seen.note();
}

/// A function of the program's is called once, in its turn, on a thread of the library's, the
/// same for every stream.
pub(super) fn host_functions<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (one, two) = (bench.stream(APART)?, bench.stream(APART)?);
    let seen = Seen::leaked();
    seen.status.store(u32::MAX, Ordering::SeqCst);
    let after = bench.word();
    let hold = bench.hold(one.stream)?;
    calls!(bench.gpu;
        cuLaunchHostFunc(one.stream, Some(host), seen.data()) => SUCCESS;
        cuStreamWriteValue64_v2(one.stream, after.address, 1, 0) => SUCCESS;
    );
    bench.stays(&after, 0, "a word behind a function that is not due")?;
    require(seen.ran.load(Ordering::SeqCst) == 0, || "the function was called before its turn".into())?;
    drop(hold);
    bench.comes(&after, 1, "a word behind the function")?;
    require(seen.ran.load(Ordering::SeqCst) == 1, || "the word came before the function was called".into())?;
    calls!(bench.gpu;
        cuStreamAddCallback(two.stream, Some(callback), seen.data(), 0) => SUCCESS;
        cuStreamSynchronize(two.stream) => SUCCESS;
    );
    let status = seen.status.load(Ordering::SeqCst);
    require(seen.ran.load(Ordering::SeqCst) == 2 && status == 0, || format!("the callback was told {status}"))?;
    let threads = seen.threads.lock().map(|t| t.clone()).unwrap_or_default();
    let same = threads.windows(2).all(|t| t[0] == t[1]) && threads[0] != thread::current().id();
    require(same, || format!("the functions were called on {threads:?}"))
}

/// A stream destroyed with work ahead returns at once, and the work is done all the same.
pub(super) fn stream_destroyed<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let seen = Seen::leaked();
    let (stored, after) = (bench.word(), bench.word());
    let stream = bench.stream(APART)?;
    let hold = bench.hold(stream.stream)?;
    bench.store(stream.stream, stored.address, 3)?;
    calls!(bench.gpu;
        cuLaunchHostFunc(stream.stream, Some(host), seen.data()) => SUCCESS;
        cuStreamWriteValue64_v2(stream.stream, after.address, 1, 0) => SUCCESS;
    );
    drop(stream);
    bench.stays(&after, 0, "the work of a held stream that was destroyed")?;
    drop(hold);
    bench.comes(&after, 1, "the work of a destroyed stream")?;
    require(stored.read() == 3 && seen.ran.load(Ordering::SeqCst) == 1, || "some of a destroyed stream's work was dropped".into())
}
