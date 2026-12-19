//! Protection domains, registrations and windows.

use core::{
    ffi::{c_int, c_uint, c_void},
    ptr::NonNull,
};
use std::os::fd::BorrowedFd;

use cleantest_sim::{
    device::Route,
    provider::{Provider, fake},
};
use devlib_ibverbs as verbs;
use devlib_ibverbs::abi::{ibv_access_flags, ibv_context, ibv_mr, ibv_mw, ibv_mw_type, ibv_pd};

use super::{EINVAL, Refused, answer, card_of, code, gone, made};
use crate::nic::{Bytes, Wanted};

#[fake(entry = verbs::ibv_alloc_pd, on = context)]
pub(super) extern "C" fn ibv_alloc_pd(e: &Provider<'_>, context: *mut ibv_context) -> Result<*mut ibv_pd, Refused> {
    let card = card_of(e, context, "ibv_alloc_pd")?;
    let pd = e.card(card, |nic, _| nic.allocate_domain(context.addr()));
    made(e, card, pd)
}

#[fake(entry = verbs::ibv_dealloc_pd, on = pd)]
pub(super) extern "C" fn ibv_dealloc_pd(e: &Provider<'_>, pd: *mut ibv_pd) -> Result<c_int, Refused> {
    let card = card_of(e, pd, "ibv_dealloc_pd")?;
    answer(e.card(card, |nic, _| nic.free_domain(pd.addr())))?;
    gone(e, pd);
    Ok(0)
}

/// Registers the program's `[addr, addr + length)`, which the card knows by `iova`.
///
/// # Safety
///
/// What the program promises `ibv_reg_mr`: the range is its own, and valid until the
/// registration is let go.
unsafe fn register(e: &Provider<'_>, pd: *mut ibv_pd, (addr, length): (*mut c_void, usize), iova: u64, access: c_uint, call: &str) -> Result<*mut ibv_mr, Refused> {
    let card = card_of(e, pd, call)?;
    let start = NonNull::new(addr.cast::<u8>()).filter(|_| length > 0).ok_or(EINVAL)?;
    // A request names the memory by this number alone.
    let address = addr.expose_provenance();
    // SAFETY: by the function's contract.
    let memory = unsafe { e.memories().register_memory(&format!("registration {address:#x}"), start, length) };
    let wanted = Wanted {
        domain: pd.addr(),
        bytes: Bytes::Program(memory.clone()),
        address,
        iova,
        len: length,
        access: ibv_access_flags(access),
    };
    let mr = e.card(card, |nic, out| nic.register(wanted, out));
    if mr.is_err() {
        memory.release();
    }
    made(e, card, mr)
}

#[fake(entry = verbs::ibv_reg_mr, on = pd)]
pub(super) unsafe extern "C" fn ibv_reg_mr(e: &Provider<'_>, pd: *mut ibv_pd, addr: *mut c_void, length: usize, access: c_int) -> Result<*mut ibv_mr, Refused> {
    let iova = addr.addr() as u64;
    // SAFETY: the caller's promise, whole.
    unsafe { register(e, pd, (addr, length), iova, access.cast_unsigned(), "ibv_reg_mr") }
}

#[fake(entry = verbs::ibv_reg_mr_iova2, on = pd)]
pub(super) unsafe extern "C" fn ibv_reg_mr_iova2(e: &Provider<'_>, pd: *mut ibv_pd, addr: *mut c_void, length: usize, iova: u64, access: c_uint) -> Result<*mut ibv_mr, Refused> {
    // SAFETY: the caller's promise, whole.
    unsafe { register(e, pd, (addr, length), iova, access, "ibv_reg_mr_iova2") }
}

/// Registers device memory by the dma-buf that stands for it. `EINVAL` for a descriptor that is
/// none, `ENOMEM` for one its exporter shares with its own device's libraries alone.
#[fake(entry = verbs::ibv_reg_dmabuf_mr, on = pd)]
pub(super) unsafe extern "C" fn ibv_reg_dmabuf_mr(e: &Provider<'_>, pd: *mut ibv_pd, offset: u64, length: usize, iova: u64, fd: c_int, access: c_int) -> Result<*mut ibv_mr, Refused> {
    let card = card_of(e, pd, "ibv_reg_dmabuf_mr")?;
    if fd < 0 {
        return Err(code(libc::EBADF));
    }
    // SAFETY: not negative, so open by the caller's promise, for this call.
    let buffer = e.memories().dma_buf(unsafe { BorrowedFd::borrow_raw(fd) }).ok_or(EINVAL)?;
    if buffer.route() == Route::DeviceOnly {
        return Err(code(libc::ENOMEM));
    }
    let memory = buffer.memory().clone();
    let offset = usize::try_from(offset).map_err(|_| EINVAL)?;
    let inside = offset.checked_add(length).is_some_and(|end| end <= memory.len());
    if length == 0 || !inside || iova & 0xfff != offset as u64 & 0xfff {
        return Err(EINVAL);
    }
    let wanted = Wanted {
        domain: pd.addr(),
        bytes: Bytes::Device(memory, offset),
        address: 0,
        iova,
        len: length,
        access: ibv_access_flags(access.cast_unsigned()),
    };
    let mr = e.card(card, |nic, out| nic.register(wanted, out));
    made(e, card, mr)
}

/// Lets a registration go, though a window be bound to it.
#[fake(entry = verbs::ibv_dereg_mr, on = mr)]
pub(super) extern "C" fn ibv_dereg_mr(e: &Provider<'_>, mr: *mut ibv_mr) -> Result<c_int, Refused> {
    let card = card_of(e, mr, "ibv_dereg_mr")?;
    let bytes = e.card(card, |nic, _| nic.deregister(mr.addr())).map_err(code)?;
    if let Bytes::Program(memory) = bytes {
        memory.release();
    }
    gone(e, mr);
    Ok(0)
}

#[fake(entry = verbs::alloc_mw, on = pd)]
pub(super) extern "C" fn alloc_mw(e: &Provider<'_>, pd: *mut ibv_pd, r#type: ibv_mw_type) -> Result<*mut ibv_mw, Refused> {
    let card = card_of(e, pd, "ibv_alloc_mw")?;
    let mw = e.card(card, |nic, out| nic.allocate_window(pd.addr(), r#type, out));
    made(e, card, mw)
}

#[fake(entry = verbs::dealloc_mw, on = mw)]
pub(super) extern "C" fn dealloc_mw(e: &Provider<'_>, mw: *mut ibv_mw) -> Result<c_int, Refused> {
    let card = card_of(e, mw, "ibv_dealloc_mw")?;
    answer(e.card(card, |nic, _| nic.free_window(mw.addr())))?;
    gone(e, mw);
    Ok(0)
}
