//! `libbpf.so.1`: the functions a program calls.
//!
//! An object, a program, a map, a link or a reader that the library never gave, or gave and took
//! back, is undefined behaviour in C (the real library crashes); here it fails the test and the
//! call is refused.

mod links;
mod maps;
mod objects;
mod rings;

use core::{
    ffi::{VaList, c_char, c_int, c_uint},
    ptr,
};
use std::{collections::BTreeMap, sync::Arc};

use cleantest_sim::provider::{Provider, fake, library_fakes};
use devlib_bpf::{
    self as bpf,
    abi::{libbpf_print_fn_t, libbpf_print_level},
};

use crate::{map::Map, rule::Rule};
use links::{Link, bpf_link__destroy, bpf_program__attach_xdp, bpf_xdp_query};
use maps::{
    bpf_map__delete_elem, bpf_map__fd, bpf_map__initial_value, bpf_map__key_size, bpf_map__lookup_elem, bpf_map__map_flags, bpf_map__max_entries, bpf_map__set_max_entries, bpf_map__type,
    bpf_map__update_elem, bpf_map__value_size,
};
use objects::{Object, bpf_object__close, bpf_object__find_map_by_name, bpf_object__find_program_by_name, bpf_object__load, bpf_object__open_mem};
use rings::{Reader, ring_buffer__consume, ring_buffer__free, ring_buffer__new, ring_buffer__poll};

pub(crate) const FILE: &str = "libbpf.so.1";

library_fakes! {
    /// libbpf, simulated, over the world's ports.
    name: PROVIDERS,
    "libbpf.so.1": {
        fakes: [
            { symbol: libbpf_major_version, node: "LIBBPF_0.6.0", default: true, function: libbpf_major_version },
            { symbol: libbpf_minor_version, node: "LIBBPF_0.6.0", default: true, function: libbpf_minor_version },
            { symbol: libbpf_set_print, node: "LIBBPF_0.0.1", default: true, function: libbpf_set_print },
            { symbol: bpf_object__open_mem, node: "LIBBPF_0.0.6", default: true, function: bpf_object__open_mem },
            { symbol: bpf_object__load, node: "LIBBPF_0.0.1", default: true, function: bpf_object__load },
            { symbol: bpf_object__close, node: "LIBBPF_0.0.1", default: true, function: bpf_object__close },
            { symbol: bpf_object__find_program_by_name, node: "LIBBPF_0.0.7", default: true, function: bpf_object__find_program_by_name },
            { symbol: bpf_object__find_map_by_name, node: "LIBBPF_0.0.1", default: true, function: bpf_object__find_map_by_name },
            { symbol: bpf_map__set_max_entries, node: "LIBBPF_0.1.0", default: true, function: bpf_map__set_max_entries },
            { symbol: bpf_map__fd, node: "LIBBPF_0.0.1", default: true, function: bpf_map__fd },
            { symbol: bpf_map__map_flags, node: "LIBBPF_0.1.0", default: true, function: bpf_map__map_flags },
            { symbol: bpf_map__initial_value, node: "LIBBPF_0.5.0", default: true, function: bpf_map__initial_value },
            { symbol: bpf_map__type, node: "LIBBPF_0.1.0", default: true, function: bpf_map__type },
            { symbol: bpf_map__key_size, node: "LIBBPF_0.1.0", default: true, function: bpf_map__key_size },
            { symbol: bpf_map__value_size, node: "LIBBPF_0.1.0", default: true, function: bpf_map__value_size },
            { symbol: bpf_map__max_entries, node: "LIBBPF_0.1.0", default: true, function: bpf_map__max_entries },
            { symbol: bpf_map__update_elem, node: "LIBBPF_0.8.0", default: true, function: bpf_map__update_elem },
            { symbol: bpf_map__lookup_elem, node: "LIBBPF_0.8.0", default: true, function: bpf_map__lookup_elem },
            { symbol: bpf_map__delete_elem, node: "LIBBPF_0.8.0", default: true, function: bpf_map__delete_elem },
            { symbol: bpf_program__attach_xdp, node: "LIBBPF_0.1.0", default: true, function: bpf_program__attach_xdp },
            { symbol: bpf_link__destroy, node: "LIBBPF_0.0.4", default: true, function: bpf_link__destroy },
            { symbol: bpf_xdp_query, node: "LIBBPF_0.7.0", default: true, function: bpf_xdp_query },
            { symbol: ring_buffer__new, node: "LIBBPF_0.0.9", default: true, function: ring_buffer__new },
            { symbol: ring_buffer__free, node: "LIBBPF_0.0.9", default: true, function: ring_buffer__free },
            { symbol: ring_buffer__poll, node: "LIBBPF_0.0.9", default: true, function: ring_buffer__poll },
            { symbol: ring_buffer__consume, node: "LIBBPF_0.0.9", default: true, function: ring_buffer__consume },
        ],
    },
}

/// What the library holds in one world.
#[derive(Clone, Default)]
struct Library {
    /// Every handle's address, and every program's number, is a new one.
    made: usize,
    objects: BTreeMap<usize, Object>,
    links: BTreeMap<usize, Arc<Link>>,
    readers: BTreeMap<usize, Reader>,
    rules: BTreeMap<String, Rule>,
    printer: Printer,
}

/// Where the library's own words go.
#[derive(Clone, Copy)]
struct Printer(Option<libbpf_print_fn_t>);

impl Default for Printer {
    fn default() -> Self {
        Self(Some(unheard))
    }
}

impl Library {
    /// The address of a new handle. Nothing is there, and no other handle ever has it.
    fn token(&mut self) -> usize {
        self.made += 1;
        0x5bf0_0000_0000 + self.made * 64
    }
    /// The map whose handle is at `at`, with the object that holds it.
    fn map(&mut self, at: usize) -> Option<(&mut Object, usize)> {
        let owner = self.objects.values_mut().find(|o| o.maps.iter().any(|m| m.handle == at))?;
        let index = owner.maps.iter().position(|m| m.handle == at)?;
        Some((owner, index))
    }
    /// The created map whose descriptor is `fd`.
    fn map_of(&self, fd: c_int) -> Option<Arc<Map>> {
        let mut made = self.objects.values().flat_map(|o| &o.maps).filter_map(|m| m.made.as_ref());
        made.find(|m| m.fd() == fd).cloned()
    }
}

pub(crate) fn learn(e: &Provider<'_>, rule: Rule) {
    e.state(|l: &mut Library| l.rules.insert(rule.name.clone(), rule));
}

/// Says that the program handed `call` something the library does not have.
fn stale(e: &Provider<'_>, call: &str, what: &str) {
    e.fail(format_args!("{call} was given no {what} of the library, or one that is gone"));
}

const fn handle<T>(at: usize) -> *mut T {
    ptr::without_provenance_mut(at)
}

unsafe extern "C" fn libbpf_major_version() -> u32 {
    1
}
unsafe extern "C" fn libbpf_minor_version() -> u32 {
    6
}

/// The printer a world starts with: what the library says, nobody reads.
unsafe extern "C" fn unheard(_: libbpf_print_level, _: *const c_char, _: VaList<'_>) -> c_int {
    0
}

#[fake(entry = bpf::libbpf_set_print)]
extern "C" fn libbpf_set_print(e: &Provider<'_>, fn_: Option<libbpf_print_fn_t>) -> Option<libbpf_print_fn_t> {
    e.state(|l: &mut Library| core::mem::replace(&mut l.printer, Printer(fn_))).0
}

/// Calls the printer with a format and its arguments, as a C caller does.
unsafe extern "C" fn print(printer: libbpf_print_fn_t, level: c_uint, format: *const c_char, args: ...) {
    // SAFETY: the program's printer, called as libbpf calls it: a format and its arguments.
    let _ = unsafe { printer(libbpf_print_level(level), format, args) };
}

/// Tells the program's printer `line`, at the warning level, from inside the call `C`.
fn warn<C: worldports::Call>(e: &Provider<'_>, line: &str) {
    let Some(printer) = e.state(|l: &mut Library| l.printer).0 else { return };
    let line: Vec<u8> = line.bytes().filter(|b| *b != 0).chain([0]).collect();
    // SAFETY: the format takes one C string, which lives across the call; a printer is sound to
    // call on the thread of any call of the library (`libbpf_set_print`'s contract).
    e.call_program::<C, _>(|| unsafe { print(printer, libbpf_print_level::WARN.0, c"libbpf: %s\n".as_ptr(), line.as_ptr()) });
}
