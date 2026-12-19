//! The limits of a child's world, each refused where a test first reaches it: a
//! declaration at load, a child that would not see what the world declares at its spawn or fork,
//! the slots of ended children at the next reservation, and a child's wait on its own clock.

use std::{
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    time::Duration,
};

use cleantest_contract::{Child, ChildOutcome, SimWorld, isolated_test, verb};
use worldports::{Clock, MapFlags, MemfdFlags, Os, PageSize, Prot, Rlimit, RlimitResource, Shm as _, World as _};

use crate::support::{caught, expect, world_from};

#[verb]
fn idle(_w: SimWorld) -> u32 {
    0
}

/// Waits one second past the child's time on the child's own clock.
#[verb]
fn sleeper(w: SimWorld) -> u32 {
    let clock = w.clock();
    clock.sleep_by(clock.now() + Duration::from_secs(1));
    0
}

/// Returns the child's time, in whole seconds from the epoch.
#[verb]
fn seconds(w: SimWorld) -> u32 {
    u32::try_from(w.clock().now().as_nanos() / 1_000_000_000).expect("a time within u32 seconds")
}

fn refusal(yaml: &str) -> String {
    world_from(yaml, "limits").err().map(|e| e.to_string()).unwrap_or_default()
}

/// Limit 4: a `fail:` (or a transfer fault) narrowed to a child with `of:`, or to a thread with
/// `thread:`, is refused at load naming the key, never left to fail at the world's end as a fault
/// that never fired.
#[test]
fn a_fault_narrowed_to_a_child_or_a_thread_is_refused_at_load() {
    for (yaml, says) in [
        (
            "faults: { fs.sync_all: { fail: EIO, of: quoter } }",
            "world.faults.fs.sync_all.of: `of:` names a child or a peer, and a child's world does not take the test's `fail:` faults",
        ),
        (
            "faults: { fs.sync_all: { fail: EIO, thread: \"0\" } }",
            "world.faults.fs.sync_all.thread: `thread:` narrows a fault to one thread",
        ),
        ("faults: { fs.file.read: [ { fail: EIO }, { short: 1, of: quoter } ] }", "world.faults.fs.file.read[1].of: "),
    ] {
        expect(&refusal(yaml)).contains_substring(says);
    }
    expect(&refusal("faults: { fs.sync_all: { fail: EIO, of: quoter } }")).contains_substring("a `fail:` acts in the test process");
}

/// Limit 2: a world that declares more of its machine than the huge-page pools refuses a spawn
/// before the child starts, naming the key; one that declares the pools alone spawns.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_child_of_a_world_declaring_more_than_its_pools_is_refused_naming_the_key() {
    let w = world_from("host: { numa: [ { cpus: 0-3, hugepages: { 2MiB: { nr: 4 } } } ] }", "host-cpus").expect("a world");
    let m = caught(|| drop(w.child("idle").spawn(idle)));
    expect(&m).contains_substring("child `idle`: world.host.numa[0].cpus: a child's world starts from the default machine");
    expect(&m).contains_substring("declare the machine only in a test that starts no child");
    let w = world_from("host: { thp: { enabled: never } }", "host-thp").expect("a world");
    expect(&caught(|| drop(w.child("idle").spawn(idle)))).contains_substring("world.host.thp: ");
    let w = world_from("host: { own_addresses: over_links }", "host-own-addresses").expect("a world");
    expect(&caught(|| drop(w.child("idle").spawn(idle)))).contains_substring("world.host.own_addresses: ");
    let w = world_from("host: { commands: { ls: [ { stdout: price } ] } }", "host-commands").expect("a world");
    expect(&caught(|| drop(w.child("idle").spawn(idle)))).contains_substring("world.host.commands: ");
    let pools = world_from("host: { numa: [ { hugepages: { 2MiB: { nr: 4 } } } ] }", "host-pools").expect("a world");
    expect(&pools.child("idle").spawn(idle).value().as_i64()).eq(Some(0));
}

/// Limit 2 for a fork, and limit 6: a forked child's world takes neither the machine past the
/// pools, nor a park or kill naming it, nor an rlimit this process set through the world; each
/// refuses the fork before it is made.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_fork_whose_child_would_not_see_the_world_is_refused() {
    let w = world_from("host: { cgroup: { path: /test.slice/cleantest } }", "fork-host").expect("a world");
    expect(&caught(|| drop(w.fork_with(|_w| 0)))).contains_substring("fork_with: world.host.cgroup: a child's world starts from the default machine");
    // The refused fork above took no name, so the next is `test.fork-0`.
    let w = world_from("faults: { fs.write: { park: true, of: test.fork-0 } }", "fork-park").expect("a world");
    let m = caught(|| drop(w.fork_with(|_w| 0)));
    expect(&m).contains_substring("fork_with: world.faults.fs.write: this park or kill names the forked child `test.fork-0`");
    expect(&m).contains_substring("spawn the child (`w.child(..).spawn(verb)`)");
    let w = SimWorld::new();
    let nofile = w.os().getrlimit(RlimitResource::Nofile).expect("getrlimit");
    let lower = Rlimit {
        soft: nofile.soft.map(|s| s.min(512)),
        hard: nofile.hard,
    };
    w.os().setrlimit(RlimitResource::Nofile, lower).expect("setrlimit");
    let m = caught(|| drop(w.fork_with(|_w| 0)));
    expect(&m).contains_substring("fork_with: this process changed state a child inherits or sees on Linux with `os.setrlimit`");
    expect(&m).contains_substring("start the child before the change");
}

/// Limit 5: the slots of children that ended stay taken until their handles drop, so a fork that
/// finds every slot taken by them is refused naming the limit; dropping the handles frees them.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_child_refused_for_slots_held_by_ended_children_names_the_limit() {
    let w = SimWorld::new();
    let mut ended = Vec::new();
    let refused = loop {
        match catch_unwind(AssertUnwindSafe(|| w.fork_with(|_w| 0))) {
            Ok(c) => {
                expect(&matches!(c.wait(), ChildOutcome::Exited(_))).eq(true);
                ended.push(c);
            }
            Err(p) => break p.downcast_ref::<String>().cloned().unwrap_or_default(),
        }
    };
    expect(&ended.len()).eq(63);
    expect(&refused.as_str()).contains_substring("fork_with: every one of the 63 child slots is taken, 63 of them by children that have ended");
    expect(&refused.as_str()).contains_substring("drop the ended children's handles");
    drop(ended);
    expect(&w.fork_with(|_w| 7).value().as_i64()).eq(Some(7));
}

/// Limit 1: no advance of the test's reaches a child's clock, so a child's wait past its time on
/// its own clock is refused there, ending the child as panicked, never left to hang.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_childs_wait_past_its_time_on_its_clock_is_refused() {
    let w = SimWorld::new();
    match w.child("sleeper").spawn(sleeper).wait() {
        ChildOutcome::Panicked(m) => {
            expect(&m.as_str()).contains_substring("a child's clock: this thread waits past the child's time");
            expect(&m.as_str()).contains_substring("the test advances, then starts the child");
        }
        other => panic!("not refused: {other:?}"),
    }
}

/// Limit 1, the way out: a child reads the test's time at its start, so the test advances, then
/// starts the child.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_child_started_after_an_advance_reads_the_advanced_time() {
    let w = SimWorld::new();
    let first = w.child("first").spawn(seconds);
    expect(&first.value().as_i64()).eq(Some(0));
    w.clock().advance(Duration::from_secs(90));
    expect(&w.child("second").spawn(seconds).value().as_i64()).eq(Some(90));
}

/// Limit 1 in a forked child, whose clock is its own as a spawned child's is.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_forked_childs_wait_past_its_time_on_its_clock_is_refused() {
    let w = SimWorld::new();
    let child = w.fork_with(|cw| {
        let clock = cw.clock();
        clock.sleep_by(clock.now() + Duration::from_secs(1));
        0
    });
    match child.wait() {
        ChildOutcome::Panicked(m) => expect(&m.as_str()).contains_substring("the test advances, then starts the child"),
        other => panic!("not refused: {other:?}"),
    }
}

/// The errno a call was refused with; 0 for one that was not.
fn refusal_of<T>(answer: io::Result<T>) -> i32 {
    answer.err().map_or(0, |e| e.raw_os_error().unwrap_or(-1))
}

/// Maps a huge page of its own.
#[verb]
fn maps_huge(w: SimWorld) -> i32 {
    refusal_of(w.os().mmap_anon(2 << 20, Prot::READ_WRITE, MapFlags::PRIVATE.huge_shift(21)))
}
/// Makes a memory file of huge pages.
#[verb]
fn makes_huge(w: SimWorld) -> i32 {
    refusal_of(w.os().memfd_create(c"pool", MemfdFlags::CLOEXEC.huge_shift(21)))
}
/// Makes a region of huge pages.
#[verb]
fn shares_huge(w: SimWorld) -> i32 {
    refusal_of(w.shm().create("ring", 2 << 20, PageSize::Huge2M))
}

/// A real child reads the test's huge-page pools and cannot take from them, so a call that would
/// is refused; an empty pool answers it as it answers the test.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_real_child_that_would_take_a_declared_pool_s_pages_is_refused() {
    let pool_of = |pages: u32| world_from(&format!("host: {{ numa: [ {{ hugepages: {{ 2MiB: {{ nr: {pages} }} }} }} ] }}"), "huge-child").expect("a world");
    let takers: [fn(&SimWorld) -> Child; 3] = [|w| w.child("taker").spawn(maps_huge), |w| w.child("taker").spawn(makes_huge), |w| w.child("taker").spawn(shares_huge)];
    for spawn in takers {
        let ChildOutcome::Panicked(said) = spawn(&pool_of(4)).wait() else {
            panic!("the child took a page")
        };
        expect(&said).contains_substring("huge-page pool");
        expect(&spawn(&pool_of(0)).value().as_i64()).eq(Some(i64::from(libc::ENOMEM)));
    }
}
