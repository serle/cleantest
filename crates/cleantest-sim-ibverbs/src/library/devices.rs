//! Devices: the list, the open context, its facts and its events.

use core::{
    ffi::{c_char, c_int},
    mem::{offset_of, size_of},
    ptr,
    sync::atomic::AtomicPtr,
};
use std::{ffi::CString, os::fd::AsRawFd as _, sync::Arc};

use cleantest_sim::provider::{Provider, fake};
use devlib_ibverbs as verbs;
use devlib_ibverbs::abi::{
    __be16, __be64, _compat_ibv_port_attr, ibv_async_event, ibv_async_event_element, ibv_context, ibv_context_ops, ibv_device, ibv_device_attr, ibv_device_attr_ex, ibv_event_type, ibv_fork_status,
    ibv_gid, ibv_gid_entry, ibv_port_attr, ibv_query_device_ex_input, verbs_context,
};

use super::{EINVAL, Library, Listed, Refused, alloc_mw, card_of, code, dealloc_mw, event_descriptor, gone, made, poll_cq, post_recv, post_send, post_srq_recv, req_notify_cq, wait_for};
use crate::nic::RdmaNic;

/// The one partition key every port has: the default, with full membership.
const PKEY: __be16 = 0xffff;

/// The devices of the world, listed once, so a device has one address for the world's life.
fn devices(e: &Provider<'_>) -> Vec<Arc<Listed>> {
    let cards = e.cards::<RdmaNic>();
    e.state(|l: &mut Library| {
        if l.devices.is_empty() {
            let listed = cards.into_iter().map(|(name, card)| Listed {
                name: CString::new(name).unwrap_or_default(),
                card,
            });
            l.devices = listed.map(Arc::new).collect();
        }
        l.devices.clone()
    })
}

fn listed(e: &Provider<'_>, device: *mut ibv_device, call: &str) -> Result<Arc<Listed>, Refused> {
    devices(e).into_iter().find(|d| ptr::eq(d.as_ptr(), device)).ok_or_else(|| {
        e.fail(format!("{call} was given {device:p}, which is no device of the list"));
        EINVAL
    })
}

/// Lists the devices, the list ending in null.
#[fake(entry = verbs::ibv_get_device_list, refused = none_listed)]
pub(super) unsafe extern "C" fn ibv_get_device_list(e: &Provider<'_>, num_devices: *mut c_int) -> Result<*mut *mut ibv_device, Refused> {
    let devices = devices(e);
    let list: Arc<[AtomicPtr<ibv_device>]> = devices.iter().map(|d| d.as_ptr()).chain([ptr::null_mut()]).map(AtomicPtr::new).collect();
    let at = list.as_ptr().cast_mut().cast::<*mut ibv_device>();
    e.state(|l: &mut Library| l.lists.insert(at.addr(), list));
    if !num_devices.is_null() {
        // SAFETY: not null, so the caller's place for the count.
        unsafe { num_devices.write(c_int::try_from(devices.len()).unwrap_or(c_int::MAX)) };
    }
    Ok(at)
}

/// A refused list is of no devices.
unsafe fn none_listed(num_devices: *mut c_int) {
    if !num_devices.is_null() {
        // SAFETY: not null, so the caller's place for the count.
        unsafe { num_devices.write(0) };
    }
}

#[fake(entry = verbs::ibv_free_device_list, on = list)]
pub(super) extern "C" fn ibv_free_device_list(e: &Provider<'_>, list: *mut *mut ibv_device) {
    let freed = e.state(|l: &mut Library| l.lists.remove(&list.addr()));
    if freed.is_none() {
        e.fail(format!("ibv_free_device_list was given {list:p}, which is no list of libibverbs, or one freed before"));
    }
}

#[fake(entry = verbs::ibv_get_device_name, on = device)]
pub(super) extern "C" fn ibv_get_device_name(e: &Provider<'_>, device: *mut ibv_device) -> *const c_char {
    // The world keeps the device, and so the name, to its end.
    listed(e, device, "ibv_get_device_name").map_or(ptr::null(), |d| d.name.as_ptr())
}

#[fake(entry = verbs::ibv_get_device_guid, on = device)]
pub(super) extern "C" fn ibv_get_device_guid(e: &Provider<'_>, device: *mut ibv_device) -> __be64 {
    listed(e, device, "ibv_get_device_guid").map_or(0, |d| e.card(d.card, |nic, _| nic.guid().to_be()))
}

/// The table an open device answers its data path through, and which of the extended calls it
/// has.
fn whole(device: *mut ibv_device, async_fd: c_int) -> verbs_context {
    let ops = ibv_context_ops {
        alloc_mw: Some(alloc_mw),
        dealloc_mw: Some(dealloc_mw),
        poll_cq: Some(poll_cq),
        req_notify_cq: Some(req_notify_cq),
        post_srq_recv: Some(post_srq_recv),
        post_send: Some(post_send),
        post_recv: Some(post_recv),
        ..Default::default()
    };
    verbs_context {
        query_port: Some(query_port),
        query_device_ex: Some(query_device_ex),
        sz: size_of::<verbs_context>(),
        context: ibv_context {
            device,
            ops,
            cmd_fd: -1,
            async_fd,
            num_comp_vectors: 1,
            // All ones says the context is the last field of a `verbs_context`.
            abi_compat: ptr::without_provenance_mut(usize::MAX),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[fake(entry = verbs::ibv_open_device, on = device)]
pub(super) extern "C" fn ibv_open_device(e: &Provider<'_>, device: *mut ibv_device) -> Result<*mut ibv_context, Refused> {
    let found = listed(e, device, "ibv_open_device")?;
    let events = event_descriptor()?;
    let whole = whole(device, events.as_raw_fd());
    let context = e.card(found.card, |nic, out| nic.open(whole, events, out.caller()));
    made(e, found.card, context)
}

#[fake(entry = verbs::ibv_close_device, on = context)]
pub(super) extern "C" fn ibv_close_device(e: &Provider<'_>, context: *mut ibv_context) -> Result<c_int, Refused> {
    let card = card_of(e, context, "ibv_close_device")?;
    if let Err(left) = e.card(card, |nic, _| nic.close(context.addr())) {
        e.fail(format!("ibv_close_device: {left} objects made on the device are still there"));
        return Err(super::EBUSY);
    }
    gone(e, context);
    Ok(0)
}

#[fake(entry = verbs::ibv_query_device, on = context)]
pub(super) unsafe extern "C" fn ibv_query_device(e: &Provider<'_>, context: *mut ibv_context, device_attr: *mut ibv_device_attr) -> Result<c_int, Refused> {
    let card = card_of(e, context, "ibv_query_device")?;
    let attr = e.card(card, |nic, _| nic.attributes().orig_attr);
    // SAFETY: the caller's place for the structure.
    unsafe { device_attr.write(attr) };
    Ok(0)
}

/// Answers as much of the structure as the caller has room for.
#[fake(entry = verbs::query_device_ex, on = context)]
pub(super) unsafe extern "C" fn query_device_ex(
    e: &Provider<'_>,
    context: *mut ibv_context,
    input: *const ibv_query_device_ex_input,
    attr: *mut ibv_device_attr_ex,
    attr_size: usize,
) -> Result<c_int, Refused> {
    let card = card_of(e, context, "query_device_ex")?;
    // SAFETY: not null, so the caller's structure.
    let asks = !input.is_null() && unsafe { (*input).comp_mask } != 0;
    if asks || attr_size < size_of::<ibv_device_attr>() {
        return Err(EINVAL);
    }
    let whole = e.card(card, |nic, _| nic.attributes());
    // SAFETY: the caller has room for `attr_size` bytes, and the value has as many as are copied.
    unsafe { copy_out(&whole, attr.cast(), attr_size) };
    Ok(0)
}

/// Copies the leading bytes of `value`, at most `room`.
///
/// # Safety
///
/// `to` is valid for writes of `room` bytes.
unsafe fn copy_out<T>(value: &T, to: *mut u8, room: usize) {
    // SAFETY: the value has the bytes copied, and the caller the room.
    unsafe { ptr::copy_nonoverlapping(ptr::from_ref(value).cast(), to, room.min(size_of::<T>())) };
}

fn port(e: &Provider<'_>, context: *mut ibv_context, port_num: u32, call: &str) -> Result<ibv_port_attr, Refused> {
    let card = card_of(e, context, call)?;
    if port_num != 1 {
        return Err(EINVAL);
    }
    Ok(e.card(card, |nic, out| nic.port(out)))
}

#[fake(entry = verbs::query_port, on = context)]
pub(super) unsafe extern "C" fn query_port(e: &Provider<'_>, context: *mut ibv_context, port_num: u8, port_attr: *mut ibv_port_attr, port_attr_len: usize) -> Result<c_int, Refused> {
    let attr = port(e, context, port_num.into(), "query_port")?;
    // SAFETY: the caller has room for `port_attr_len` bytes.
    unsafe { copy_out(&attr, port_attr.cast(), port_attr_len) };
    Ok(0)
}

/// The first ABI's: the structure up to the fields added to it since.
#[fake(entry = verbs::ibv_query_port, on = context)]
pub(super) unsafe extern "C" fn ibv_query_port(e: &Provider<'_>, context: *mut ibv_context, port_num: u8, port_attr: *mut _compat_ibv_port_attr) -> Result<c_int, Refused> {
    let attr = port(e, context, port_num.into(), "ibv_query_port")?;
    // SAFETY: the caller has room for the first ABI's structure.
    unsafe { copy_out(&attr, port_attr.cast(), offset_of!(ibv_port_attr, port_cap_flags2)) };
    Ok(0)
}

#[fake(entry = verbs::ibv_query_gid, on = context)]
pub(super) unsafe extern "C" fn ibv_query_gid(e: &Provider<'_>, context: *mut ibv_context, port_num: u8, index: c_int, gid: *mut ibv_gid) -> Result<c_int, Refused> {
    let card = card_of(e, context, "ibv_query_gid")?;
    let index = usize::try_from(index).ok().filter(|_| port_num == 1).ok_or(EINVAL)?;
    let (raw, _) = e.card(card, |nic, _| nic.gid(index)).ok_or(EINVAL)?;
    // SAFETY: the caller's place for the address.
    unsafe { gid.write(ibv_gid { raw }) };
    Ok(0)
}

#[fake(entry = verbs::_ibv_query_gid_ex, on = context)]
pub(super) unsafe extern "C" fn _ibv_query_gid_ex(
    e: &Provider<'_>,
    context: *mut ibv_context,
    port_num: u32,
    gid_index: u32,
    entry: *mut ibv_gid_entry,
    flags: u32,
    entry_size: usize,
) -> Result<c_int, Refused> {
    let card = card_of(e, context, "ibv_query_gid_ex")?;
    if port_num != 1 || flags != 0 {
        return Err(EINVAL);
    }
    let (raw, kind) = e.card(card, |nic, _| nic.gid(gid_index as usize)).ok_or(code(libc::ENODATA))?;
    let found = ibv_gid_entry {
        gid: ibv_gid { raw },
        gid_index,
        port_num,
        gid_type: kind.0,
        ndev_ifindex: 0,
    };
    // SAFETY: the caller has room for `entry_size` bytes.
    unsafe { copy_out(&found, entry.cast(), entry_size) };
    Ok(0)
}

#[fake(entry = verbs::ibv_query_pkey, on = context)]
pub(super) unsafe extern "C" fn ibv_query_pkey(e: &Provider<'_>, context: *mut ibv_context, port_num: u8, index: c_int, pkey: *mut __be16) -> Result<c_int, Refused> {
    card_of(e, context, "ibv_query_pkey")?;
    if (port_num, index) != (1, 0) {
        return Err(EINVAL);
    }
    // SAFETY: the caller's place for the key.
    unsafe { pkey.write(PKEY) };
    Ok(0)
}

#[fake(entry = verbs::ibv_get_pkey_index, on = context)]
pub(super) extern "C" fn ibv_get_pkey_index(e: &Provider<'_>, context: *mut ibv_context, port_num: u8, pkey: __be16) -> Result<c_int, Refused> {
    card_of(e, context, "ibv_get_pkey_index")?;
    if (port_num, pkey) == (1, PKEY) { Ok(0) } else { Err(EINVAL) }
}

/// Makes registered memory safe to fork with: `EINVAL` once a device is open.
#[fake(entry = verbs::ibv_fork_init)]
pub(super) extern "C" fn ibv_fork_init(e: &Provider<'_>) -> Result<c_int, Refused> {
    e.state(|l: &mut Library| {
        if !l.fork_safe && !l.objects.is_empty() {
            return Err(EINVAL);
        }
        l.fork_safe = true;
        Ok(0)
    })
}

#[fake(entry = verbs::ibv_is_fork_initialized)]
pub(super) extern "C" fn ibv_is_fork_initialized(e: &Provider<'_>) -> ibv_fork_status {
    let asked = e.state(|l: &mut Library| l.fork_safe);
    if asked { ibv_fork_status::ENABLED } else { ibv_fork_status::DISABLED }
}

/// Takes the device's next event, waiting for it unless the program made `async_fd`
/// non-blocking.
#[fake(entry = verbs::ibv_get_async_event, on = context)]
pub(super) unsafe extern "C" fn ibv_get_async_event(e: &Provider<'_>, context: *mut ibv_context, event: *mut ibv_async_event) -> Result<c_int, Refused> {
    let card = card_of(e, context, "ibv_get_async_event")?;
    // SAFETY: the context is live, found just above.
    let fd = unsafe { (*context).async_fd };
    // SAFETY: the card keeps the descriptor open while the context is.
    let (event_type, about) = unsafe { wait_for(e, fd, || e.card(card, |nic, _| nic.take_event(context.addr()))) }?;
    let element = if matches!(event_type, ibv_event_type::PORT_ACTIVE | ibv_event_type::PORT_ERR) {
        ibv_async_event_element {
            port_num: c_int::try_from(about).unwrap_or(0),
        }
    } else {
        ibv_async_event_element {
            qp: ptr::with_exposed_provenance_mut(about),
        }
    };
    // SAFETY: the caller's place for the event.
    unsafe { event.write(ibv_async_event { element, event_type }) };
    Ok(0)
}

#[fake(entry = verbs::ibv_ack_async_event, on = event)]
pub(super) unsafe extern "C" fn ibv_ack_async_event(e: &Provider<'_>, event: *mut ibv_async_event) {
    // SAFETY: the caller's event, as `ibv_get_async_event` wrote it.
    let event = unsafe { event.read() };
    // SAFETY: every member of the union is a word or less, and the address is only compared.
    let about = unsafe { event.element.qp }.addr();
    let owed = devices(e).iter().any(|d| e.card(d.card, |nic, _| nic.acknowledge(event.event_type, about)));
    if !owed {
        e.fail(format!("ibv_ack_async_event: no event {:?} of that object is owed an acknowledgement", event.event_type));
    }
}
