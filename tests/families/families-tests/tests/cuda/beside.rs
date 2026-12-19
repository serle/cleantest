//! Scheduled threads beside the installed CUDA library and a real card, on the machine's clock:
//! the library runs a host function on a thread of its own, which wakes a thread of the world.
//!
//! The work is a fill and a copy of one page, with no kernel, so the card may be driving a
//! display. The runs have a process to themselves, which is ended when they take too long.

use core::{
    ffi::c_void,
    ptr,
    sync::atomic::{AtomicU32, Ordering},
};
use std::{env, process::Command, sync::Arc, thread};

use cleantest_contract::{
    RealClockWorld, SimClock,
    scheduled::{CALL_LIMIT, Sweep, sweep_runs},
};
use devlib::test_util::absent;
use devlib_cuda::abi;
use worldports::{Timestamp, prelude::*};

use super::real::{RIG, all_end_well};
use crate::support::world_on;

const WORLD: &str = "{ libraries: { libcuda.so.1: { backend: real } } }";
const SEEDS: u64 = 20;
const BYTES: usize = 4096;
const OK: abi::CUresult = abi::CUresult::SUCCESS;

#[devlib::table(library = devlib_cuda::Cuda, requires("gpu:beside" = devlib::Version::number(12000)))]
struct Entries {
    cuInit: _,
    cuDeviceGet: _,
    cuDevicePrimaryCtxRetain: _,
    cuDevicePrimaryCtxRelease_v2: _,
    cuCtxSetCurrent: _,
    cuMemAlloc_v2: _,
    cuMemFree_v2: _,
    cuMemHostAlloc: _,
    cuMemFreeHost: _,
    cuMemsetD8Async: _,
    cuMemcpyDtoHAsync_v2: _,
    cuMemcpyDtoH_v2: _,
    cuStreamCreate: _,
    cuStreamSynchronize: _,
    cuStreamDestroy_v2: _,
    cuLaunchHostFunc: _,
}

type Word = <<RealClockWorld as World>::Threads as Threads>::Atomic<u32>;

/// What the host function works with.
struct Waker {
    w: RealClockWorld,
    word: Word,
}

/// How often the host function ran on a thread this program did not start.
static STRANGERS: AtomicU32 = AtomicU32::new(0);

/// Runs on the library's thread when the stream reaches it, and calls the world there.
unsafe extern "C" fn wake(waker: *mut c_void) {
    // SAFETY: the waker outlives the stream, which is synchronised before it goes.
    let waker = unsafe { &*waker.cast::<Waker>() };
    if thread::current().name().is_none() {
        STRANGERS.fetch_add(1, Ordering::Relaxed);
    }
    waker.word.store(1, Ordering::Release);
    waker.w.os().futex_wake(waker.word.as_std(), 1);
}

/// A context, current on two threads.
#[derive(Clone, Copy)]
struct Context(abi::CUcontext);
// SAFETY: a context may be current on any number of threads.
unsafe impl Send for Context {}

/// One thread queues a fill, a copy to the host and the host function, and waits for that one's
/// wake; another allocates, fills and reads memory of its own meanwhile.
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "a sequence of one library's calls, under one condition")]
fn fill_and_wake(w: RealClockWorld) {
    let gpu = Entries::resolve(&w).expect("the library binds");
    let (mut device, mut context) = (abi::CUdevice(0), ptr::null_mut());
    // SAFETY: each out-pointer is a local, and the context is released below.
    unsafe {
        assert_eq!(gpu.cuInit(0), OK);
        assert_eq!(gpu.cuDeviceGet(&raw mut device, 0), OK);
        assert_eq!(gpu.cuDevicePrimaryCtxRetain(&raw mut context, device), OK);
        assert_eq!(gpu.cuCtxSetCurrent(context), OK);
    }
    let (theirs, context) = (w.clone(), Context(context));
    let other = move || {
        let context = context;
        let gpu = Entries::resolve(&theirs).expect("the library binds");
        let (mut at, mut back) = (0, [0_u8; 64]);
        // SAFETY: the context is retained until this thread is joined; the memory is this thread's.
        unsafe {
            assert_eq!(gpu.cuCtxSetCurrent(context.0), OK);
            assert_eq!(gpu.cuMemAlloc_v2(&raw mut at, 64), OK);
            assert_eq!(gpu.cuMemsetD8Async(at, 0x33, 64, ptr::null_mut()), OK);
            assert_eq!(gpu.cuMemcpyDtoH_v2(back.as_mut_ptr().cast(), at, 64), OK);
            assert_eq!(gpu.cuMemFree_v2(at), OK);
        }
        assert_eq!(back, [0x33; 64]);
    };
    let mut other = w.threads().spawn("other", other).expect("a thread");

    let waker = Arc::new(Waker { w: w.clone(), word: Word::new(0) });
    let (mut at, mut page, mut stream) = (0, ptr::null_mut::<c_void>(), ptr::null_mut());
    // SAFETY: the memory, the stream and the waker live until the stream is synchronised.
    unsafe {
        assert_eq!(gpu.cuMemAlloc_v2(&raw mut at, BYTES), OK);
        assert_eq!(gpu.cuMemHostAlloc(&raw mut page, BYTES, 0), OK);
        page.cast::<u8>().write_bytes(0, BYTES);
        assert_eq!(gpu.cuStreamCreate(&raw mut stream, 0), OK);
        assert_eq!(gpu.cuMemsetD8Async(at, 0x5a, BYTES, stream), OK);
        assert_eq!(gpu.cuMemcpyDtoHAsync_v2(page, at, BYTES, stream), OK);
        assert_eq!(gpu.cuLaunchHostFunc(stream, Some(wake), Arc::as_ptr(&waker).cast_mut().cast()), OK);
    }
    while waker.word.load(Ordering::Acquire) == 0 {
        w.os().futex_wait_by(waker.word.as_std(), 0, Timestamp::MAX);
    }
    // SAFETY: the copy was queued before the function that ran, so the page is written.
    assert!(unsafe { core::slice::from_raw_parts(page.cast::<u8>(), BYTES) }.iter().all(|byte| *byte == 0x5a));

    assert!(w.threads().join_by(&mut other, Timestamp::MAX).expect("joined").expect("ended").is_ok());
    // SAFETY: nothing queued is left once the stream is synchronised, and each is freed once.
    unsafe {
        assert_eq!(gpu.cuStreamSynchronize(stream), OK);
        assert_eq!(gpu.cuStreamDestroy_v2(stream), OK);
        assert_eq!(gpu.cuMemFreeHost(page), OK);
        assert_eq!(gpu.cuMemFree_v2(at), OK);
        assert_eq!(gpu.cuCtxSetCurrent(ptr::null_mut()), OK);
        assert_eq!(gpu.cuDevicePrimaryCtxRelease_v2(device), OK);
    }
}

/// What the child process runs.
#[test]
#[ignore = "run by the other, in a process of its own"]
fn seeds() {
    let mut sweep = Sweep::seeds(SEEDS);
    sweep.call_limit = Some(CALL_LIMIT);
    sweep_runs(&sweep, fill_and_wake as *const () as usize, || {
        let owner = world_on(SimClock::machine(), WORLD, "cuda::beside");
        let inside = owner.clone();
        let body: Box<dyn FnOnce() + Send> = Box::new(move || {
            inside.attach_scheduled();
            fill_and_wake(RealClockWorld::of(inside).expect("the clock is the machine's"));
        });
        (owner, body)
    });
    assert_eq!(u64::from(STRANGERS.load(Ordering::Relaxed)), SEEDS, "the host function ran on the library's own thread");
}

#[test]
fn a_real_gpu_s_host_function_wakes_a_scheduled_thread() {
    if env::var_os(RIG).is_none() {
        return absent("no rig is named in CLEANTEST_CUDA_RIG");
    }
    let mut own = Command::new(env::current_exe().expect("this test's program"));
    own.args(["--exact", "cuda::beside::seeds", "--ignored", "--nocapture"]);
    all_end_well(vec![("seeds", own.spawn().expect("a process"))]);
}
