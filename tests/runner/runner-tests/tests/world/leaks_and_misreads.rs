//! The world's rules a test meets by accident: a resource kept on purpose (`Leak`), the world's seed in the report,
//! a misread `world:` key named by its path, the loader's failure text, and the `.set` paths
//! that must exist.

use cleantest::prelude::*;
use worldports::{LoadFailure, LoadFlags, prelude::*};

use crate::support::caught;

/// A failing check's report in a scenario whose world is built.
fn report(world: &str) -> String {
    caught(|| {
        let s = Scenario::from_yaml(&format!("world: {world}\nchecks: {{ x: 1 }}"));
        let _ = s.world();
        s.check("x", &2);
        drop(s);
    })
}

/// The world draws no random number yet, so its block shows no seed.
#[test]
fn the_world_block_shows_no_seed() {
    let r = report("{}");
    expect(&r).contains_substring("\n--- world\n  test: ");
    expect(&r).not(m::contains_substring("random"));
}

#[test]
fn a_misread_world_key_is_named_by_its_path() {
    let m = caught(|| drop(Scenario::from_yaml("world: { faults: { fs.read: { fail: EIO, nth: second } } }\nchecks: { x: 1 }").world()));
    expect(&m).contains_substring("world.faults.fs.read: invalid type: string \"second\", expected u64");
}

#[test]
fn a_failed_load_prints_the_loaders_text_once() {
    let w = SimWorld::new();
    // SAFETY: a test world loads nothing, so no initialiser runs.
    let e: LoadFailure = unsafe { w.loader().open(c"libcuda.so.1", LoadFlags::standard()) }.expect_err("undeclared");
    expect(&e.to_string()).eq("libcuda.so.1: cannot open shared object file: No such file or directory");
    expect(&(LoadFlags::default() == LoadFlags::standard())).eq(true);
}

#[test]
fn a_set_path_other_than_a_world_env_variable_must_exist() {
    let m = caught(|| drop(Scenario::from_yaml("world: { env: { A: '1' } }\nchecks: { a: '1' }").set("world.evn.TZ", "UTC")));
    expect(&m).contains_substring("set world.evn.TZ:");
    let m = caught(|| drop(Scenario::from_yaml("world: { clock: { at: 0 } }\nchecks: { a: '1' }").set("world.clock.tick", "1ms")));
    expect(&m).contains_substring("set world.clock.tick:");
}

/// A fault names one of the part's methods as its trait spells it; any other name is a load
/// error listing the part's calls.
#[test]
fn a_fault_names_a_method_of_its_part() {
    let m = caught(|| drop(Scenario::from_yaml("world: { faults: { fs.fsync: { fail: EIO } } }\nchecks: { x: 1 }").world()));
    expect(&m).contains_substring("world.faults.fs.fsync: `fsync` is not a call of fs; its calls: ");
    expect(&m).contains_substring("sync_all");
}
