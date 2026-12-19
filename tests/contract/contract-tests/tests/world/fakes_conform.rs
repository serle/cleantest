//! The conformance check of `provider::answer`, over a fixture written with `#[fake]`: each row
//! of the script once announced to the world and once not, with the same answers and journal.
//! A crate that simulates a library writes this file's shape among its own tests.

use core::{
    ffi::{c_int, c_void},
    num::NonZeroI32,
    ptr,
};

use cleantest_sim::provider::{
    Provider, assert_fakes_conform,
    conformance::{ByWord, FILE, NODE, calls},
    fake, library_fakes,
};
use worldports::{LoadFlags, Loader as _, World as _};

use crate::support::{expect, world_from};

const EINVAL: NonZeroI32 = NonZeroI32::new(22).unwrap();

/// The handle `ctc_open` and `ctc_create` answer: never dereferenced.
fn handle() -> *mut c_void {
    ptr::without_provenance_mut(0x40)
}

/// Writes a handle through `out`.
///
/// # Safety
///
/// `out` is valid for the write of one pointer.
#[fake(entry = calls::open, refused = open_refused)]
unsafe extern "C" fn ctc_open(_e: &Provider<'_>, out: *mut *mut c_void) -> Result<c_int, NonZeroI32> {
    // SAFETY: the caller's `out` is valid for the write of one pointer.
    unsafe { out.write(handle()) };
    Ok(0)
}

/// What a refused `ctc_open` leaves in its out-parameter: null.
///
/// # Safety
///
/// `out` is valid for the write of one pointer.
unsafe fn open_refused(out: *mut *mut c_void) {
    // SAFETY: the caller's `out` is valid for the write of one pointer.
    unsafe { out.write(ptr::null_mut()) };
}

/// The convention of `ctc_create`: its code is in the word `ctc_word` answers.
fn by_word(_e: &Provider<'_>) -> ByWord {
    // SAFETY: `ctc_word` answers the calling thread's own word, which the world keeps for as
    // long as the thread and the world live.
    unsafe { ByWord::through(ctc_word) }
}

#[fake(entry = calls::create, convention = by_word)]
extern "C" fn ctc_create(_e: &Provider<'_>, n: u32) -> Result<*mut c_void, NonZeroI32> {
    if n == 0 { Err(EINVAL) } else { Ok(handle()) }
}

#[fake(entry = calls::word)]
extern "C" fn ctc_word(e: &Provider<'_>) -> *mut c_int {
    e.thread_local::<c_int>("ctc_word_value")
}

#[fake(entry = calls::walk, on = depth)]
extern "C" fn ctc_walk(e: &Provider<'_>, depth: u32) -> Result<c_int, NonZeroI32> {
    use worldports::Clock as _;
    let _ = e.clock().now();
    Ok(if depth > 0 { ctc_walk(depth - 1) } else { 0 })
}

#[fake(entry = calls::pair)]
extern "C" fn ctc_pair(_e: &Provider<'_>) -> Result<c_int, NonZeroI32> {
    let mut out = ptr::null_mut();
    // SAFETY: `out` is a local, valid for the write of one pointer.
    Ok(unsafe { ctc_open(&raw mut out) })
}

#[fake(entry = calls::crash)]
extern "C" fn ctc_crash(_e: &Provider<'_>) -> Result<c_int, NonZeroI32> {
    panic!("the fixture's fake panics, as the script asks")
}

library_fakes! {
    /// The conformance fixture: six fakes of `libctconform.so.1`, each bound to its version node.
    name: PROVIDERS,
    "libctconform.so.1": {
        fakes: [
            { symbol: ctc_open, node: "CTCONFORM_1", default: true, function: ctc_open },
            { symbol: ctc_create, node: "CTCONFORM_1", default: true, function: ctc_create },
            { symbol: ctc_word, node: "CTCONFORM_1", default: true, function: ctc_word },
            { symbol: ctc_walk, node: "CTCONFORM_1", default: true, function: ctc_walk },
            { symbol: ctc_pair, node: "CTCONFORM_1", default: true, function: ctc_pair },
            { symbol: ctc_crash, node: "CTCONFORM_1", default: true, function: ctc_crash },
        ],
        exports: { ctc_abi: { type: c_int, value: 7, node: "CTCONFORM_1" } },
        thread_locals: { ctc_word_value: { type: c_int, value: 0 } },
    },
    calls: [calls::CALLS],
}

#[cfg(not(miri))]
assert_fakes_conform! { providers: PROVIDERS, open: ctc_open, create: ctc_create, word: ctc_word, walk: ctc_walk, pair: ctc_pair, crash: ctc_crash }

/// The loader answers the fixture's rows: a lookup by node finds the row bound to it, a lookup
/// without one the row marked `default`, and a data export is the world's own instance, holding
/// its first value.
#[test]
#[cfg_attr(miri, ignore = "names a library entry: Miri cannot read the link section")]
fn a_lookup_by_node_finds_the_row_bound_to_it() {
    let w = world_from(&format!("libraries: {{ {FILE}: {{}} }}"), "versioned").expect("a world");
    let (file, node) = (std::ffi::CString::new(FILE).expect("a name"), std::ffi::CString::new(NODE).expect("a node"));
    // SAFETY: a test world's synthetic library runs no code when it is opened.
    let lib = unsafe { w.loader().open(&file, LoadFlags::standard()) }.expect("simulated");
    let by_node = w.loader().versioned_symbol(lib, c"ctc_open", &node);
    expect(&by_node.is_some()).eq(true);
    expect(&w.loader().symbol(lib, c"ctc_open")).eq(by_node);
    expect(&w.loader().versioned_symbol(lib, c"ctc_open", c"CTCONFORM_2")).eq(None);
    let abi = w.loader().symbol(lib, c"ctc_abi").expect("the export");
    let own = w.provider(FILE).expect("simulated").export::<c_int>("ctc_abi");
    expect(&abi.as_ptr().addr()).eq(own.addr());
    // SAFETY: the world's instance of the export, a `c_int` holding its first value.
    expect(&unsafe { own.read() }).eq(7);
    expect(&w.loader().symbol_at(abi).as_deref()).eq(Some(c"ctc_abi"));
}
