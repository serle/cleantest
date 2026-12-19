//! Memory domains, and commands whose buffer is in one.

use core::{
    cell::Cell,
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
    time::Duration,
};

use cleantest_conformance::{Armed, Stop};
use devlib_spdk::abi;

use crate::conformance::{
    attached::{Attached, Io},
    bench::{Bench, require, same},
};

/// Where a case's domain finds its memory, and how often it was asked.
struct Shift {
    by: usize,
    asked: Cell<u32>,
    answers: Cell<c_int>,
}

/// Translates an address to the one [`Shift::by`] bytes on; the context is the [`Shift`].
unsafe extern "C" fn shift(
    _: *mut abi::spdk_memory_domain,
    context: *mut c_void,
    _: *mut abi::spdk_memory_domain,
    _: *mut abi::spdk_memory_domain_translation_ctx,
    addr: *mut c_void,
    len: usize,
    result: *mut abi::spdk_memory_domain_translation_result,
) -> c_int {
    // SAFETY: every user of this translation passes a `Shift` that outlives the call.
    let shift = unsafe { &*context.cast::<Shift>() };
    shift.asked.set(shift.asked.get() + 1);
    // SAFETY: the library's own place for the answer.
    let result = unsafe { &mut *result };
    result.iov.iov_base = addr.wrapping_byte_add(shift.by);
    result.iov.iov_len = len;
    result.iov_count = 1;
    shift.answers.get()
}

/// A domain of the case's, gone with it.
struct Own<'b, 'r, A: Armed> {
    bench: &'b Bench<'r, A>,
    at: *mut abi::spdk_memory_domain,
}

impl<'b, 'r, A: Armed> Own<'b, 'r, A> {
    fn new(bench: &'b Bench<'r, A>, name: &CStr, context: *mut abi::spdk_memory_domain_ctx) -> Result<Self, Stop> {
        let mut at = ptr::null_mut();
        // SAFETY: a place for the domain, and a context and a name that are copied.
        let code = unsafe {
            bench
                .spdk
                .spdk_memory_domain_create(&raw mut at, abi::spdk_dma_device_type::VENDOR_SPECIFIC_TYPE_START, context, name.as_ptr())
        };
        same("a domain made", code, 0)?;
        Ok(Self { bench, at })
    }
}

impl<A: Armed> Drop for Own<'_, '_, A> {
    fn drop(&mut self) {
        // SAFETY: made by this case, and no command is in it.
        unsafe { self.bench.spdk.spdk_memory_domain_destroy(self.at) };
    }
}

/// The process's domains in order, from the first, all of them or those of one name.
fn listed<A: Armed>(bench: &Bench<'_, A>, name: *const c_char) -> Vec<*mut abi::spdk_memory_domain> {
    let mut all = Vec::new();
    // SAFETY: null, or a C string that outlives the call.
    let mut at = unsafe { bench.spdk.spdk_memory_domain_get_first(name) };
    while !at.is_null() && all.len() < 64 {
        all.push(at);
        // SAFETY: the domain was just listed.
        at = unsafe { bench.spdk.spdk_memory_domain_get_next(at, name) };
    }
    all
}

/// Domains are listed in the order they were made behind the system's, each with its own copy of
/// its context, and translate only once they are told how.
pub(super) fn made<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let spdk = &bench.spdk;
    let kind = abi::spdk_dma_device_type::VENDOR_SPECIFIC_TYPE_START;
    let mut none = ptr::null_mut();
    let mut empty = abi::spdk_memory_domain_ctx {
        size: 0,
        user_ctx: ptr::null_mut(),
        user_ctx_size: 0,
    };
    // SAFETY: no place for the domain is refused before anything is read.
    let nowhere = unsafe { spdk.spdk_memory_domain_create(ptr::null_mut(), kind, ptr::null_mut(), ptr::null()) };
    // SAFETY: a context of no size is refused.
    let no_size = unsafe { spdk.spdk_memory_domain_create(&raw mut none, kind, &raw mut empty, ptr::null()) };
    same("a domain with no place, and one of a context of no size", (nowhere, no_size), (-libc::EINVAL, -libc::EINVAL))?;

    // SAFETY: the system domain is always there.
    let system = unsafe { spdk.spdk_memory_domain_get_system_domain() };
    let before = listed(bench, ptr::null());
    same("the first domain", before.first().copied(), Some(system))?;
    // SAFETY: as above.
    let name = unsafe { spdk.spdk_memory_domain_get_dma_device_id(system) };
    require(!name.is_null(), || "the system domain has no name".into())?;
    // SAFETY: a C string of the domain's, which stays.
    same("its name", unsafe { CStr::from_ptr(name) }, c"system")?;
    // SAFETY: as above.
    same("its kind", unsafe { spdk.spdk_memory_domain_get_dma_device_type(system) }.0, abi::spdk_dma_device_type::TYPE_DMA.0)?;

    let mut tag = 7_u32;
    let mut context = abi::spdk_memory_domain_ctx {
        size: size_of::<abi::spdk_memory_domain_ctx>(),
        user_ctx: (&raw mut tag).cast(),
        user_ctx_size: 4,
    };
    let (one, two) = (Own::new(bench, c"case", &raw mut context)?, Own::new(bench, c"case", ptr::null_mut())?);
    require(listed(bench, ptr::null()) == [before.as_slice(), &[one.at, two.at]].concat(), || {
        "the list is not in the order they were made".into()
    })?;
    require(listed(bench, c"case".as_ptr()) == [one.at, two.at], || "the list of one name".into())?;
    // SAFETY: the domain is the case's.
    let context_of = |of: &Own<'_, '_, A>| unsafe { spdk.spdk_memory_domain_get_context(of.at) };
    let contexts = (context_of(&one), context_of(&two));
    require(!contexts.0.is_null() && contexts.1.is_null(), || "a context where none was given, or none where one was".into())?;
    // SAFETY: the domain's own copy, which lives as long as it.
    same("its copy of the context", unsafe { (*contexts.0).user_ctx }, (&raw mut tag).cast())?;
    require(!ptr::eq(contexts.0, &raw const context), || "the context is the caller's own and no copy".into())?;

    let told = Shift {
        by: 64,
        asked: Cell::new(0),
        answers: Cell::new(0),
    };
    let ask = || {
        let mut result = abi::spdk_memory_domain_translation_result {
            size: size_of::<abi::spdk_memory_domain_translation_result>(),
            ..Default::default()
        };
        // SAFETY: the context is the `Shift` the translation expects; the address is only a number.
        let code = unsafe {
            spdk.spdk_memory_domain_translate_data(
                one.at,
                (&raw const told).cast_mut().cast(),
                system,
                ptr::null_mut(),
                ptr::without_provenance_mut(4096),
                512,
                &raw mut result,
            )
        };
        (code, result.iov.iov_base.addr())
    };
    same("a domain not told how to translate", ask().0, -libc::ENOTSUP)?;
    // SAFETY: the domain is the case's, and the function lives as long as the program.
    unsafe { spdk.spdk_memory_domain_set_translation(one.at, shift) };
    same("one that is", ask(), (0, 4160))?;
    told.answers.set(-libc::ENXIO);
    same("its own refusal", (ask().0, told.asked.get()), (-libc::ENXIO, 2))?;
    drop(one);
    require(listed(bench, ptr::null()) == [before.as_slice(), &[two.at]].concat(), || "the list without the first".into())
}

/// A command with options. Over TCP its domain translates its buffer; a drive on the bus does not
/// ask, and takes the address as the host's.
pub(super) fn commands<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let mut domains = [ptr::null_mut(); 2];
    // SAFETY: room for two.
    let count = unsafe { on.bench.spdk.spdk_nvme_ctrlr_get_memory_domains(on.ctrlr.as_ptr(), domains.as_mut_ptr(), 2) };
    same("the controller's domains", count, if on.is_on_the_bus() { 0 } else { 1 })?;

    let queue = on.queue(16, 16)?;
    let (block, memory) = (on.block(), on.memory(2 * on.block())?);
    same("a plain read", queue.read_now(0, 1, memory.at(0))?, Io::DONE)?;
    let wanted = memory.bytes()[..block].to_vec();
    let mark = if wanted[0] == 0xa5 { 0x5a } else { 0xa5 };
    let own = Own::new(on.bench, c"shifted", ptr::null_mut())?;
    // SAFETY: the domain is the case's, and the function lives as long as the program.
    unsafe { on.bench.spdk.spdk_memory_domain_set_translation(own.at, shift) };
    let told = Shift {
        by: block,
        asked: Cell::new(0),
        answers: Cell::new(0),
    };
    let mut opts = abi::spdk_nvme_ns_cmd_ext_io_opts::sized();

    let io = Io::default();
    opts.io_flags = 1 << 2;
    same("a flag there is not", queue.read_ext(memory.at(0), &io, &mut opts), -libc::EINVAL)?;
    opts.io_flags = 0;
    opts.accel_sequence = ptr::without_provenance_mut(64);
    same("a sequence for a controller that runs none", queue.read_ext(memory.at(0), &io, &mut opts), -libc::EINVAL)?;
    opts.accel_sequence = ptr::null_mut();

    for (domain, context, shifted) in [(ptr::null_mut(), ptr::null_mut(), false), (own.at, (&raw const told).cast_mut().cast(), !on.is_on_the_bus())] {
        memory.fill(|_| mark);
        (opts.memory_domain, opts.memory_domain_ctx) = (domain, context);
        let io = Io::default();
        same("a read with options", queue.read_ext(memory.at(0), &io, &mut opts), 0)?;
        queue.until("the read with options", || io.ran() > 0)?;
        same("its end", io.status(), Io::DONE)?;
        let got = memory.bytes();
        let (first, second) = got.split_at(block);
        let (landed, other) = if shifted { (second, first) } else { (first, second) };
        require(landed == wanted && other.iter().all(|b| *b == mark), || {
            format!("the bytes are not where they belong, translated {shifted}")
        })?;
        same("whether the domain was asked", told.asked.get() > 0, shifted)?;
    }
    Ok(())
}

/// A domain that refuses. A drive on the bus never asks it. Over TCP a write is not taken. A read is, and its bytes then have nowhere to go:
/// it never ends, nor does any read behind it, and no poll says so, until the pair is freed.
pub(super) fn refuses<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let queue = on.queue(16, 16)?;
    let memory = on.memory(on.block())?;
    let own = Own::new(on.bench, c"refusing", ptr::null_mut())?;
    // SAFETY: the domain is the case's, and the function lives as long as the program.
    unsafe { on.bench.spdk.spdk_memory_domain_set_translation(own.at, shift) };
    let told = Shift {
        by: 0,
        asked: Cell::new(0),
        answers: Cell::new(-libc::ENXIO),
    };
    let mut opts = abi::spdk_nvme_ns_cmd_ext_io_opts::sized();
    (opts.memory_domain, opts.memory_domain_ctx) = (own.at, (&raw const told).cast_mut().cast());
    if on.is_on_the_bus() {
        let io = Io::default();
        same("a read", queue.read_ext(memory.at(0), &io, &mut opts), 0)?;
        queue.until("a read", || io.ran() > 0)?;
        return same("its end, and how often the domain was asked", (io.status(), told.asked.get()), (Io::DONE, 0));
    }
    if on.rig.may_write {
        let io = Io::default();
        same("the write", queue.write_ext(memory.at(0), &io, &mut opts), -1)?;
        same("what it holds", (queue.held(), io.ran()), (0, 0))?;
        told.asked.set(0);
    }
    let io = Io::default();
    same("the read is taken", queue.read_ext(memory.at(0), &io, &mut opts), 0)?;
    let asked = on.bench.poll(Duration::from_secs(5), || Some(queue.poll(0)).filter(|count| *count != 0 || told.asked.get() > 0));
    same("the poll that asks the domain", asked, Some(0))?;
    let behind = Io::default();
    same("a plain read behind it", queue.read(0, 1, memory.at(0), &behind), 0)?;
    let moved = on.bench.poll(Duration::from_millis(200), || Some(queue.poll(0)).filter(|count| *count != 0));
    same("what the polls say", moved, None)?;
    same("what it holds", (queue.held(), io.ran(), behind.ran()), (2, 0, 0))?;
    queue.free();
    let ends = [io.status(), behind.status()];
    same("ended by the free", (io.ran(), behind.ran()), (1, 1))?;
    require(!ends.contains(&Io::DONE), || format!("a read that never landed ended well: {ends:?}"))?;
    same("a read on a new pair", on.queue(16, 16)?.read_now(0, 1, memory.at(0))?, Io::DONE)
}

/// A controller with no memory buffer of its own.
pub(super) fn no_buffer<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let (spdk, at) = (&on.bench.spdk, on.ctrlr.as_ptr());
    let mut size = 77;
    // SAFETY: the controller is attached.
    let reserved = unsafe { spdk.spdk_nvme_ctrlr_reserve_cmb(at) };
    if reserved == 0 {
        return Err(Stop::Absent("this controller has a memory buffer".into()));
    }
    // SAFETY: as above, with a place for the size.
    let mapped = unsafe { spdk.spdk_nvme_ctrlr_map_cmb(at, &raw mut size) };
    same("no buffer", (reserved, mapped.is_null()), (-libc::ENOTSUP, true))?;
    same("its size", size, if on.is_on_the_bus() { 0 } else { 77 })?;
    // SAFETY: as above; nothing is mapped.
    unsafe { spdk.spdk_nvme_ctrlr_unmap_cmb(at) };
    Ok(())
}
