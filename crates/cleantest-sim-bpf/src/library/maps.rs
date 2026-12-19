//! Maps: what each is, and the calls on its entries.

#![expect(non_snake_case, reason = "each function keeps its C name, so the manual reads across")]

use core::{
    ffi::{c_int, c_void},
    ptr, slice,
};
use std::{
    os::fd::{AsRawFd as _, BorrowedFd},
    sync::Arc,
};

use cleantest_sim::provider::{Provider, fake};
use devlib_bpf::{
    self as bpf,
    abi::{BPF_EXIST, BPF_NOEXIST, bpf_map, bpf_map_type},
    codes,
};

use super::{Library, stale};
use crate::{
    map::{Map, Refused},
    object::MapSpec,
};

const ENOTSOCK: Refused = Refused::new(libc::ENOTSOCK).expect("not zero");

/// What the map at `map` was declared, with the kernel's where it is created; `None` fails the test.
fn declared(e: &Provider<'_>, call: &str, map: *const bpf_map) -> Option<(MapSpec, Option<Arc<Map>>)> {
    let found = e.state(|l: &mut Library| {
        let (object, index) = l.map(map.addr())?;
        let m = &object.maps[index];
        Some((m.spec.clone(), m.made.clone()))
    });
    if found.is_none() {
        stale(e, call, "map");
    }
    found
}

/// One field of the declaration.
fn field(e: &Provider<'_>, call: &str, map: *const bpf_map, of: impl FnOnce(&MapSpec) -> u32) -> u32 {
    declared(e, call, map).map_or(0, |(spec, _)| of(&spec))
}

#[fake(entry = bpf::bpf_map__type, on = map)]
pub(super) extern "C" fn bpf_map__type(e: &Provider<'_>, map: *const bpf_map) -> bpf_map_type {
    bpf_map_type(field(e, "bpf_map__type", map, |m| m.kind))
}

#[fake(entry = bpf::bpf_map__key_size, on = map)]
pub(super) extern "C" fn bpf_map__key_size(e: &Provider<'_>, map: *const bpf_map) -> u32 {
    field(e, "bpf_map__key_size", map, |m| m.key)
}

#[fake(entry = bpf::bpf_map__value_size, on = map)]
pub(super) extern "C" fn bpf_map__value_size(e: &Provider<'_>, map: *const bpf_map) -> u32 {
    field(e, "bpf_map__value_size", map, |m| m.value)
}

#[fake(entry = bpf::bpf_map__max_entries, on = map)]
pub(super) extern "C" fn bpf_map__max_entries(e: &Provider<'_>, map: *const bpf_map) -> u32 {
    field(e, "bpf_map__max_entries", map, |m| m.entries)
}

#[fake(entry = bpf::bpf_map__map_flags, on = map)]
pub(super) extern "C" fn bpf_map__map_flags(e: &Provider<'_>, map: *const bpf_map) -> u32 {
    field(e, "bpf_map__map_flags", map, |m| m.flags)
}

#[fake(entry = bpf::bpf_map__set_max_entries, on = map)]
pub(super) extern "C" fn bpf_map__set_max_entries(e: &Provider<'_>, map: *mut bpf_map, max_entries: u32) -> Result<c_int, Refused> {
    let set = e.state(|l: &mut Library| {
        let (object, index) = l.map(map.addr())?;
        let m = &mut object.maps[index];
        if m.made.is_some() {
            return Some(Err(codes::EBUSY));
        }
        m.spec.set_entries(max_entries);
        Some(Ok(0))
    });
    set.unwrap_or_else(|| {
        stale(e, "bpf_map__set_max_entries", "map");
        Err(codes::EINVAL)
    })
}

#[fake(entry = bpf::bpf_map__fd, on = map)]
pub(super) extern "C" fn bpf_map__fd(e: &Provider<'_>, map: *const bpf_map) -> c_int {
    if map.is_null() {
        return -libc::EINVAL;
    }
    declared(e, "bpf_map__fd", map).map_or(-libc::EINVAL, |(_, made)| made.map_or(-1, |m| m.fd()))
}

#[fake(entry = bpf::bpf_map__initial_value, on = map)]
pub(super) unsafe extern "C" fn bpf_map__initial_value(e: &Provider<'_>, map: *const bpf_map, psize: *mut usize) -> *mut c_void {
    let made = declared(e, "bpf_map__initial_value", map).and_then(|(_, made)| made);
    let Some(arena) = made.as_ref().and_then(|m| m.arena()) else {
        return ptr::null_mut();
    };
    if !psize.is_null() {
        // SAFETY: the caller's place for the size of the object's arena globals, which it has none of.
        unsafe { psize.write(0) };
    }
    arena.as_ptr().cast()
}

/// The created map of a call on an entry, its sizes checked first as libbpf does.
fn entry(e: &Provider<'_>, call: &str, map: *const bpf_map, key: usize, value: Option<usize>) -> Result<Arc<Map>, Refused> {
    let (spec, made) = declared(e, call, map).ok_or(codes::EINVAL)?;
    let made = made.ok_or(codes::ENOENT)?;
    if spec.key as usize != key || value.is_some_and(|v| v != spec.value as usize) {
        return Err(codes::EINVAL);
    }
    Ok(made)
}

/// The caller's `len` bytes at `at`: `EFAULT` for null.
///
/// # Safety
///
/// `at` is null or valid for reads of `len` bytes.
unsafe fn given<'a>(at: *const c_void, len: usize) -> Result<&'a [u8], Refused> {
    match (len, at.is_null()) {
        (0, true) => return Ok(&[]),
        // The kernel takes no key at all where a map has none.
        (0, false) => return Err(codes::EINVAL),
        (_, true) => return Err(codes::EFAULT),
        (_, false) => {}
    }
    // SAFETY: not null, so the caller's bytes.
    Ok(unsafe { slice::from_raw_parts(at.cast(), len) })
}

#[fake(entry = bpf::bpf_map__update_elem, on = map)]
pub(super) unsafe extern "C" fn bpf_map__update_elem(
    e: &Provider<'_>,
    map: *const bpf_map,
    key: *const c_void,
    key_sz: usize,
    value: *const c_void,
    value_sz: usize,
    flags: u64,
) -> Result<c_int, Refused> {
    let m = entry(e, "bpf_map__update_elem", map, key_sz, Some(value_sz))?;
    // SAFETY: the caller's key.
    let key = unsafe { given(key, key_sz) }?;
    // SAFETY: the caller's value.
    let value = unsafe { given(value, value_sz) }?;
    if m.is_sockets() { put_socket(e, &m, key, value, flags) } else { m.update(key, value, flags) }.map(|()| 0)
}

/// Puts the socket whose descriptor is `value` in its slot.
fn put_socket(e: &Provider<'_>, m: &Map, key: &[u8], value: &[u8], flags: u64) -> Result<(), Refused> {
    let slot = m.socket_slot(key, flags)?;
    let fd = value.first_chunk().map_or(-1, |b| c_int::from_ne_bytes(*b));
    // SAFETY: the call reads no memory, and answers for any number.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err(codes::EBADF);
    }
    // SAFETY: open, as just asked; the program keeps it so across its own call.
    let fd = unsafe { BorrowedFd::borrow_raw(fd) };
    let socket = e.network().xsk(fd).map_err(|why| {
        let none = why.raw_os_error() == Some(libc::ENOTSOCK) && !is_socket(fd);
        if none { ENOTSOCK } else { codes::EOPNOTSUPP }
    })?;
    let there = m.socket(slot).filter(|s| e.network().is_open(*s));
    match flags {
        BPF_NOEXIST if there.is_some_and(|s| s != socket) => return Err(codes::EEXIST),
        BPF_EXIST if there.is_none() => return Err(codes::ENOENT),
        _ => {}
    }
    m.put_socket(slot, socket);
    Ok(())
}

/// Whether `fd` is a socket's of any kind, the world's own descriptors included.
fn is_socket(fd: BorrowedFd<'_>) -> bool {
    let mut kind: c_int = 0;
    let mut len: libc::socklen_t = 4;
    // SAFETY: the option is an int, valid for the write, whose size is given.
    unsafe { libc::getsockopt(fd.as_raw_fd(), libc::SOL_SOCKET, libc::SO_TYPE, (&raw mut kind).cast(), &raw mut len) == 0 }
}

#[fake(entry = bpf::bpf_map__lookup_elem, on = map)]
pub(super) unsafe extern "C" fn bpf_map__lookup_elem(
    e: &Provider<'_>,
    map: *const bpf_map,
    key: *const c_void,
    key_sz: usize,
    value: *mut c_void,
    value_sz: usize,
    flags: u64,
) -> Result<c_int, Refused> {
    let m = entry(e, "bpf_map__lookup_elem", map, key_sz, Some(value_sz))?;
    if flags != 0 {
        return Err(codes::EINVAL);
    }
    // SAFETY: the caller's key.
    let found = m.lookup(unsafe { given(key, key_sz) }?)?.ok_or(codes::ENOENT)?;
    if value.is_null() {
        return Err(codes::EFAULT);
    }
    // SAFETY: the caller has room for `value_sz` bytes, the size of the map's values.
    unsafe { ptr::copy_nonoverlapping(found.as_ptr(), value.cast(), value_sz) };
    Ok(0)
}

#[fake(entry = bpf::bpf_map__delete_elem, on = map)]
pub(super) unsafe extern "C" fn bpf_map__delete_elem(e: &Provider<'_>, map: *const bpf_map, key: *const c_void, key_sz: usize, flags: u64) -> Result<c_int, Refused> {
    let m = entry(e, "bpf_map__delete_elem", map, key_sz, None)?;
    if flags != 0 {
        return Err(codes::EINVAL);
    }
    // SAFETY: the caller's key.
    m.delete(unsafe { given(key, key_sz) }?).map(|()| 0)
}
