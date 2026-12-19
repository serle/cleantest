//! `SimLoader` against the loader contract's coherence rules: with no library, and with a
//! library routed to the real dynamic linker, whose definitions the rules check.

use worldports::{
    Loader, World as _,
    conformance::{LoaderProbe, loader_coherence},
};

use crate::{RunnerWorld as _, SimClock, SimLoader, SimWorld, TestId, WorldDecl, provider::LibrariesDecl};

/// The loader of a world that declares `libraries`, on a clock of its own. The world stays
/// alive behind it: a loader is a handle on its world's parts.
fn loader(libraries: LibrariesDecl, name: &str) -> SimLoader {
    let mut decl = WorldDecl::default();
    decl.libraries = libraries;
    let w = SimWorld::build(decl, SimClock::at_zero(), TestId::new(name, None)).expect("a declaration the loader serves");
    let loader = w.loader().clone();
    // The test's own world: kept for the process's life, so its end checks never run under it.
    core::mem::forget(w);
    loader
}

#[test]
#[cfg_attr(miri, ignore = "the rules' refusals unwind through a panic hook Miri runs slowly")]
fn a_loader_serving_no_library_keeps_the_coherence_rules() {
    loader_coherence(&loader(LibrariesDecl::default(), "no_library"), None).expect("coherent");
}

#[test]
#[cfg_attr(miri, ignore = "dlopen and dladdr are foreign calls Miri cannot make")]
fn a_library_routed_to_the_real_linker_keeps_the_coherence_rules() {
    // `libc.so.6: { backend: real }`, as a child's descriptor carries it.
    let decl = LibrariesDecl::from_lines(["libc.so.6\tpresent\t-\t-\tfalse\treal\t-"]).expect("a declaration line");
    let l = loader(decl, "real_linker");
    let library = l.in_process(c"libc.so.6").expect("the C library is loaded");
    let probe = LoaderProbe {
        library,
        defined: c"write",
        version: None,
        soname: Some(c"libc.so.6"),
    };
    loader_coherence(&l, Some(probe)).expect("coherent");
}
