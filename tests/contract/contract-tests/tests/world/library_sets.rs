//! Files that come in together: a block's `needs:`, and `Loader::open_set`.
//!
//! ```text
//!  libraries: { libcttwin_a.so.1: {} }       needs: ["libcttwin_b.so.1"]  ──▶  both live
//!  libraries: {}  + open_set([a, b])         both dormant until the set brings them in
//! ```

use core::{
    ffi::{c_int, c_void},
    ptr::NonNull,
};

use cleantest_sim::provider::library_fakes;
use worldports::{LoadFailure, LoadFlags, Loader as _, World as _, conformance::loader_set_coherence};

use crate::support::{expect, world_from};

extern "C" fn twin_a() -> c_int {
    1
}
extern "C" fn twin_b() -> c_int {
    2
}
/// The name both files define: a lookup in a set finds the first member's.
extern "C" fn twin_shared_of_a() -> c_int {
    10
}
extern "C" fn twin_shared_of_b() -> c_int {
    20
}

library_fakes! {
    /// Two files of one family: the first needs the second.
    name: TWINS,
    "libcttwin_a.so.1": {
        needs: ["libcttwin_b.so.1"],
        fakes: [twin_a, { symbol: twin_shared, function: twin_shared_of_a }],
    },
    "libcttwin_b.so.1": {
        fakes: [twin_b, { symbol: twin_shared, function: twin_shared_of_b }],
    },
}

/// Calls the function a lookup answered.
fn call(at: NonNull<c_void>) -> c_int {
    // SAFETY: every symbol of the two files is an `extern "C" fn() -> c_int` of this file.
    let f = unsafe { core::mem::transmute::<*mut c_void, extern "C" fn() -> c_int>(at.as_ptr()) };
    f()
}

/// A declared file brings in the files it needs: the needed one opens and answers its symbols,
/// though the scenario names only the first.
#[test]
#[cfg_attr(miri, ignore = "reads the link section for the block")]
fn a_declared_file_brings_in_the_files_it_needs() {
    let w = world_from("libraries: { libcttwin_a.so.1: {} }", "needs").expect("a world");
    // SAFETY: a test world's synthetic library runs no code when it is opened.
    let b = unsafe { w.loader().open(c"libcttwin_b.so.1", LoadFlags::standard()) }.expect("brought in by the first file");
    expect(&w.loader().symbol(b, c"twin_b").map(call)).eq(Some(2));
    expect(&w.loader().symbol(b, c"twin_a")).eq(None);
}

/// A file the scenario does not declare, and no declared file needs, is not there: opening it
/// fails as a missing file does.
#[test]
#[cfg_attr(miri, ignore = "reads the link section for the block")]
fn a_file_nothing_declares_is_not_loaded() {
    let w = world_from("libraries: { libctquote.so.1: {} }", "dormant").expect("a world");
    // SAFETY: a test world's synthetic library runs no code when it is opened.
    let refused = unsafe { w.loader().open(c"libcttwin_b.so.1", LoadFlags::standard()) };
    expect(&matches!(refused, Err(LoadFailure::Absent { .. } | LoadFailure::NotLoaded { .. }))).eq(true);
    let _ = w.take_declined();
}

/// Doors: `loader.open_set`.
///
/// A set brings its members in together and answers one token: a lookup searches the members
/// in the order they were listed, so a name two of them define is the first one's.
#[test]
#[cfg_attr(miri, ignore = "reads the link section for the block")]
fn a_set_brings_its_members_in_and_searches_them_in_order() {
    let w = world_from("libraries: { libctquote.so.1: {} }", "open_set").expect("a world");
    // SAFETY: a test world's synthetic libraries run no code when they are opened; the two files
    // are one family's, written to be loaded together.
    let set = unsafe { w.loader().open_set(&[c"libcttwin_b.so.1", c"libcttwin_a.so.1"], LoadFlags::standard()) }.expect("the set");
    expect(&w.loader().symbol(set, c"twin_a").map(call)).eq(Some(1));
    expect(&w.loader().symbol(set, c"twin_b").map(call)).eq(Some(2));
    expect(&w.loader().symbol(set, c"twin_shared").map(call)).eq(Some(20));
    expect(&w.loader().symbol(set, c"twin_missing")).eq(None);
    // The set's own object is in the link map and is neither member's: the contract's own check.
    loader_set_coherence(w.loader(), set, &[c"libcttwin_b.so.1", c"libcttwin_a.so.1"]).expect("a coherent set");
    // SAFETY: as above; the member is live now, so it opens by its own name too.
    let a = unsafe { w.loader().open(c"libcttwin_a.so.1", LoadFlags::standard()) }.expect("live after the set");
    expect(&w.loader().symbol(a, c"twin_shared").map(call)).eq(Some(10));
    expect(&w.journal().lines().iter().any(|l| l.starts_with("loader.open_set libcttwin_b.so.1, libcttwin_a.so.1 (simulated)"))).eq(true);
}

/// A library loads a file itself, as one with plugins does: the program finds it in the process,
/// with what it needs, and not before.
#[test]
#[cfg_attr(miri, ignore = "reads the link section for the block")]
fn a_library_loads_another_file_by_itself() {
    let w = world_from("libraries: { libctquote.so.1: {} }", "load").expect("a world");
    let there = || (w.loader().in_process(c"libcttwin_a.so.1").is_some(), w.loader().in_process(c"libcttwin_b.so.1").is_some());
    expect(&there()).eq((false, false));
    let quote = w.provider("libctquote.so.1").expect("simulated");
    expect(&quote.load("libctnone.so.9")).eq(false);
    expect(&quote.load("libcttwin_a.so.1")).eq(true);
    expect(&there()).eq((true, true));
}

/// A set with a member no linked crate simulates is refused whole.
#[test]
#[cfg_attr(miri, ignore = "reads the link section for the block")]
fn a_set_with_an_unknown_member_is_refused() {
    let w = world_from("libraries: { libctquote.so.1: {} }", "open_set_refused").expect("a world");
    // SAFETY: a test world's synthetic libraries run no code when they are opened.
    let refused = unsafe { w.loader().open_set(&[c"libcttwin_a.so.1", c"libctnone.so.9"], LoadFlags::standard()) };
    expect(&refused.is_err()).eq(true);
    let _ = w.take_declined();
}
