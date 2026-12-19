//! `Scenario::set` on a `world.*` key: it takes effect before the world
//! is built, and is refused naming the order after; and the world's later keys refused at load.

use cleantest::prelude::*;
use worldports::{FileKind, prelude::*};

use crate::support::caught;

#[test]
fn a_set_world_clock_moves_the_worlds_start() {
    let s = Scenario::from_yaml("world: { clock: { at: 0 } }\nchecks: { now: \"2026-01-01T00:00:00.000000000Z\" }").set("world.clock.at", "2026-01-01T00:00:00Z");
    s.check("now", &s.world().clock().wall_now().to_string());
}

#[test]
fn a_set_world_env_reaches_the_world_and_may_name_a_new_variable() {
    let s = Scenario::from_yaml("world: { env: { A: '1' } }\nchecks: { a: '2', b: '7' }")
        .set("world.env.A", "2")
        .set("world.env.B", 7);
    let w = s.world();
    s.check("a", &w.env().var("A").unwrap_or_default());
    s.check("b", &w.env().var("B").unwrap_or_default());
    let t = Scenario::from_yaml("checks: { p: /opt/fake.so }").set("world.env.LD_PRELOAD", "/opt/fake.so");
    t.check("p", &t.world().env().var("LD_PRELOAD").unwrap_or_default());
}

#[test]
fn a_set_world_key_after_the_world_is_built_is_refused_naming_the_order() {
    let s = Scenario::from_yaml("world: { env: { A: '1' } }\nchecks: { a: '1' }");
    s.check("a", &s.world().env().var("A").unwrap_or_default());
    let m = caught(|| drop(s.set("world.env.A", "2")));
    expect(&m).contains_substring("set world.env.A: the scenario's world is already built (by `s.world()` or the run), so a `world.*` key set now would never reach it; set it before `s.world()`");
}

#[test]
fn a_set_world_key_is_checked_as_the_scenario_would_be() {
    let m = caught(|| drop(Scenario::from_yaml("world: { clock: { at: 0 } }").set("world.clock.at", "noon")));
    expect(&m).contains_substring("set world.clock.at: world.clock: at: `noon` is");
    let m = caught(|| drop(Scenario::from_yaml("types: {}").set("world.fs.files", 1)));
    expect(&m).contains_substring("set world.fs.files: the scenario has no `world:` to set inside");
}

#[test]
fn the_clocks_poll_tick_and_the_worlds_logs_are_refused_naming_their_rows() {
    let m = caught(|| drop(Scenario::from_yaml("world: { clock: { at: 0, poll_tick: 1ms } }").world()));
    expect(&m).contains_substring("`world.clock.poll_tick` is not read");
    let m = caught(|| drop(Scenario::from_yaml("world: { logs: { allow: [x] } }").world()));
    expect(&m).contains_substring("`world.logs:` is not a key of the world: ");
}

#[test]
fn the_fs_dirs_are_made_and_a_real_mount_spelled_wrong_refused() {
    let s = Scenario::from_yaml("world: { fs: { dirs: [ /var/lib/stage, /dev/shm/owner ] } }\nchecks: { x: 1 }");
    let w = s.world();
    assert_eq!(w.fs().metadata("/var/lib/stage").unwrap().kind, FileKind::Dir);
    assert_eq!(w.fs().metadata("/dev/shm/owner").unwrap().kind, FileKind::Dir);
    s.check("x", &1);
    let m = caught(|| drop(Scenario::from_yaml("world: { fs: { mounts: { /mnt/x: tmpfs } } }").world()));
    expect(&m).contains_substring("world.fs.mounts: invalid type: string \"tmpfs\", expected `{ real: ext4 }` or `{ real: hugetlbfs }`");
}

#[test]
fn of_is_reserved_beside_a_step() {
    let m = caught(|| drop(Scenario::from_yaml("steps: [ { kill: x, of: owner } ]").world()));
    expect(&m).contains_substring("steps[0] `of:` is reserved, as a key and as a verb (it would name a child");
}
