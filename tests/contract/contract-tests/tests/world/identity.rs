//! The doors that answer who is asking: a fork guard dated to its process, the values and the
//! loader a forked child keeps, the loader's id and link map, and a worker process, which only
//! the production world starts.

use std::ptr;

use cleantest_contract::{SimProcesses, SimWorld, isolated_test};
use worldports::{ForkGuard, Issuer, Library, LoadFlags, Loader, Os, Processes, Timestamp, WorkerError, WorkerMain, WorkerRequest, WorkerStart, World, WorldCell};
use worldports_host::Host;

use crate::support::{expect, world_from};

/// A world serving libctquote from its fakes.
const SERVED: &str = "libraries: { libctquote.so.1: {} }";

/// A guard says "forked" in the process a fork made, for the production world and the test
/// world alike, and a guard the child makes for its own world does not.
/// Doors: `os.fork_guard`.
/// Resources: `fork_guard.is_forked`, `fork_guard.check`, `fork_guard.assert`.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_guard_tells_its_own_process_from_a_forked_one() {
    let w = SimWorld::new();
    let (host, sim) = (Host.os().fork_guard(), w.os().fork_guard());
    expect(&(host.is_forked(), sim.is_forked())).eq((false, false));
    expect(&(host.check().is_ok(), sim.check().is_ok())).eq((true, true));
    host.assert();
    sim.assert();
    let child = w.fork_with(|cw| {
        let own = cw.os().fork_guard();
        own.assert();
        let checks = i32::from(host.check().is_err()) << 3 | i32::from(sim.check().is_err()) << 4;
        i32::from(host.is_forked()) | i32::from(sim.is_forked()) << 1 | i32::from(own.is_forked()) << 2 | checks
    });
    // The parent's two guards say forked in the child, and their checks refuse; the child's own
    // guard does not.
    expect(&child.value().as_i64()).eq(Some(0b11011));
    expect(&(host.is_forked(), sim.is_forked())).eq((false, false));
}

/// A forked child keeps the values its parent's `cached` made, at the same address and with no
/// `init` run, as a real fork's child keeps its statics; a value the parent never made is the
/// child's to make.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_forked_child_keeps_its_parents_cached_values() {
    static SPX_STRIKE: WorldCell<u64> = WorldCell::new();
    static LATER: WorldCell<u64> = WorldCell::new();
    let w = SimWorld::new();
    let parent: &'static u64 = w.cached(&SPX_STRIKE, || 4_800).expect("made");
    let child = w.fork_with(move |cw| {
        let kept = cw.cached(&SPX_STRIKE, || 1).expect("made");
        let made = *cw.cached(&LATER, || 2).expect("made");
        i32::from(ptr::eq(kept, parent)) * 100_000 + i32::try_from(*kept * 10 + made).expect("small")
    });
    // Same address (1), the parent's value (4800) and the child's own later value (2).
    expect(&child.value().as_i64()).eq(Some(148_002));
}

/// A forked child keeps its parent's loader, as a real fork's child keeps the process's linker:
/// a library the parent opened and cached is the child's through `cached`, answers its symbols,
/// is still in the process, and carries the child's loader's own id.
/// Doors: `loader.open`, `loader.symbol`, `loader.in_process`, `loader.issuer`.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_forked_child_resolves_through_the_library_its_parent_cached() {
    static QUOTES: WorldCell<Library> = WorldCell::new();
    let w = world_from(SERVED, "fork_library").expect("a world");
    // SAFETY: the library is the world's fake, whose initialisers run no code.
    let lib = *w
        .cached(&QUOTES, || unsafe { w.loader().open(c"libctquote.so.1", LoadFlags::standard()) }.expect("served"))
        .expect("made");
    expect(&w.loader().symbol(lib, c"cq_post").is_some()).eq(true);
    let issuer = w.loader().issuer();
    let child = w.fork_with(move |cw| {
        let kept = *cw.cached(&QUOTES, || panic!("the parent's library was not kept")).expect("made");
        let l = cw.loader();
        i32::from(kept == lib) | i32::from(l.symbol(kept, c"cq_post").is_some()) << 1 | i32::from(l.in_process(c"libctquote.so.1").is_some()) << 2 | i32::from(l.issuer() == issuer) << 3
    });
    expect(&child.value().as_i64()).eq(Some(0b1111));
}

/// A binding kept with the id of the loader that made it, as a binding library keeps one and
/// checks it on every read, is accepted in a forked child: the child's loader is the parent's.
/// Doors: `loader.issuer`.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_binding_kept_with_its_loaders_id_is_accepted_in_a_forked_child() {
    static BOUND: WorldCell<(Issuer, Library)> = WorldCell::new();
    let w = world_from(SERVED, "fork_binding").expect("a world");
    let bind = |w: &SimWorld| {
        let issuer = w.loader().issuer();
        // SAFETY: the library is the world's fake, whose initialisers run no code.
        (issuer, unsafe { w.loader().open(c"libctquote.so.1", LoadFlags::standard()) }.expect("served"))
    };
    w.cached(&BOUND, || bind(&w)).expect("made");
    let child = w.fork_with(|cw| {
        let (issuer, lib) = *cw.cached(&BOUND, || bind(&cw)).expect("made");
        assert_eq!(issuer, cw.loader().issuer(), "the binding was cached by another world's loader");
        i32::from(cw.loader().symbol(lib, c"cq_post").is_some())
    });
    expect(&child.value().as_i64()).eq(Some(1));
}

/// Each loader puts its own id on its tokens, and its link map starts at the main program; the
/// test world's lists only the main program until it serves a library.
/// Doors: `loader.issuer`, `loader.link_map`.
#[test]
#[cfg_attr(miri, ignore = "dl_iterate_phdr is a foreign call Miri cannot make")]
fn each_loader_names_itself_and_lists_the_main_program_first() {
    let (a, b) = (SimWorld::new(), SimWorld::new());
    expect(&(a.loader().issuer() == b.loader().issuer())).eq(false);
    expect(&(Host.loader().issuer() == a.loader().issuer())).eq(false);
    for (issuer, main, map) in [
        (Host.loader().issuer(), Host.loader().object_of(Host.loader().main_program()), Host.loader().link_map()),
        (a.loader().issuer(), a.loader().object_of(a.loader().main_program()), a.loader().link_map()),
    ] {
        expect(&(main.issuer() == issuer)).eq(true);
        expect(&map.first().copied()).eq(Some(main));
    }
    expect(&a.loader().link_map().len()).eq(1);
    expect(&(Host.loader().link_map().len() > 1)).eq(true);
}

/// A worker the test asks for.
struct Quote;

impl WorkerMain<SimProcesses> for Quote {
    type World = SimWorld;
    fn main(_: &SimWorld, _start: WorkerStart<SimProcesses>) {}
}

/// The test world starts no worker process: its children are `fork_with`'s and `child`'s, which
/// it joins to the world. It refuses before anything runs, so the request may be made elsewhere.
/// Doors: `processes.fork_worker_by`.
#[test]
fn the_test_world_refuses_a_worker_before_it_runs() {
    let w = SimWorld::new();
    let Err(e) = w.processes().fork_worker_by::<Quote>(&WorkerRequest::new(b"SPX"), Timestamp::MAX) else {
        panic!("the test world started a worker");
    };
    expect(&matches!(e, WorkerError::Unavailable(_))).eq(true);
    expect(&e.may_have_run()).eq(false);
}
