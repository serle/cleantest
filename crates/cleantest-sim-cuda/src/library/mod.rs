//! `libcuda.so.1`: the functions a program calls, each of which finds the card its handle or
//! its thread's context is on and tells it what the C function says.
//!
//! A null handle is refused as the driver refuses it. One the library never gave, or gave and
//! took back, is undefined behaviour in C; here it fails the test and answers `INVALID_HANDLE`.

mod contexts;
mod copies;
mod devices;
mod external;
mod getter;
mod memory;
mod modules;
mod pieces;
mod sentences;
mod streams;

use core::{ffi::CStr, num::NonZeroI32, ptr, time::Duration};
use std::{
    collections::{BTreeMap, HashMap},
    thread::{self, ThreadId},
};

use cleantest_sim::{
    device::{Card, Outbox},
    provider::{LibraryThread, Provider, library_fakes},
};
use devlib_cuda::{
    abi::{CUcontext, CUresult},
    cuLaunchHostFunc,
};
use worldports::{Timestamp, prelude::*};

use crate::gpu::{Due, Function, Gpu, No};
use {contexts::*, copies::*, devices::*, external::*, getter::*, memory::*, modules::*, pieces::*, streams::*};

/// Writes the library's block, and the list the getter and a conformance case look names up in.
macro_rules! library {
    ($($function:ident),* $(,)?) => {
        library_fakes! {
            /// The CUDA driver library, simulated, with the GPU it drives.
            name: PROVIDERS,
            "libcuda.so.1": {
                fakes: [
                    { symbol: cuDriverGetVersion, function: cuDriverGetVersion },
                    { symbol: cuGetProcAddress_v2, function: cuGetProcAddress_v2 },
                    $({ symbol: $function, function: $function }),*
                ],
            },
            cards: [Gpu],
        }

        /// Each function by the name it is exported under, and where it is.
        pub(crate) const FUNCTIONS: &[(&str, Address)] = &[$((stringify!($function), Address($function as *const ()))),*];
    };
}

/// Where a function is.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Address(pub(crate) *const ());

// SAFETY: the address of a function, which nothing here reads or writes through.
unsafe impl Sync for Address {}

library![
    cuGetErrorName,
    cuGetErrorString,
    cuInit,
    cuDeviceGetCount,
    cuDeviceGet,
    cuDeviceGetName,
    cuDeviceGetByPCIBusId,
    cuDeviceGetPCIBusId,
    cuDeviceGetUuid_v2,
    cuDeviceGetAttribute,
    cuDeviceTotalMem_v2,
    cuDeviceCanAccessPeer,
    cuDevicePrimaryCtxRetain,
    cuDevicePrimaryCtxRelease_v2,
    cuDevicePrimaryCtxSetFlags_v2,
    cuDevicePrimaryCtxGetState,
    cuDevicePrimaryCtxReset_v2,
    cuCtxCreate_v2,
    cuCtxDestroy_v2,
    cuCtxSetCurrent,
    cuCtxGetCurrent,
    cuCtxPushCurrent_v2,
    cuCtxPopCurrent_v2,
    cuCtxGetDevice,
    cuCtxGetStreamPriorityRange,
    cuCtxSynchronize,
    cuCtxEnablePeerAccess,
    cuMemAlloc_v2,
    cuMemFree_v2,
    cuMemGetInfo_v2,
    cuPointerGetAttribute,
    cuMemHostAlloc,
    cuMemFreeHost,
    cuMemHostRegister_v2,
    cuMemHostUnregister,
    cuMemHostGetFlags,
    cuMemHostGetDevicePointer_v2,
    cuMemGetHandleForAddressRange,
    cuFlushGPUDirectRDMAWrites,
    cuMemGetAllocationGranularity,
    cuMemAddressReserve,
    cuMemAddressFree,
    cuMemCreate,
    cuMemRelease,
    cuMemMap,
    cuMemUnmap,
    cuMemSetAccess,
    cuMemExportToShareableHandle,
    cuMemImportFromShareableHandle,
    cuMemRetainAllocationHandle,
    cuMemGetAllocationPropertiesFromHandle,
    cuImportExternalMemory,
    cuExternalMemoryGetMappedBuffer,
    cuDestroyExternalMemory,
    cuImportExternalSemaphore,
    cuSignalExternalSemaphoresAsync,
    cuWaitExternalSemaphoresAsync,
    cuDestroyExternalSemaphore,
    cuMemcpyHtoDAsync_v2,
    cuMemcpyDtoHAsync_v2,
    cuMemcpyAsync,
    cuMemcpyHtoD_v2,
    cuMemcpyDtoD_v2,
    cuMemcpyDtoH_v2,
    cuMemsetD8Async,
    cuStreamCreate,
    cuStreamCreateWithPriority,
    cuStreamDestroy_v2,
    cuStreamQuery,
    cuStreamSynchronize,
    cuStreamWaitEvent,
    cuStreamWriteValue32_v2,
    cuStreamWriteValue64_v2,
    cuStreamWaitValue32_v2,
    cuStreamWaitValue64_v2,
    cuStreamBatchMemOp_v2,
    cuLaunchHostFunc,
    cuStreamAddCallback,
    cuEventCreate,
    cuEventDestroy_v2,
    cuEventRecord,
    cuEventQuery,
    cuEventSynchronize,
    cuEventElapsedTime,
    cuModuleLoadData,
    cuModuleLoadDataEx,
    cuModuleUnload,
    cuModuleGetFunction,
    cuLaunchKernel,
];

/// A call's refusal, as the program is answered it.
type Refused = NonZeroI32;
/// What a fake answers.
type Answer = Result<CUresult, Refused>;

const OK: CUresult = CUresult::SUCCESS;

/// The refusal `code`, which is no success.
const fn no(code: CUresult) -> Refused {
    match NonZeroI32::new(code.0.cast_signed()) {
        Some(code) => code,
        None => panic!("a refusal is not `SUCCESS`"),
    }
}

const INVALID_VALUE: Refused = no(CUresult::INVALID_VALUE);
const INVALID_HANDLE: Refused = no(CUresult::INVALID_HANDLE);
const NOT_READY: Refused = no(CUresult::NOT_READY);

impl From<No> for CUresult {
    fn from(why: No) -> Self {
        match why {
            No::Invalid => Self::INVALID_VALUE,
            No::Full => Self::OUT_OF_MEMORY,
        }
    }
}

fn why(no_memory: No) -> Refused {
    no(no_memory.into())
}

/// What a handle is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Context,
    Stream,
    Event,
    Module,
    Function,
    Allocation,
    /// Memory another library exported.
    Import,
    Semaphore,
}

/// What the library holds in one world.
#[derive(Clone, Debug, Default)]
struct Library {
    /// `cuInit` was called, and whether that was in this process: a fork's child has its
    /// parent's copy of this.
    started: Option<bool>,
    last: u64,
    objects: BTreeMap<u64, (Kind, Card<Gpu>)>,
    /// Each thread's contexts, the current one last.
    current: HashMap<ThreadId, Vec<u64>>,
    /// The thread inside a function of the program's.
    inside: Option<ThreadId>,
    thread: Option<LibraryThread>,
}

/// Numbers one more object on `card`. The numbers look like the addresses the driver's handles
/// are, and no two objects of a world have one.
fn number(e: &Provider<'_>, kind: Kind, card: Card<Gpu>) -> u64 {
    e.state(|l: &mut Library| {
        l.last += 1;
        let id = 0x5c_0000_0000 + (l.last << 6);
        l.objects.insert(id, (kind, card));
        id
    })
}

/// The program's handle for object `id`.
fn handle<T>(id: u64) -> *mut T {
    ptr::without_provenance_mut(usize::try_from(id).unwrap_or(usize::MAX))
}

/// Forgets a destroyed object.
fn gone(e: &Provider<'_>, id: u64) {
    e.state(|l: &mut Library| l.objects.remove(&id));
}

/// The object a handle names, and its card.
fn object<T>(e: &Provider<'_>, handle: *mut T, kind: Kind, call: &str) -> Result<(u64, Card<Gpu>), Refused> {
    let id = handle.addr() as u64;
    match e.state(|l: &mut Library| l.objects.get(&id).copied()) {
        Some((is, card)) if is == kind => Ok((id, card)),
        _ if handle.is_null() => Err(INVALID_HANDLE),
        _ => {
            e.fail(format!("{call} was given {handle:p}, which is no live {kind:?} of libcuda"));
            Err(INVALID_HANDLE)
        }
    }
}

/// What every call but the getter's checks first: that the library is started, in this
/// process, and that the program is not inside a function the library called.
fn enter(e: &Provider<'_>, call: &str) -> Result<(), Refused> {
    let (started, inside) = e.state(|l: &mut Library| (l.started, l.inside == Some(thread::current().id())));
    if inside {
        e.fail(format!("{call} was called inside a function that libcuda called, where nothing of it may be"));
    }
    match started {
        Some(child) if child == e.is_forked_child() => Ok(()),
        Some(_) => {
            e.fail(format!(
                "{call} was called in a forked child of a process that uses CUDA: some of its calls write to the queues the two share"
            ));
            Err(no(CUresult::NOT_INITIALIZED))
        }
        None => Err(no(CUresult::NOT_INITIALIZED)),
    }
}

/// The error every working call answers once a kernel has crashed, on any card.
fn healthy(e: &Provider<'_>) -> Result<(), Refused> {
    let codes = e.cards::<Gpu>().into_iter().find_map(|(_, card)| e.card(card, |gpu, _| gpu.sticky));
    codes.map_or(Ok(()), |code| Err(no(code)))
}

/// The calling thread's context, and its card.
fn context(e: &Provider<'_>, call: &str) -> Result<(u64, Card<Gpu>), Refused> {
    enter(e, call)?;
    let of = |l: &mut Library| {
        let id = *l.current.get(&thread::current().id())?.last()?;
        l.objects.get(&id).map(|(_, card)| (id, *card))
    };
    e.state(of).ok_or(no(CUresult::INVALID_CONTEXT))
}

/// As [`context`], for a call that a crashed kernel fails.
fn working(e: &Provider<'_>, call: &str) -> Result<(u64, Card<Gpu>), Refused> {
    let found = context(e, call)?;
    healthy(e)?;
    Ok(found)
}

/// Waits until `done`, as the call `call` does on a real card. One that would wait for good
/// fails the test after a minute of the world's time: a resident kernel runs, or nothing will
/// ever write the word a stream waits for.
fn until<R>(e: &Provider<'_>, card: Card<Gpu>, call: &str, mut done: impl FnMut(&mut Gpu, &mut Outbox<'_, Gpu>) -> Option<R>) -> Result<R, Refused> {
    const PATIENCE: Duration = Duration::from_mins(1);
    const LONGEST: Duration = Duration::from_millis(1);
    let patience = e.clock().now() + PATIENCE;
    let mut look = Duration::from_micros(1);
    loop {
        if let Some(answer) = e.card(card, &mut done) {
            return Ok(answer);
        }
        healthy(e)?;
        let now = e.clock().now();
        if now >= patience {
            e.fail(format!("{call} waits for good: work of the card it waits for has not ended in {PATIENCE:?}"));
            return Err(no(CUresult::UNKNOWN));
        }
        e.clock().sleep_by(now + look);
        look = (look * 2).min(LONGEST);
    }
}

/// Waits for every stream of `context`, and for the functions they call.
fn quiet(e: &Provider<'_>, card: Card<Gpu>, context: u64, call: &str) -> Result<(), Refused> {
    until(e, card, call, |gpu, _| gpu.is_quiet(context).then_some(()))
}

/// The library's thread for the program's functions, started by the first of them.
fn caller(e: &Provider<'_>) -> LibraryThread {
    if let Some(thread) = e.state(|l: &mut Library| l.thread.clone()) {
        return thread;
    }
    let thread = e.spawn("cuda-callbacks", call_each);
    e.state(|l: &mut Library| l.thread = Some(thread.clone()));
    thread
}

/// Makes every call that is due, one at a time.
fn call_each(e: &Provider<'_>) {
    while let Some((card, due)) = next_call(e) {
        match due {
            Err(when) => e.clock().sleep_by(when),
            Ok(due) => {
                e.state(|l: &mut Library| l.inside = Some(thread::current().id()));
                call(e, &due);
                e.state(|l: &mut Library| l.inside = None);
                e.card(card, |gpu, out| gpu.called(&due, out));
            }
        }
    }
}

type Next = (Card<Gpu>, Result<Due, Timestamp>);

fn next_call(e: &Provider<'_>) -> Option<Next> {
    let now = e.clock().now();
    e.cards::<Gpu>().into_iter().find_map(|(_, card)| Some((card, e.card(card, |gpu, _| gpu.next_call(now))?)))
}

fn call(e: &Provider<'_>, due: &Due) {
    let data = due.call.data;
    match due.call.function {
        Function::Host(Some(function)) => {
            // SAFETY: the program gave the function to be called with this pointer, once.
            e.call_program::<cuLaunchHostFunc, _>(|| unsafe { function(data) });
        }
        Function::Told(Some(function)) => {
            let stream = handle(due.stream);
            // SAFETY: as above.
            e.call_program::<devlib_cuda::cuStreamAddCallback, _>(|| unsafe { function(stream, due.status, data) });
        }
        Function::Host(None) | Function::Told(None) => {}
    }
}

/// Stores through an out argument; a null one is refused, as the driver refuses it.
///
/// # Safety
///
/// `at` is null or valid for the write.
unsafe fn put<T>(at: *mut T, value: T) -> Answer {
    if at.is_null() {
        return Err(INVALID_VALUE);
    }
    // SAFETY: the caller's.
    unsafe { at.write(value) };
    Ok(OK)
}

/// Copies `text` and its NUL into the program's `len` bytes, cut to what fits.
///
/// # Safety
///
/// `into` is valid for writes of `len` bytes.
unsafe fn put_text(text: &CStr, into: *mut core::ffi::c_char, len: i32) -> bool {
    let bytes = text.to_bytes();
    let Some(room) = usize::try_from(len).ok().and_then(|n| n.checked_sub(1)) else { return false };
    let cut = bytes.len().min(room);
    let written = [&bytes[..cut], &[0]].concat();
    // SAFETY: the caller's: `cut + 1 <= len`.
    unsafe { ptr::copy_nonoverlapping(written.as_ptr(), into.cast(), written.len()) };
    cut == bytes.len()
}

/// The program's handle of a context, as a number.
fn context_id(handle: CUcontext) -> u64 {
    handle.addr() as u64
}
