//! `libibverbs.so.1`: the functions a program calls, each of which finds the card its handle is
//! on and tells it what the C function says.
//!
//! A handle the library never gave, or gave and took back, is undefined behaviour in C; here it
//! fails the test and answers `EINVAL`.

mod devices;
mod memory;
mod pairs;
mod queues;

use core::{ffi::c_int, num::NonZeroI32, sync::atomic::AtomicPtr, time::Duration};
use std::{
    collections::BTreeMap,
    ffi::CString,
    os::fd::{FromRawFd as _, OwnedFd},
    sync::Arc,
};

use cleantest_sim::{
    device::Card,
    provider::{Provider, library_fakes},
};
use devlib_ibverbs::abi::ibv_device;
use worldports::{Interest, LibraryFd, PollEntry, StatusFlags, Timestamp, prelude::*};

use crate::nic::{Errno, RdmaNic, Taken};
use {devices::*, memory::*, pairs::*, queues::*};

library_fakes! {
    /// libibverbs, simulated, with the cards it drives.
    name: PROVIDERS,
    "libibverbs.so.1": {
        fakes: [
            { symbol: ibv_get_device_list, node: "IBVERBS_1.1", default: true, function: ibv_get_device_list },
            { symbol: ibv_free_device_list, node: "IBVERBS_1.1", default: true, function: ibv_free_device_list },
            { symbol: ibv_get_device_name, node: "IBVERBS_1.1", default: true, function: ibv_get_device_name },
            { symbol: ibv_get_device_guid, node: "IBVERBS_1.1", default: true, function: ibv_get_device_guid },
            { symbol: ibv_open_device, node: "IBVERBS_1.1", default: true, function: ibv_open_device },
            { symbol: ibv_close_device, node: "IBVERBS_1.1", default: true, function: ibv_close_device },
            { symbol: ibv_query_device, node: "IBVERBS_1.1", default: true, function: ibv_query_device },
            { symbol: ibv_query_gid, node: "IBVERBS_1.1", default: true, function: ibv_query_gid },
            { symbol: _ibv_query_gid_ex, node: "IBVERBS_1.11", default: true, function: _ibv_query_gid_ex },
            { symbol: ibv_query_port, node: "IBVERBS_1.1", default: true, function: ibv_query_port },
            { symbol: ibv_query_pkey, node: "IBVERBS_1.1", default: true, function: ibv_query_pkey },
            { symbol: ibv_get_pkey_index, node: "IBVERBS_1.5", default: true, function: ibv_get_pkey_index },
            { symbol: ibv_fork_init, node: "IBVERBS_1.1", default: true, function: ibv_fork_init },
            { symbol: ibv_is_fork_initialized, node: "IBVERBS_1.13", default: true, function: ibv_is_fork_initialized },
            { symbol: ibv_get_async_event, node: "IBVERBS_1.1", default: true, function: ibv_get_async_event },
            { symbol: ibv_ack_async_event, node: "IBVERBS_1.1", default: true, function: ibv_ack_async_event },
            { symbol: ibv_alloc_pd, node: "IBVERBS_1.1", default: true, function: ibv_alloc_pd },
            { symbol: ibv_dealloc_pd, node: "IBVERBS_1.1", default: true, function: ibv_dealloc_pd },
            { symbol: ibv_reg_mr, node: "IBVERBS_1.1", default: true, function: ibv_reg_mr },
            { symbol: ibv_reg_mr_iova2, node: "IBVERBS_1.8", default: true, function: ibv_reg_mr_iova2 },
            { symbol: ibv_reg_dmabuf_mr, node: "IBVERBS_1.12", default: true, function: ibv_reg_dmabuf_mr },
            { symbol: ibv_dereg_mr, node: "IBVERBS_1.1", default: true, function: ibv_dereg_mr },
            { symbol: ibv_create_comp_channel, node: "IBVERBS_1.0", default: true, function: ibv_create_comp_channel },
            { symbol: ibv_destroy_comp_channel, node: "IBVERBS_1.0", default: true, function: ibv_destroy_comp_channel },
            { symbol: ibv_create_cq, node: "IBVERBS_1.1", default: true, function: ibv_create_cq },
            { symbol: ibv_resize_cq, node: "IBVERBS_1.1", default: true, function: ibv_resize_cq },
            { symbol: ibv_destroy_cq, node: "IBVERBS_1.1", default: true, function: ibv_destroy_cq },
            { symbol: ibv_get_cq_event, node: "IBVERBS_1.1", default: true, function: ibv_get_cq_event },
            { symbol: ibv_ack_cq_events, node: "IBVERBS_1.1", default: true, function: ibv_ack_cq_events },
            { symbol: ibv_create_srq, node: "IBVERBS_1.1", default: true, function: ibv_create_srq },
            { symbol: ibv_modify_srq, node: "IBVERBS_1.1", default: true, function: ibv_modify_srq },
            { symbol: ibv_query_srq, node: "IBVERBS_1.1", default: true, function: ibv_query_srq },
            { symbol: ibv_destroy_srq, node: "IBVERBS_1.1", default: true, function: ibv_destroy_srq },
            { symbol: ibv_create_qp, node: "IBVERBS_1.1", default: true, function: ibv_create_qp },
            { symbol: ibv_modify_qp, node: "IBVERBS_1.1", default: true, function: ibv_modify_qp },
            { symbol: ibv_query_qp, node: "IBVERBS_1.1", default: true, function: ibv_query_qp },
            { symbol: ibv_destroy_qp, node: "IBVERBS_1.1", default: true, function: ibv_destroy_qp },
        ],
    },
    cards: [RdmaNic],
}

/// A call's refusal.
type Refused = NonZeroI32;

const EINVAL: Refused = NonZeroI32::new(libc::EINVAL).expect("not zero");
const EBUSY: Refused = NonZeroI32::new(libc::EBUSY).expect("not zero");

fn code(errno: Errno) -> Refused {
    NonZeroI32::new(errno).unwrap_or(EINVAL)
}

/// A device as the list names it: the program's pointer is to this.
#[derive(Debug)]
struct Listed {
    name: CString,
    card: Card<RdmaNic>,
}

impl Listed {
    fn as_ptr(self: &Arc<Self>) -> *mut ibv_device {
        Arc::as_ptr(self).cast_mut().cast()
    }
}

/// What the library holds in one world.
#[derive(Clone, Debug, Default)]
struct Library {
    devices: Vec<Arc<Listed>>,
    lists: BTreeMap<usize, Arc<[AtomicPtr<ibv_device>]>>,
    /// The card each live object is on, by its structure's address.
    objects: BTreeMap<usize, Card<RdmaNic>>,
    fork_safe: bool,
}

/// The card a device of the library's list, or of an open context, stands for; `None` for a
/// pointer that is none of the list's. `e` may be another file's.
#[must_use]
pub fn card_of_device(e: &Provider<'_>, device: *mut ibv_device) -> Option<Card<RdmaNic>> {
    let verbs = e.library("libibverbs.so.1")?;
    verbs.state(|l: &mut Library| l.devices.iter().find(|d| d.as_ptr() == device).map(|d| d.card))
}

/// The card the object at `handle` is on. A handle that is none fails the test.
fn card_of<T>(e: &Provider<'_>, handle: *mut T, call: &str) -> Result<Card<RdmaNic>, Refused> {
    let found = e.state(|l: &mut Library| l.objects.get(&handle.addr()).copied());
    found.ok_or_else(|| {
        e.fail(format!("{call} was given {handle:p}, which is no live object of libibverbs"));
        EINVAL
    })
}

/// Remembers the card a new object is on, and answers the program's pointer to it.
fn made<T>(e: &Provider<'_>, card: Card<RdmaNic>, object: Result<*mut T, Errno>) -> Result<*mut T, Refused> {
    let object = object.map_err(code)?;
    e.state(|l: &mut Library| l.objects.insert(object.addr(), card));
    Ok(object)
}

/// Forgets a destroyed object.
fn gone<T>(e: &Provider<'_>, object: *mut T) {
    e.state(|l: &mut Library| l.objects.remove(&object.addr()));
}

fn answer(done: Result<(), Errno>) -> Result<c_int, Refused> {
    done.map(|()| 0).map_err(code)
}

/// A descriptor readable while an event waits, which each read takes one of. It is made
/// blocking, as the library's are: the program says otherwise if it wants to.
fn event_descriptor() -> Result<OwnedFd, Refused> {
    // SAFETY: the call takes no pointer.
    let fd = unsafe { libc::eventfd(0, libc::EFD_SEMAPHORE | libc::EFD_CLOEXEC) };
    if fd < 0 {
        return Err(code(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EMFILE)));
    }
    // SAFETY: the call just opened it, for this value alone.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Takes `n` events off a descriptor's count: those that went with what they were about.
///
/// # Safety
///
/// `fd` is an open event descriptor.
unsafe fn discard(e: &Provider<'_>, fd: c_int, n: u32) {
    // SAFETY: by the function's contract.
    let fd = unsafe { LibraryFd::borrow_raw(fd) };
    for _ in 0..n {
        if !matches!(e.os().eventfd_read(&fd), Ok(Some(_))) {
            return;
        }
    }
}

/// Waits for an event on `fd` and takes it, unless the program made the descriptor
/// non-blocking: `EAGAIN` then.
///
/// # Safety
///
/// `fd` is an open event descriptor, for as long as the call takes.
unsafe fn wait_for<T>(e: &Provider<'_>, fd: c_int, mut take: impl FnMut() -> Taken<T>) -> Result<T, Refused> {
    // SAFETY: by the function's contract.
    let fd = unsafe { LibraryFd::borrow_raw(fd) };
    let failed = |error: std::io::Error| code(error.raw_os_error().unwrap_or(libc::EIO));
    let waits = !e.os().fcntl_getfl(&fd).map_err(failed)?.contains(StatusFlags::NONBLOCK);
    loop {
        if e.os().eventfd_read(&fd).map_err(failed)?.is_some() {
            if let Taken::Event(event) = take() {
                return Ok(event);
            }
            continue;
        }
        if !waits {
            return Err(code(libc::EAGAIN));
        }
        let mut entries = [PollEntry::new(&fd, Interest::READABLE)];
        e.os().poll_by(&mut entries, Timestamp::MAX).map_err(failed)?;
    }
}

/// Waits until the program has acknowledged every event it took about an object, as the
/// library's destroy does. A program that never does would wait for good: here it fails the
/// test after a second of the world's time.
fn settle(e: &Provider<'_>, card: Card<RdmaNic>, object: usize, call: &str) -> Result<(), Refused> {
    const PATIENCE: Duration = Duration::from_secs(1);
    const LOOK: Duration = Duration::from_micros(10);
    let until = e.clock().now() + PATIENCE;
    loop {
        let owed = e.card(card, |nic, _| nic.owed(object));
        if owed == 0 {
            return Ok(());
        }
        let now = e.clock().now();
        if now >= until {
            e.fail(format!("{call} waits for good: {owed} events of the object were taken and never acknowledged"));
            return Err(EBUSY);
        }
        e.clock().sleep_by(now + LOOK);
    }
}
