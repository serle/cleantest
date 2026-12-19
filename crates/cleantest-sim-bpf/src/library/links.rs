//! A program on a port: attached, asked about, and taken off.

#![expect(non_snake_case, reason = "each function keeps its C name, so the manual reads across")]

use core::{ffi::c_int, mem::offset_of, ptr};
use std::{io, num::NonZeroI32, sync::Arc};

use cleantest_sim::provider::{Provider, fake};
use devlib_bpf::{
    self as bpf,
    abi::{XDP_ATTACHED_DRV, XDP_ATTACHED_SKB, bpf_link, bpf_program, bpf_xdp_query_opts},
    codes,
};
use worldports::XdpFeatures;

use super::{Library, handle, stale};
use crate::{
    map::Refused,
    rule::{Attached, Says},
};

/// Every flag an attach or a query takes (`XDP_FLAGS_MASK`).
const FLAGS: c_int = 0x1f;
const ERANGE: Refused = Refused::new(libc::ERANGE).expect("not zero");

/// A program attached, until the last copy of the link goes: a fork's child has one too.
pub(super) struct Link {
    ifindex: u32,
    id: u32,
}

#[fake(entry = bpf::bpf_program__attach_xdp, on = prog)]
pub(super) extern "C" fn bpf_program__attach_xdp(e: &Provider<'_>, prog: *const bpf_program, ifindex: c_int) -> Result<*mut bpf_link, Refused> {
    let found = e.state(|l: &mut Library| {
        let of = |o: &super::Object| o.programs.iter().find(|p| p.handle == prog.addr()).cloned();
        let (object, program) = l.objects.values().find_map(|o| Some((o, of(o)?)))?;
        let rule = l.rules.get(&program.spec.name).map(|r| r.says.clone());
        Some((program, Arc::new(object.made()), rule))
    });
    let Some((program, maps, rule)) = found else {
        stale(e, "bpf_program__attach_xdp", "program");
        return Err(codes::EINVAL);
    };
    let Some(id) = program.id.filter(|_| program.spec.xdp) else { return Err(codes::EINVAL) };
    let Some(Says::Decides(decide)) = rule else {
        e.fail(format_args!(
            "the program `{0}` was attached, and no rule says what it does with a frame: declare one with `Rule::of(\"{0}\", ..)`",
            program.spec.name
        ));
        return Err(codes::EINVAL);
    };
    let ifindex = u32::try_from(ifindex).map_err(|_| codes::EINVAL)?;
    let attached = e.network().attach(ifindex, id, Box::new(Attached { decide, maps }));
    attached.map_err(|why| refusal(&why))?;
    Ok(handle(e.state(|l: &mut Library| {
        let at = l.token();
        l.links.insert(at, Arc::new(Link { ifindex, id }));
        at
    })))
}

/// The kernel answers `EINVAL` for an interface it does not have.
fn refusal(why: &io::Error) -> Refused {
    match why.raw_os_error() {
        Some(libc::ENODEV) | None => codes::EINVAL,
        Some(code) => NonZeroI32::new(code).unwrap_or(codes::EINVAL),
    }
}

#[fake(entry = bpf::bpf_link__destroy, on = link)]
pub(super) extern "C" fn bpf_link__destroy(e: &Provider<'_>, link: *mut bpf_link) -> c_int {
    if link.is_null() {
        return 0;
    }
    let Some(link) = e.state(|l: &mut Library| l.links.remove(&link.addr())) else {
        stale(e, "bpf_link__destroy", "link");
        return -libc::EINVAL;
    };
    if let Some(link) = Arc::into_inner(link) {
        e.network().detach(link.ifindex, link.id);
    }
    0
}

#[fake(entry = bpf::bpf_xdp_query)]
pub(super) unsafe extern "C" fn bpf_xdp_query(e: &Provider<'_>, ifindex: c_int, flags: c_int, opts: *mut bpf_xdp_query_opts) -> Result<c_int, Refused> {
    if opts.is_null() || flags & !FLAGS != 0 {
        return Err(codes::EINVAL);
    }
    // SAFETY: every options structure starts with its size.
    let size = unsafe { opts.cast::<usize>().read_unaligned() };
    if size < size_of::<usize>() {
        return Err(codes::EINVAL);
    }
    let found = answer(e, ifindex);
    let stored = found.as_ref().map_or_else(|_| bpf_xdp_query_opts::sized(), |a| *a);
    // Every field but the size, as far as the caller's structure goes: zeros for a refusal.
    let from = offset_of!(bpf_xdp_query_opts, prog_id);
    let len = size.min(size_of::<bpf_xdp_query_opts>()) - from;
    // SAFETY: the caller's options hold `size` bytes, and the answer is a structure of its own.
    unsafe { ptr::copy_nonoverlapping((&raw const stored).cast::<u8>().wrapping_add(from), opts.cast::<u8>().wrapping_add(from), len) };
    found.map(|_| 0)
}

/// What the interface has, or the refusal of one that is not there.
fn answer(e: &Provider<'_>, ifindex: c_int) -> Result<bpf_xdp_query_opts, Refused> {
    if ifindex == 0 {
        return Err(ERANGE);
    }
    let port = u32::try_from(ifindex).ok().and_then(|n| e.network().xdp(n).ok()).ok_or(codes::ENODEV)?;
    let mut answer = bpf_xdp_query_opts::sized();
    answer.prog_id = port.program.unwrap_or(0);
    if let Some(id) = port.program {
        (answer.drv_prog_id, answer.skb_prog_id) = if port.native { (id, 0) } else { (0, id) };
        answer.attach_mode = if port.native { XDP_ATTACHED_DRV } else { XDP_ATTACHED_SKB };
    }
    answer.feature_flags = port.caps.actions.bits();
    let one = u32::from(port.caps.actions.contains(XdpFeatures::XSK_ZEROCOPY));
    answer.xdp_zc_max_segs = port.caps.zc_max_segs.unwrap_or(one);
    Ok(answer)
}
