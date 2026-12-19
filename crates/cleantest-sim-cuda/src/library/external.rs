//! Another library's memory and semaphores, imported through a descriptor.
//!
//! The real driver takes a length the memory does not have, and a semaphore for memory, and says
//! nothing: what is done through such an import is undefined. Here it fails the test.

use core::ffi::{c_int, c_uint};
use std::{
    io,
    os::fd::{BorrowedFd, FromRawFd as _, OwnedFd},
};

use cleantest_sim::{
    device::{Card, DeviceMemory, MapOptions, SharedKind},
    provider::{Provider, fake},
};
use devlib_cuda as cuda;
use devlib_cuda::abi::{
    CUDA_EXTERNAL_MEMORY_BUFFER_DESC, CUDA_EXTERNAL_MEMORY_HANDLE_DESC, CUDA_EXTERNAL_SEMAPHORE_HANDLE_DESC, CUDA_EXTERNAL_SEMAPHORE_SIGNAL_PARAMS, CUDA_EXTERNAL_SEMAPHORE_WAIT_PARAMS, CUdeviceptr,
    CUexternalMemory, CUexternalMemoryHandleType, CUexternalSemaphore, CUexternalSemaphoreHandleType, CUresult, CUstream,
};

use super::{Answer, INVALID_VALUE, Kind, OK, Refused, gone, handle, no, number, object, put, streams::submit, why, working};
use crate::{
    gpu::{Gpu, Op, Semaphore},
    model::GRANULARITY,
};

/// `CUDA_EXTERNAL_MEMORY_DEDICATED`.
const DEDICATED: u32 = 1;
const UNKNOWN: Refused = no(CUresult::UNKNOWN);

/// Ends the library's handle on `memory`, unless it has it open in another way.
pub(super) fn retire(e: &Provider<'_>, card: Card<Gpu>, memory: &DeviceMemory) {
    if !e.card(card, |gpu, _| gpu.memory.has_open(memory)) {
        memory.retire();
    }
}

/// The program's descriptor, for the length of a call.
///
/// # Safety
///
/// `fd` is open until the call returns, or is the number of no descriptor.
unsafe fn lent<'a>(fd: c_int) -> Result<BorrowedFd<'a>, Refused> {
    if fd < 0 {
        return Err(UNKNOWN);
    }
    // SAFETY: not negative, and the caller's promise.
    Ok(unsafe { BorrowedFd::borrow_raw(fd) })
}

/// Closes a descriptor the library has taken over.
///
/// # Safety
///
/// `fd` is open, and the program gave it away.
unsafe fn close(fd: c_int) {
    // SAFETY: the caller's.
    drop(unsafe { OwnedFd::from_raw_fd(fd) });
}

/// The pages memory is made of, the host's and the card's. The size to say is the one its maker
/// asked for, and what is shared is whole pages.
const PAGES: [u64; 2] = [1 << 12, 1 << 16];

/// Imports memory another library exported. The driver closes the descriptor, also one that it
/// refuses.
#[fake(entry = cuda::cuImportExternalMemory)]
pub(super) unsafe extern "C" fn cuImportExternalMemory(e: &Provider<'_>, extMem_out: *mut CUexternalMemory, memHandleDesc: *const CUDA_EXTERNAL_MEMORY_HANDLE_DESC) -> Result<CUresult, Refused> {
    let call = "cuImportExternalMemory";
    let (context, card) = working(e, call)?;
    if extMem_out.is_null() || memHandleDesc.is_null() {
        return Err(INVALID_VALUE);
    }
    // SAFETY: the caller's structure.
    let asked = unsafe { memHandleDesc.read() };
    if asked.r#type != CUexternalMemoryHandleType::OPAQUE_FD {
        e.fail(format!("{call}: the simulated library imports opaque descriptors, and not handle type {}", asked.r#type.0));
        return Err(no(CUresult::NOT_SUPPORTED));
    }
    if asked.size == 0 || asked.flags & !DEDICATED != 0 {
        return Err(INVALID_VALUE);
    }
    // SAFETY: the type says which member it is.
    let fd = unsafe { asked.handle.fd };
    // SAFETY: the caller's descriptor, open for the call.
    let from = unsafe { lent(fd) }?;
    let shared = match e.memories().shared(from) {
        Ok(shared) => shared,
        Err(why) => {
            // Something is open there, and nothing a library exported.
            if why.kind() == io::ErrorKind::InvalidInput {
                // SAFETY: read through just now, and the driver's to close.
                unsafe { close(fd) };
            }
            return Err(UNKNOWN);
        }
    };
    let uuid = e.card(card, |gpu, _| gpu.uuid.clone());
    let wrong = if shared.kind != SharedKind::Memory {
        Some("the descriptor is of a semaphore".into())
    } else if shared.device.as_ref().is_some_and(|d| *d != uuid) {
        Some("the memory is another GPU's".into())
    } else if PAGES.iter().all(|page| asked.size.next_multiple_of(*page) != shared.len as u64) {
        Some(format!("the memory was said to have {} bytes, and has {}", asked.size, shared.len))
    } else {
        None
    };
    if let Some(wrong) = wrong {
        e.fail(format!("{call}: {wrong}; the real driver takes it and says nothing"));
        // SAFETY: read through just now, and the driver's to close.
        unsafe { close(fd) };
        return Err(UNKNOWN);
    }
    let how = MapOptions::new().device_only();
    let how = if shared.device.is_some() { how.on(uuid) } else { how };
    let memory = e.memories().import_shared(call, from, how).map_err(|_| UNKNOWN)?;
    // SAFETY: read through just now, and the driver's to close.
    unsafe { close(fd) };
    let id = number(e, Kind::Import, card);
    e.card(card, |gpu, _| gpu.memory.open(id, memory, asked.size, context));
    // SAFETY: the caller's place for the handle.
    unsafe { put(extMem_out, handle(id)) }
}

/// Maps a part of an import, each time at addresses of its own.
#[fake(entry = cuda::cuExternalMemoryGetMappedBuffer, on = extMem)]
pub(super) unsafe extern "C" fn cuExternalMemoryGetMappedBuffer(
    e: &Provider<'_>,
    devPtr: *mut CUdeviceptr,
    extMem: CUexternalMemory,
    bufferDesc: *const CUDA_EXTERNAL_MEMORY_BUFFER_DESC,
) -> Result<CUresult, Refused> {
    let call = "cuExternalMemoryGetMappedBuffer";
    working(e, call)?;
    if devPtr.is_null() || extMem.is_null() || bufferDesc.is_null() {
        return Err(INVALID_VALUE);
    }
    let (id, card) = object(e, extMem, Kind::Import, call)?;
    // SAFETY: the caller's structure.
    let asked = unsafe { bufferDesc.read() };
    if asked.flags != 0 || !e.card(card, |gpu, _| gpu.memory.is_in_import(id, asked.offset, asked.size)) {
        return Err(INVALID_VALUE);
    }
    let len = |n: u64| usize::try_from(n).map_err(|_| INVALID_VALUE);
    let (offset, size) = (len(asked.offset)?, len(asked.size)?);
    // Enough to begin at a multiple of what a mapping is made of.
    let pages = e.memories().map_device_only(call, offset + size + GRANULARITY);
    let at = e.card(card, |gpu, _| gpu.memory.map_import(id, pages, offset, size)).map_err(why)?;
    // SAFETY: the caller's place for the address.
    unsafe { put(devPtr, at) }
}

#[fake(entry = cuda::cuDestroyExternalMemory, on = extMem)]
pub(super) extern "C" fn cuDestroyExternalMemory(e: &Provider<'_>, extMem: CUexternalMemory) -> Result<CUresult, Refused> {
    let call = "cuDestroyExternalMemory";
    working(e, call)?;
    if extMem.is_null() {
        return Err(INVALID_VALUE);
    }
    let (id, card) = object(e, extMem, Kind::Import, call)?;
    let Some(memory) = e.card(card, |gpu, _| gpu.memory.close(id)) else {
        e.fail(format!("{call}: a buffer is still mapped from {extMem:p}"));
        return Err(INVALID_VALUE);
    };
    gone(e, id);
    retire(e, card, &memory);
    Ok(OK)
}

/// Imports a semaphore another library exported. The driver closes the descriptor once it has
/// succeeded, and leaves one that it refuses open.
#[fake(entry = cuda::cuImportExternalSemaphore)]
pub(super) unsafe extern "C" fn cuImportExternalSemaphore(
    e: &Provider<'_>,
    extSem_out: *mut CUexternalSemaphore,
    semHandleDesc: *const CUDA_EXTERNAL_SEMAPHORE_HANDLE_DESC,
) -> Result<CUresult, Refused> {
    let call = "cuImportExternalSemaphore";
    let (context, card) = working(e, call)?;
    if extSem_out.is_null() || semHandleDesc.is_null() {
        return Err(INVALID_VALUE);
    }
    // SAFETY: the caller's structure.
    let asked = unsafe { semHandleDesc.read() };
    let kind = match asked.r#type {
        CUexternalSemaphoreHandleType::OPAQUE_FD => SharedKind::Binary,
        CUexternalSemaphoreHandleType::TIMELINE_SEMAPHORE_FD => SharedKind::Timeline,
        other => {
            e.fail(format!("{call}: the simulated library imports opaque descriptors, and not handle type {}", other.0));
            return Err(no(CUresult::NOT_SUPPORTED));
        }
    };
    if asked.flags != 0 {
        return Err(INVALID_VALUE);
    }
    // SAFETY: the type says which member it is.
    let fd = unsafe { asked.handle.fd };
    // SAFETY: the caller's descriptor, open for the call.
    let from = unsafe { lent(fd) }?;
    let shared = e.memories().shared(from).map_err(|_| UNKNOWN)?;
    if shared.kind != kind {
        e.fail(format!(
            "{call}: the descriptor is of a {:?}, and was said to be of a {kind:?}; the real driver takes it and says nothing",
            shared.kind
        ));
        return Err(UNKNOWN);
    }
    let word = e.memories().import_semaphore(call, from).map_err(|_| UNKNOWN)?;
    // SAFETY: read through just now, and the driver's to close.
    unsafe { close(fd) };
    let id = number(e, Kind::Semaphore, card);
    e.card(card, |gpu, _| gpu.semaphores.insert(id, Semaphore::new(word, context)));
    // SAFETY: the caller's place for the handle.
    unsafe { put(extSem_out, handle(id)) }
}

#[fake(entry = cuda::cuDestroyExternalSemaphore, on = extSem)]
pub(super) extern "C" fn cuDestroyExternalSemaphore(e: &Provider<'_>, extSem: CUexternalSemaphore) -> Result<CUresult, Refused> {
    let call = "cuDestroyExternalSemaphore";
    working(e, call)?;
    if extSem.is_null() {
        return Err(INVALID_VALUE);
    }
    let (id, card) = object(e, extSem, Kind::Semaphore, call)?;
    e.card(card, |gpu, out| gpu.close_semaphore(id, out));
    gone(e, id);
    Ok(OK)
}

/// Queues one piece of work for each of the program's semaphores.
///
/// # Safety
///
/// `semaphores` is null or valid for reads of `count` handles.
unsafe fn queue_each(e: &Provider<'_>, on: CUstream, (semaphores, count): (*const CUexternalSemaphore, c_uint), call: &str, op: impl Fn(u64, usize) -> Result<Op, Refused>) -> Answer {
    working(e, call)?;
    if semaphores.is_null() || count == 0 {
        return Err(INVALID_VALUE);
    }
    let mut ops = Vec::new();
    for i in 0..count as usize {
        // SAFETY: the caller's `count` handles.
        let (id, _) = object(e, unsafe { semaphores.wrapping_add(i).read() }, Kind::Semaphore, call)?;
        ops.push(op(id, i)?);
    }
    for op in ops {
        submit(e, on, call, op)?;
    }
    Ok(OK)
}

/// `flags` are for a kind of semaphore that is not simulated.
fn plain(e: &Provider<'_>, flags: c_uint, call: &str) -> Result<(), Refused> {
    if flags == 0 {
        return Ok(());
    }
    e.fail(format!("{call}: the simulated library has none of the flags {flags:#x}"));
    Err(INVALID_VALUE)
}

#[fake(entry = cuda::cuSignalExternalSemaphoresAsync, on = stream)]
pub(super) unsafe extern "C" fn cuSignalExternalSemaphoresAsync(
    e: &Provider<'_>,
    extSemArray: *const CUexternalSemaphore,
    paramsArray: *const CUDA_EXTERNAL_SEMAPHORE_SIGNAL_PARAMS,
    numExtSems: c_uint,
    stream: CUstream,
) -> Result<CUresult, Refused> {
    let call = "cuSignalExternalSemaphoresAsync";
    if paramsArray.is_null() {
        return Err(INVALID_VALUE);
    }
    let signal = |semaphore, i| {
        // SAFETY: the caller's `numExtSems` structures.
        let asked = unsafe { paramsArray.wrapping_add(i).read() };
        plain(e, asked.flags, call)?;
        let value = asked.params.fence.value;
        Ok(Op::Signal { semaphore, value })
    };
    // SAFETY: the caller's `numExtSems` handles.
    unsafe { queue_each(e, stream, (extSemArray, numExtSems), call, signal) }
}

#[fake(entry = cuda::cuWaitExternalSemaphoresAsync, on = stream)]
pub(super) unsafe extern "C" fn cuWaitExternalSemaphoresAsync(
    e: &Provider<'_>,
    extSemArray: *const CUexternalSemaphore,
    paramsArray: *const CUDA_EXTERNAL_SEMAPHORE_WAIT_PARAMS,
    numExtSems: c_uint,
    stream: CUstream,
) -> Result<CUresult, Refused> {
    let call = "cuWaitExternalSemaphoresAsync";
    if paramsArray.is_null() {
        return Err(INVALID_VALUE);
    }
    let take = |semaphore, i| {
        // SAFETY: the caller's `numExtSems` structures.
        let asked = unsafe { paramsArray.wrapping_add(i).read() };
        plain(e, asked.flags, call)?;
        let value = asked.params.fence.value;
        Ok(Op::Take { semaphore, value })
    };
    // SAFETY: the caller's `numExtSems` handles.
    unsafe { queue_each(e, stream, (extSemArray, numExtSems), call, take) }
}
