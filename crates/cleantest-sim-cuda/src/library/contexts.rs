//! Contexts, and which is current on a thread.

use core::{
    ffi::{c_int, c_uint},
    ptr,
};
use std::thread;

use cleantest_sim::{
    device::Card,
    provider::{Provider, fake},
};
use devlib_cuda as cuda;
use devlib_cuda::abi::{CUcontext, CUdevice, CUresult};

use super::{
    INVALID_VALUE, Kind, Library, OK, Refused, context, context_id,
    devices::{card_of, device_of},
    enter,
    external::retire,
    gone, handle, healthy,
    memory::let_go,
    no, number, object, put, quiet, working,
};
use crate::gpu::{Context, Gpu, Stream};

/// The flags a context may be made with: how a wait waits (at most one way), and the others.
const fn valid(flags: u32) -> bool {
    let waits = flags & 7;
    flags & !0xff == 0 && matches!(waits, 0 | 1 | 2 | 4)
}

/// Makes a context on `card`, with the stream that is its null handle's.
fn make(e: &Provider<'_>, card: Card<Gpu>) -> u64 {
    let (id, stream) = (number(e, Kind::Context, card), number(e, Kind::Stream, card));
    e.card(card, |gpu, _| {
        gpu.contexts.insert(id, Context { stream });
        gpu.streams.insert(stream, Stream::new(id, true, false));
    });
    id
}

/// Ends a context: its streams' work first, and the functions they call.
fn end(e: &Provider<'_>, card: Card<Gpu>, id: u64, call: &str) -> Result<(), Refused> {
    // A crashed card has nothing left to wait for, and the context goes all the same.
    if healthy(e).is_ok() {
        quiet(e, card, id, call)?;
    }
    let left = e.card(card, |gpu, _| gpu.end_context(id));
    let (left, open) = left;
    left.iter().for_each(let_go);
    open.iter().for_each(|memory| retire(e, card, memory));
    gone(e, id);
    Ok(())
}

#[fake(entry = cuda::cuDevicePrimaryCtxRetain, on = dev)]
pub(super) unsafe extern "C" fn cuDevicePrimaryCtxRetain(e: &Provider<'_>, pctx: *mut CUcontext, dev: CUdevice) -> Result<CUresult, Refused> {
    enter(e, "cuDevicePrimaryCtxRetain")?;
    let card = card_of(e, dev)?;
    // A context that is there is held once more, even after a kernel crashed.
    let id = match e.card(card, |gpu, _| gpu.primary.0) {
        Some(id) => id,
        None => {
            healthy(e)?;
            make(e, card)
        }
    };
    e.card(card, |gpu, _| gpu.primary = (Some(id), gpu.primary.1 + 1));
    // SAFETY: the caller's place for the context.
    unsafe { put(pctx, handle(id)) }
}

#[fake(entry = cuda::cuDevicePrimaryCtxRelease_v2, on = dev)]
pub(super) extern "C" fn cuDevicePrimaryCtxRelease_v2(e: &Provider<'_>, dev: CUdevice) -> Result<CUresult, Refused> {
    enter(e, "cuDevicePrimaryCtxRelease")?;
    let card = card_of(e, dev)?;
    let last = e.card(card, |gpu, _| {
        let (id, holds) = gpu.primary;
        gpu.primary.1 = holds.checked_sub(1).ok_or(no(CUresult::INVALID_CONTEXT))?;
        Ok::<_, Refused>(id.filter(|_| holds == 1))
    })?;
    if let Some(id) = last {
        end(e, card, id, "cuDevicePrimaryCtxRelease")?;
        e.card(card, |gpu, _| gpu.primary.0 = None);
    }
    Ok(OK)
}

#[fake(entry = cuda::cuDevicePrimaryCtxReset_v2, on = dev)]
pub(super) extern "C" fn cuDevicePrimaryCtxReset_v2(e: &Provider<'_>, dev: CUdevice) -> Result<CUresult, Refused> {
    enter(e, "cuDevicePrimaryCtxReset")?;
    let card = card_of(e, dev)?;
    if let Some(id) = e.card(card, |gpu, _| gpu.primary.0) {
        end(e, card, id, "cuDevicePrimaryCtxReset")?;
        e.card(card, |gpu, _| gpu.primary.0 = None);
    }
    Ok(OK)
}

#[fake(entry = cuda::cuDevicePrimaryCtxSetFlags_v2, on = dev)]
pub(super) extern "C" fn cuDevicePrimaryCtxSetFlags_v2(e: &Provider<'_>, dev: CUdevice, flags: c_uint) -> Result<CUresult, Refused> {
    enter(e, "cuDevicePrimaryCtxSetFlags")?;
    let card = card_of(e, dev)?;
    if !valid(flags) {
        return Err(INVALID_VALUE);
    }
    e.card(card, |gpu, _| gpu.primary_flags = flags);
    Ok(OK)
}

#[fake(entry = cuda::cuDevicePrimaryCtxGetState, on = dev)]
pub(super) unsafe extern "C" fn cuDevicePrimaryCtxGetState(e: &Provider<'_>, dev: CUdevice, flags: *mut c_uint, active: *mut c_int) -> Result<CUresult, Refused> {
    enter(e, "cuDevicePrimaryCtxGetState")?;
    let card = card_of(e, dev)?;
    let (has, is) = e.card(card, |gpu, _| (gpu.primary_flags, gpu.primary.0.is_some()));
    // SAFETY: the caller's place for the flags.
    unsafe { put(flags, has) }?;
    // SAFETY: the caller's place for the answer.
    unsafe { put(active, is.into()) }
}

/// Makes a context, current on the thread that made it.
#[fake(entry = cuda::cuCtxCreate_v2, on = dev)]
pub(super) unsafe extern "C" fn cuCtxCreate_v2(e: &Provider<'_>, pctx: *mut CUcontext, flags: c_uint, dev: CUdevice) -> Result<CUresult, Refused> {
    enter(e, "cuCtxCreate")?;
    let card = card_of(e, dev)?;
    if !valid(flags) || pctx.is_null() {
        return Err(INVALID_VALUE);
    }
    healthy(e)?;
    let id = make(e, card);
    push(e, id);
    // SAFETY: the caller's place for the context.
    unsafe { put(pctx, handle(id)) }
}

/// Destroys a context, and takes it off the calling thread where it is current there.
#[fake(entry = cuda::cuCtxDestroy_v2, on = ctx)]
pub(super) extern "C" fn cuCtxDestroy_v2(e: &Provider<'_>, ctx: CUcontext) -> Result<CUresult, Refused> {
    enter(e, "cuCtxDestroy")?;
    let (id, card) = named(e, ctx, "cuCtxDestroy")?;
    end(e, card, id, "cuCtxDestroy")?;
    e.state(|l: &mut Library| {
        let its = l.current.entry(thread::current().id()).or_default();
        if its.last() == Some(&id) {
            its.pop();
        }
    });
    Ok(OK)
}

/// The context a handle names: a null one is `INVALID_VALUE`, as no other null handle is.
fn named(e: &Provider<'_>, ctx: CUcontext, call: &str) -> Result<(u64, Card<Gpu>), Refused> {
    if ctx.is_null() { Err(INVALID_VALUE) } else { object(e, ctx, Kind::Context, call) }
}

fn push(e: &Provider<'_>, id: u64) {
    e.state(|l: &mut Library| l.current.entry(thread::current().id()).or_default().push(id));
}

fn pop(e: &Provider<'_>) -> Option<u64> {
    e.state(|l: &mut Library| l.current.entry(thread::current().id()).or_default().pop())
}

/// Replaces the thread's current context; a null one leaves it with none.
#[fake(entry = cuda::cuCtxSetCurrent, on = ctx)]
pub(super) extern "C" fn cuCtxSetCurrent(e: &Provider<'_>, ctx: CUcontext) -> Result<CUresult, Refused> {
    enter(e, "cuCtxSetCurrent")?;
    if !ctx.is_null() {
        named(e, ctx, "cuCtxSetCurrent")?;
    }
    pop(e);
    if !ctx.is_null() {
        push(e, context_id(ctx));
    }
    Ok(OK)
}

#[fake(entry = cuda::cuCtxGetCurrent)]
pub(super) unsafe extern "C" fn cuCtxGetCurrent(e: &Provider<'_>, pctx: *mut CUcontext) -> Result<CUresult, Refused> {
    enter(e, "cuCtxGetCurrent")?;
    let current = context(e, "cuCtxGetCurrent").map_or(ptr::null_mut(), |(id, _)| handle(id));
    // SAFETY: the caller's place for the context.
    unsafe { put(pctx, current) }
}

#[fake(entry = cuda::cuCtxPushCurrent_v2, on = ctx)]
pub(super) extern "C" fn cuCtxPushCurrent_v2(e: &Provider<'_>, ctx: CUcontext) -> Result<CUresult, Refused> {
    enter(e, "cuCtxPushCurrent")?;
    let (id, _) = named(e, ctx, "cuCtxPushCurrent")?;
    push(e, id);
    Ok(OK)
}

#[fake(entry = cuda::cuCtxPopCurrent_v2)]
pub(super) unsafe extern "C" fn cuCtxPopCurrent_v2(e: &Provider<'_>, pctx: *mut CUcontext) -> Result<CUresult, Refused> {
    enter(e, "cuCtxPopCurrent")?;
    let id = pop(e).ok_or(no(CUresult::INVALID_CONTEXT))?;
    if !pctx.is_null() {
        // SAFETY: the caller's place for the context, which may be null.
        unsafe { pctx.write(handle(id)) };
    }
    Ok(OK)
}

#[fake(entry = cuda::cuCtxGetDevice)]
pub(super) unsafe extern "C" fn cuCtxGetDevice(e: &Provider<'_>, device: *mut CUdevice) -> Result<CUresult, Refused> {
    let (_, card) = context(e, "cuCtxGetDevice")?;
    // SAFETY: the caller's place for the device.
    unsafe { put(device, device_of(e, card)) }
}

/// The card's streams have six priorities, from 0 to -5.
#[fake(entry = cuda::cuCtxGetStreamPriorityRange)]
pub(super) unsafe extern "C" fn cuCtxGetStreamPriorityRange(e: &Provider<'_>, leastPriority: *mut c_int, greatestPriority: *mut c_int) -> Result<CUresult, Refused> {
    working(e, "cuCtxGetStreamPriorityRange")?;
    for (at, value) in [(leastPriority, 0), (greatestPriority, -5)] {
        if !at.is_null() {
            // SAFETY: the caller's place for the number, which may be null.
            unsafe { at.write(value) };
        }
    }
    Ok(OK)
}

#[fake(entry = cuda::cuCtxSynchronize)]
pub(super) extern "C" fn cuCtxSynchronize(e: &Provider<'_>) -> Result<CUresult, Refused> {
    let (id, card) = working(e, "cuCtxSynchronize")?;
    quiet(e, card, id, "cuCtxSynchronize")?;
    e.card(card, |gpu, _| gpu.memory.publish());
    Ok(OK)
}

#[fake(entry = cuda::cuCtxEnablePeerAccess, on = peerContext)]
pub(super) extern "C" fn cuCtxEnablePeerAccess(e: &Provider<'_>, peerContext: CUcontext, Flags: c_uint) -> Result<CUresult, Refused> {
    context(e, "cuCtxEnablePeerAccess")?;
    named(e, peerContext, "cuCtxEnablePeerAccess")?;
    if Flags != 0 {
        return Err(INVALID_VALUE);
    }
    Err(no(CUresult::PEER_ACCESS_UNSUPPORTED))
}
