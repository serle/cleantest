//! Objects: opened from their bytes, loaded, searched and closed.

#![expect(non_snake_case, reason = "each function keeps its C name, so the manual reads across")]

use core::{
    ffi::{CStr, c_char, c_int, c_void},
    mem::offset_of,
    ptr, slice,
};
use std::sync::Arc;

use cleantest_sim::provider::{Provider, fake};
use devlib_bpf::{
    self as bpf,
    abi::{bpf_map, bpf_object, bpf_object_open_opts, bpf_program},
    codes,
};
use worldports::{CapSet, prelude::*};

use super::{Library, handle, stale, warn};
use crate::{
    map::{Map, Refused},
    object::{File, MapSpec, ProgramSpec, Unread},
    rule::{Maps, Says},
};

const CAP_NET_ADMIN: u64 = 1 << 12;
const CAP_SYS_ADMIN: u64 = 1 << 21;
const CAP_BPF: u64 = 1 << 39;

/// A map of an open object.
#[derive(Clone)]
pub(super) struct Declared {
    pub(super) handle: usize,
    pub(super) spec: MapSpec,
    /// The kernel's, from the load on.
    pub(super) made: Option<Arc<Map>>,
}

/// A program of an open object.
#[derive(Clone)]
pub(super) struct Program {
    pub(super) handle: usize,
    pub(super) spec: ProgramSpec,
    /// The kernel's number for it, from the load on.
    pub(super) id: Option<u32>,
}

/// Where the program wants the verifier's log, by address: the load writes there once.
#[derive(Clone, Copy, Default)]
struct Log {
    at: usize,
    len: usize,
}

/// An open object.
#[derive(Clone)]
pub(super) struct Object {
    pub(super) maps: Vec<Declared>,
    pub(super) programs: Vec<Program>,
    log: Log,
    /// A load was tried: there is no second one.
    pub(super) tried: bool,
}

impl Object {
    /// The created maps, as a program reaches them.
    pub(super) fn made(&self) -> Maps {
        self.maps.iter().filter_map(|m| Some((m.spec.name.clone(), m.made.clone()?))).collect()
    }
}

/// The log buffer that the options name, if they are options this library takes.
///
/// # Safety
///
/// `opts` is null or options valid for reads of the size they say.
unsafe fn log_of(opts: *const bpf_object_open_opts) -> Result<Log, Refused> {
    const KNOWN: usize = size_of::<bpf_object_open_opts>();
    if opts.is_null() {
        return Ok(Log::default());
    }
    // SAFETY: every options structure starts with its size.
    let size = unsafe { opts.cast::<usize>().read_unaligned() };
    if size < size_of::<usize>() {
        return Err(codes::EINVAL);
    }
    // SAFETY: the caller has that many bytes there.
    let bytes = unsafe { slice::from_raw_parts(opts.cast::<u8>(), size) };
    if bytes.get(KNOWN..).is_some_and(|past| past.iter().any(|b| *b != 0)) {
        return Err(codes::EINVAL);
    }
    let field = |at: usize| bytes.get(at..).and_then(|b| b.first_chunk()).map_or(0, |b| usize::from_ne_bytes(*b));
    let log = Log {
        at: field(offset_of!(bpf_object_open_opts, kernel_log_buf)),
        len: field(offset_of!(bpf_object_open_opts, kernel_log_size)),
    };
    if log.at == 0 && log.len != 0 { Err(codes::EINVAL) } else { Ok(log) }
}

#[fake(entry = bpf::bpf_object__open_mem)]
pub(super) unsafe extern "C" fn bpf_object__open_mem(e: &Provider<'_>, obj_buf: *const c_void, obj_buf_sz: usize, opts: *const bpf_object_open_opts) -> Result<*mut bpf_object, Refused> {
    if obj_buf.is_null() || obj_buf_sz == 0 {
        return Err(codes::EINVAL);
    }
    // SAFETY: the caller's options.
    let log = unsafe { log_of(opts) }?;
    // SAFETY: not null, and the caller's object of that many bytes.
    let bytes = unsafe { slice::from_raw_parts(obj_buf.cast::<u8>(), obj_buf_sz) };
    let file = File::read(bytes).map_err(|why| match why {
        Unread::Format => codes::FORMAT,
        Unread::Endian => codes::ENDIAN,
    })?;
    Ok(handle(e.state(|l: &mut Library| {
        let object = Object {
            maps: file.maps.into_iter().map(|spec| Declared { handle: l.token(), spec, made: None }).collect(),
            programs: file.programs.into_iter().map(|spec| Program { handle: l.token(), spec, id: None }).collect(),
            log,
            tried: false,
        };
        let at = l.token();
        l.objects.insert(at, object);
        at
    })))
}

#[fake(entry = bpf::bpf_object__load, on = obj)]
pub(super) unsafe extern "C" fn bpf_object__load(e: &Provider<'_>, obj: *mut bpf_object) -> Result<c_int, Refused> {
    let found = e.state(|l: &mut Library| {
        let object = l.objects.get_mut(&obj.addr())?;
        let tried = core::mem::replace(&mut object.tried, true);
        let refused = object.programs.iter().find_map(|p| match &l.rules.get(&p.spec.name)?.says {
            Says::Refused(why) => Some((p.spec.name.clone(), Arc::clone(why))),
            Says::Decides(_) => None,
        });
        Some((object.clone(), tried, refused))
    });
    let Some((object, tried, refused)) = found else {
        stale(e, "bpf_object__load", "object");
        return Err(codes::EINVAL);
    };
    if tried {
        return Err(codes::EINVAL);
    }
    permitted(e, &object)?;
    let mut made = Vec::new();
    for map in &object.maps {
        if !Map::is_known(map.spec.kind) {
            e.fail(format_args!("the map `{}` is of kind {}, which this library does not simulate", map.spec.name, map.spec.kind));
            return Err(codes::EINVAL);
        }
        let created = Map::create(&map.spec).inspect_err(|why| {
            warn::<bpf::bpf_object__load>(e, &format!("map '{}': failed to create: -{why}", map.spec.name));
        });
        made.push(Arc::new(created?));
    }
    if let Some((name, why)) = refused {
        // SAFETY: the buffer the object was opened with, valid until this call has returned.
        let whole = unsafe { logged(object.log, &why) };
        warn::<bpf::bpf_object__load>(e, &format!("prog '{name}': BPF program load failed: {why}"));
        return Err(if whole { codes::EACCES } else { codes::ENOSPC });
    }
    e.state(|l: &mut Library| {
        let mut last = l.made;
        if let Some(object) = l.objects.get_mut(&obj.addr()) {
            for (map, made) in object.maps.iter_mut().zip(made) {
                map.made = Some(made);
            }
            for program in &mut object.programs {
                last += 1;
                program.id = u32::try_from(last).ok();
            }
        }
        l.made = last;
    });
    Ok(0)
}

/// What the kernel asks of the process: `CAP_BPF` for a map or a program, and `CAP_NET_ADMIN`
/// for an XDP program.
fn permitted(e: &Provider<'_>, object: &Object) -> Result<(), Refused> {
    let held = e.os().capget().map_or(0, CapSet::bits);
    let needed = if object.programs.iter().any(|p| p.spec.xdp) { CAP_BPF | CAP_NET_ADMIN } else { CAP_BPF };
    if held & CAP_SYS_ADMIN == 0 && held & needed != needed { Err(codes::EPERM) } else { Ok(()) }
}

/// Writes the verifier's log; whether it fitted.
///
/// # Safety
///
/// `log` is nowhere, or a buffer valid for writes of its length.
unsafe fn logged(log: Log, why: &str) -> bool {
    if log.len == 0 {
        return true;
    }
    let fits = why.len().min(log.len - 1);
    let to: *mut u8 = ptr::with_exposed_provenance_mut(log.at);
    // SAFETY: at most the buffer's length less one, from a string of the world's own.
    unsafe { ptr::copy_nonoverlapping(why.as_ptr(), to, fits) };
    // SAFETY: the byte after them is the buffer's too.
    unsafe { to.wrapping_add(fits).write(0) };
    fits == why.len()
}

#[fake(entry = bpf::bpf_object__close, on = obj)]
pub(super) unsafe extern "C" fn bpf_object__close(e: &Provider<'_>, obj: *mut bpf_object) {
    if obj.is_null() {
        return;
    }
    let was = e.state(|l: &mut Library| l.objects.remove(&obj.addr()));
    if was.is_none() {
        stale(e, "bpf_object__close", "object");
    }
}

/// The handle of what `find` finds in the object by `name`.
///
/// # Safety
///
/// `name` is null or a C string.
unsafe fn found(e: &Provider<'_>, call: &str, obj: *const bpf_object, name: *const c_char, find: impl FnOnce(&Object, &[u8]) -> Option<usize>) -> Result<usize, Refused> {
    if name.is_null() {
        return Err(codes::EINVAL);
    }
    // SAFETY: not null, so the caller's C string.
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    let Some(found) = e.state(|l: &mut Library| l.objects.get(&obj.addr()).map(|o| find(o, name))) else {
        stale(e, call, "object");
        return Err(codes::EINVAL);
    };
    found.ok_or(codes::ENOENT)
}

#[fake(entry = bpf::bpf_object__find_program_by_name, on = obj)]
pub(super) unsafe extern "C" fn bpf_object__find_program_by_name(e: &Provider<'_>, obj: *const bpf_object, name: *const c_char) -> Result<*mut bpf_program, Refused> {
    let by = |o: &Object, name: &[u8]| o.programs.iter().find(|p| p.spec.name.as_bytes() == name).map(|p| p.handle);
    // SAFETY: the caller's C string.
    unsafe { found(e, "bpf_object__find_program_by_name", obj, name, by) }.map(handle)
}

#[fake(entry = bpf::bpf_object__find_map_by_name, on = obj)]
pub(super) unsafe extern "C" fn bpf_object__find_map_by_name(e: &Provider<'_>, obj: *const bpf_object, name: *const c_char) -> Result<*mut bpf_map, Refused> {
    let by = |o: &Object, name: &[u8]| o.maps.iter().find(|m| m.spec.name.as_bytes() == name).map(|m| m.handle);
    // SAFETY: the caller's C string.
    unsafe { found(e, "bpf_object__find_map_by_name", obj, name, by) }.map(handle)
}
