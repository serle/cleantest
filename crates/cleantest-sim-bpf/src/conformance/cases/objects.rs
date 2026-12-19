//! Objects: what one holds, what it answers before its load, and the load's refusals.

use core::{
    ffi::{CStr, c_int},
    ptr::null,
};

use cleantest_conformance::Stop;
use devlib_bpf::{
    Object, ObjectSpec,
    abi::{BPF_ANY, bpf_map, bpf_map_type, bpf_object, bpf_object_open_opts, bpf_xdp_query_opts},
    bpf_map__delete_elem, bpf_map__lookup_elem, bpf_map__update_elem, bpf_object__load, bpf_object__open_mem, bpf_program__attach_xdp, bpf_xdp_query, codes, ring_buffer__new, ring_buffer__poll,
};
use worldports::Call as _;

use super::{Bench, PROGRAMS, REFUSED, errno, failed, require, same};
use crate::conformance::Judged;

const ENOENT: c_int = codes::ENOENT.get();
const EINVAL: c_int = codes::EINVAL.get();

/// An object opened by hand, closed when this goes.
struct Opened<'b, 'r, A: Judged> {
    bench: &'b Bench<'r, A>,
    raw: *mut bpf_object,
}

impl<A: Judged> Drop for Opened<'_, '_, A> {
    fn drop(&mut self) {
        // SAFETY: open, or null; nothing of it is used again.
        unsafe { self.bench.lib.bpf_object__close(self.raw) }
    }
}

impl<'r, A: Judged> Bench<'r, A> {
    fn open_bytes(&self, bytes: &[u8], opts: *const bpf_object_open_opts) -> *mut bpf_object {
        // SAFETY: the bytes and the options are valid for the call.
        unsafe { self.lib.bpf_object__open_mem(bytes.as_ptr().cast(), bytes.len(), opts) }
    }
    fn opened(&self) -> Result<Opened<'_, 'r, A>, Stop> {
        let raw = self.open_bytes(PROGRAMS, null());
        require(!raw.is_null(), || format!("the object does not open: {}", errno()))?;
        Ok(Opened { bench: self, raw })
    }
}

impl<A: Judged> Opened<'_, '_, A> {
    fn find(&self, name: &CStr) -> *mut bpf_map {
        // SAFETY: the object is open, and the name a C string.
        unsafe { self.bench.lib.bpf_object__find_map_by_name(self.raw, name.as_ptr()) }
    }
    /// The map `name`'s kind, flags, sizes and length.
    fn shape(&self, name: &CStr) -> [u32; 5] {
        let (lib, map) = (&self.bench.lib, self.find(name));
        if map.is_null() {
            return [0; 5];
        }
        // SAFETY: a map of an open object, which each call only reads.
        let kind = unsafe { lib.bpf_map__type(map) }.0;
        // SAFETY: as above.
        let flags = unsafe { lib.bpf_map__map_flags(map) };
        // SAFETY: as above.
        let key = unsafe { lib.bpf_map__key_size(map) };
        // SAFETY: as above.
        let value = unsafe { lib.bpf_map__value_size(map) };
        // SAFETY: as above.
        let entries = unsafe { lib.bpf_map__max_entries(map) };
        [kind, flags, key, value, entries]
    }
    fn resize(&self, name: &CStr, entries: u32) -> c_int {
        // SAFETY: a map of an open object.
        unsafe { self.bench.lib.bpf_map__set_max_entries(self.find(name), entries) }
    }
    fn load(&self) -> c_int {
        // SAFETY: the object is open and this thread's.
        unsafe { self.bench.lib.bpf_object__load(self.raw) }
    }
}

/// Every map as its source declares it, and every program by its function's name alone.
pub(super) fn declared<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    const MMAPABLE: u32 = devlib_bpf::BPF_F_MMAPABLE;
    let object = bench.opened()?;
    for (name, shape) in [
        (c"xsks", [bpf_map_type::XSKMAP.0, 0, 4, 4, 64]),
        (c"seen", [bpf_map_type::ARRAY.0, 0, 4, 8, 8]),
        (c"stats", [bpf_map_type::ARRAY.0, MMAPABLE, 4, 8, 16]),
        (c"last", [bpf_map_type::HASH.0, 0, 4, 8, 4]),
        (c"events", [bpf_map_type::RINGBUF.0, 0, 0, 0, 4096]),
        (c"arena", [bpf_map_type::ARENA.0, MMAPABLE, 0, 0, 4]),
    ] {
        same(&format!("{name:?}"), &object.shape(name), &shape)?;
    }
    let program = |name: &CStr| {
        // SAFETY: the object is open, and the name a C string.
        unsafe { bench.lib.bpf_object__find_program_by_name(object.raw, name.as_ptr()) }
    };
    for name in [c"way", c"notify", c"pass"] {
        require(!program(name).is_null(), || format!("no program {name:?}"))?;
    }
    require(program(c"xdp").is_null() && errno() == ENOENT, || format!("a program by its section's name: {}", errno()))?;
    require(object.find(c"absent").is_null() && errno() == ENOENT, || format!("a map the object lacks: {}", errno()))
}

/// Before the load a map has a length to set, no descriptor and no entries.
pub(super) fn before_a_load<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let object = bench.opened()?;
    same("a new length", &(object.resize(c"xsks", 4), object.shape(c"xsks")[4]), &(0, 4))?;
    same("a ring's length is raised", &(object.resize(c"events", 5000), object.shape(c"events")[4]), &(0, 8192))?;
    let (seen, zero) = (object.find(c"seen"), [0_u8; 8]);
    // SAFETY: a map of an open object.
    same("the descriptor", &unsafe { bench.lib.bpf_map__fd(seen) }, &-1)?;
    // SAFETY: a map of an open object, and a key and a value of its sizes.
    let written = unsafe { bench.lib.bpf_map__update_elem(seen, zero.as_ptr().cast(), 4, zero.as_ptr().cast(), 8, BPF_ANY) };
    same("a write", &written, &-ENOENT)?;
    // SAFETY: a program of the open object.
    let program = unsafe { bench.lib.bpf_object__find_program_by_name(object.raw, c"pass".as_ptr()) };
    // SAFETY: the port is the suite's.
    let link = unsafe { bench.lib.bpf_program__attach_xdp(program, bench.port.cast_signed()) };
    require(link.is_null() && errno() == EINVAL, || format!("an attach before the load: {}", errno()))?;
    // A length the kernel refuses is taken now, and judged by the load.
    same("no length", &(object.resize(c"seen", 0), object.load()), &(0, -EINVAL))
}

pub(super) fn no_object<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let refused = |what: &str, object: *mut bpf_object, wanted: c_int| {
        let code = errno();
        drop(Opened { bench, raw: object });
        require(object.is_null() && code == wanted, || format!("{what}: {code}, not {wanted}"))
    };
    let text = b"not an ELF file, and long enough to be read as one's header........";
    refused("a text", bench.open_bytes(text, null()), codes::FORMAT.get())?;
    refused("half an object", bench.open_bytes(&PROGRAMS[..PROGRAMS.len() / 2], null()), codes::FORMAT.get())?;
    refused("no bytes", bench.open_bytes(&[], null()), EINVAL)?;
    // Options longer than the library knows, with a byte set past what it knows.
    let mut wide = [0_usize; 512];
    (wide[0], wide[511]) = (4096, 1);
    refused("options of a later library", bench.open_bytes(PROGRAMS, wide.as_ptr().cast()), EINVAL)?;
    wide[511] = 0;
    let taken = bench.open_bytes(PROGRAMS, wide.as_ptr().cast());
    drop(Opened { bench, raw: taken });
    require(!taken.is_null(), || format!("longer options that say nothing more: {}", errno()))
}

/// An object loads once, and its lengths stand from then on.
pub(super) fn one_load<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let object = bench.opened()?;
    same("the load", &object.load(), &0)?;
    // SAFETY: a map of the loaded object.
    let fd = unsafe { bench.lib.bpf_map__fd(object.find(c"seen")) };
    require(fd >= 0, || format!("the descriptor after the load: {fd}"))?;
    same("a length after the load", &object.resize(c"seen", 4), &-codes::EBUSY.get())?;
    same("a second load", &object.load(), &-EINVAL)
}

/// The verifier's refusal is the load's, with its reasons in the log; a log too short says so.
pub(super) fn verifier_refuses<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    let mut log = vec![0x5a_u8; 16 * 1024];
    for (len, wanted) in [(16 * 1024, codes::EACCES), (16, codes::ENOSPC)] {
        let spec = ObjectSpec {
            bytes: REFUSED,
            name: None,
            sizes: &[],
            log: Some(&mut log[..len]),
        };
        // SAFETY: an object of this crate's own.
        let refused = unsafe { Object::new(&bench.lib, spec) };
        let Err(e) = refused else { return Err(Stop::Failed("an unchecked read was loaded".into())) };
        same("the refusal", &(e.entry(), e.error().raw_os_error()), &(bpf_object__load::ENTRY, Some(wanted.get())))?;
        drop(e);
        let text = CStr::from_bytes_until_nul(&log[..len]).map_err(|_| Stop::Failed("a log without an end".into()))?;
        let text = text.to_string_lossy();
        require(len == 16 || text.contains("invalid access to packet"), || format!("the log: {text}"))?;
    }
    Ok(())
}

/// A call the world refuses is not made: it answers the reason by its own convention.
pub(super) fn refused_calls<A: Judged>(bench: &mut Bench<'_, A>) -> Result<(), Stop> {
    unsafe extern "C" fn never(_: *mut core::ffi::c_void, _: *mut core::ffi::c_void, _: usize) -> c_int {
        -77
    }
    let object = bench.loaded()?;
    let seen = object.map(&bench.lib, c"seen").map_err(|e| failed("the map")(&e))?;
    let events = object.map(&bench.lib, c"events").map_err(|e| failed("the map")(&e))?;
    let pass = object.program(&bench.lib, c"pass").map_err(|e| failed("the program")(&e))?;
    let (lib, armed) = (&bench.lib, bench.armed);
    let refused = |entry: &'static str, (reason, code): (&'static str, core::num::NonZeroI32), attempt: &mut dyn FnMut() -> c_int| {
        let before = armed.told(entry);
        armed.refuse_next(entry, reason);
        same(entry, &attempt(), &-code.get())?;
        let after = armed.told(entry);
        let once = after.refused == before.refused + 1 && after.succeeded == before.succeeded;
        require(once, || format!("{entry} was to be refused once: {before:?}, then {after:?}"))
    };
    let null_or = |made: bool| if made { 0 } else { -errno() };
    let no_memory = ("ENOMEM", codes::ENOMEM);
    refused(bpf_object__open_mem::ENTRY, no_memory, &mut || null_or(!bench.open_bytes(PROGRAMS, null()).is_null()))?;
    let other = bench.opened()?;
    refused(bpf_object__load::ENTRY, ("EPERM", codes::EPERM), &mut || other.load())?;
    let (key, mut value) = (7_u32.to_ne_bytes(), [0x5a_u8; 8]);
    let (key, map) = (key.as_ptr().cast(), seen.as_ptr());
    refused(bpf_map__update_elem::ENTRY, no_memory, &mut || {
        // SAFETY: a map of the loaded object, and a key and a value of its sizes.
        unsafe { lib.bpf_map__update_elem(map, key, 4, value.as_ptr().cast(), 8, BPF_ANY) }
    })?;
    refused(bpf_map__lookup_elem::ENTRY, ("ENOENT", codes::ENOENT), &mut || {
        // SAFETY: as above, the value to be written.
        unsafe { lib.bpf_map__lookup_elem(map, key, 4, value.as_mut_ptr().cast(), 8, 0) }
    })?;
    same("the value of a refused read", &value, &[0x5a; 8])?;
    refused(bpf_map__delete_elem::ENTRY, ("ENOENT", codes::ENOENT), &mut || {
        // SAFETY: as above.
        unsafe { lib.bpf_map__delete_elem(map, key, 4, 0) }
    })?;
    refused(bpf_program__attach_xdp::ENTRY, ("EBUSY", codes::EBUSY), &mut || {
        // SAFETY: a program of the loaded object, and the suite's port.
        null_or(!unsafe { lib.bpf_program__attach_xdp(pass.as_ptr(), bench.port.cast_signed()) }.is_null())
    })?;
    let mut opts = bpf_xdp_query_opts::sized();
    opts.prog_id = 0x5a;
    refused(bpf_xdp_query::ENTRY, no_memory, &mut || {
        // SAFETY: options of their own size.
        unsafe { lib.bpf_xdp_query(bench.port.cast_signed(), 0, &raw mut opts) }
    })?;
    same("the answer of a refused query", &opts.prog_id, &0x5a)?;
    // SAFETY: a map of the loaded object.
    let fd = unsafe { lib.bpf_map__fd(events.as_ptr()) };
    let new = || {
        // SAFETY: the map's descriptor, and a function that reads nothing.
        unsafe { lib.ring_buffer__new(fd, never, core::ptr::null_mut(), null()) }
    };
    refused(ring_buffer__new::ENTRY, no_memory, &mut || null_or(!new().is_null()))?;
    let reader = new();
    require(!reader.is_null(), || format!("the reader after a refused one: {}", errno()))?;
    // SAFETY: the reader just made.
    let polled = refused(ring_buffer__poll::ENTRY, ("EINTR", codes::EINTR), &mut || unsafe { lib.ring_buffer__poll(reader, 0) });
    // SAFETY: the reader just made, freed once.
    unsafe { lib.ring_buffer__free(reader) };
    polled?;
    require(!bench.is_attached()?, || "a refused attach left a program on the port".into())
}
