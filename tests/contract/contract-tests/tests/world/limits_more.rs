//! The less obvious ways to reach a limit of a child's world, each refused where the test first
//! reaches it, never by a hang or a late "never fired"; and the uses beside them that must stay
//! allowed.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::atomic::AtomicU32,
    thread,
    time::{Duration, Instant},
};

use cleantest_contract::{Child, ChildOutcome, ChildState, SimWorld, isolated_test, verb};
use worldports::{Event, Interest, MapFlags, Mapping as _, Os, Prot, Rlimit, RlimitResource, SchedPolicy, Token, WaitEnd, World as _, prelude::*};
use worldports_host::Host;

use crate::support::{caught, expect, world_from};

/// Waits up to `secs` of real time for `child` to end; kills it when it has not, so a hang fails
/// the case instead of the run.
fn ended_within(child: &Child, secs: u64) -> ChildOutcome {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(secs) && matches!(child.state(), ChildState::Running) {
        thread::sleep(Duration::from_millis(20));
    }
    if matches!(child.state(), ChildState::Running) {
        child.kill();
        panic!("the child hung (killed after {secs} s of real time): {:?}", child.wait());
    }
    child.wait()
}

/// Expects `outcome` to be a panic whose message holds each of `says`.
fn panicked_with(outcome: &ChildOutcome, says: &[&str]) {
    match outcome {
        ChildOutcome::Panicked(m) => {
            for s in says {
                expect(&m.as_str()).contains_substring(s);
            }
        }
        other => panic!("not refused: {other:?}"),
    }
}

/// A child's `poll` with only a deadline, one second past its time on its own clock.
#[verb]
fn poll_sleeper(w: SimWorld) -> u32 {
    let deadline = w.clock().now() + Duration::from_secs(1);
    let _ = w.os().poll_by(&mut [], deadline);
    0
}

/// A deadline-only `poll` in a spawned child can never end, and is refused.
///
/// Doors: `os.poll`.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_childs_poll_past_its_time_is_refused_not_hung() {
    let w = SimWorld::new();
    let child = w.child("poll_sleeper").spawn(poll_sleeper);
    panicked_with(&ended_within(&child, 10), &["os.poll_by: ", "the test advances, then starts the child"]);
}

/// A deadline-only futex wait on a private word in a forked child, which no other
/// thread runs to wake, is refused.
///
/// Doors: `os.futex_wait_by`.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_forked_childs_timed_futex_wait_past_its_time_is_refused_not_hung() {
    let w = SimWorld::new();
    let child = w.fork_with(|cw| {
        let word = AtomicU32::new(0);
        let deadline = cw.clock().now() + Duration::from_secs(1);
        let _ = cw.os().futex_wait_by(&word, 0, deadline);
        0
    });
    panicked_with(&ended_within(&child, 10), &["os.futex_wait_by: ", "the test advances, then starts the child"]);
}

/// A child that dies before it does what its parent waits for ends the wait with the child's
/// reason, whichever wait it is: a test never hangs on a dead child.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_wait_for_a_child_that_died_ends_with_the_childs_reason() {
    let w = SimWorld::new();
    w.fs().create_dir_all("/run").expect("a directory");
    let later = w.clock().now() + Duration::from_secs(1);
    let dies = || w.fork_with(|_cw| panic!("no quote for SPX"));
    let reason = "panicked: no quote for SPX";

    let listener = w.net().unix_seqpacket_listen(Path::new("/run/quotes.sock"), 1, &[]).expect("a socket");
    let child = dies();
    let said = caught(|| drop(w.net().unix_seqpacket_accept_by(&listener, later)));
    expect(&said.contains(reason)).eq(true);
    drop(child);

    let child = dies();
    let said = caught(|| _ = w.os().futex_wait_by(&AtomicU32::new(0), 0, later));
    expect(&said.contains(reason)).eq(true);
    drop(child);

    let poller = w.os().poller_create().expect("a poller");
    w.os().poller_add(&poller, &listener, Interest::READABLE, Token(1)).expect("added");
    let _child = dies();
    let said = caught(|| drop(w.os().poller_wait_by(&poller, &mut [Event::default()], later)));
    expect(&said.contains(reason)).eq(true);
}

/// A spawned child's timed `futex_wait` on a word on its stack, one second past its time on its
/// own clock, beside the harness's threads only.
#[verb]
fn futex_sleeper(w: SimWorld) -> u32 {
    let word = AtomicU32::new(0);
    let deadline = w.clock().now() + Duration::from_secs(1);
    let _ = w.os().futex_wait_by(&word, 0, deadline);
    0
}

/// The same wait in a spawned child. It runs the harness's threads beside its verb,
/// none of which wakes the verb's word, so the wait can never end, and is refused.
///
/// Doors: `os.futex_wait_by`.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_spawned_childs_timed_futex_wait_past_its_time_is_refused_not_hung() {
    let w = SimWorld::new();
    let child = w.child("futex_sleeper").spawn(futex_sleeper);
    panicked_with(&ended_within(&child, 10), &["os.futex_wait_by: ", "the test advances, then starts the child"]);
}

/// The same wait, with a thread the verb started that wakes the word: not refused, and woken.
#[verb]
fn futex_woken(w: SimWorld) -> u32 {
    let word = AtomicU32::new(0);
    let deadline = w.clock().now() + Duration::from_secs(1);
    let r = thread::scope(|s| {
        s.spawn(|| {
            while Host.os().futex_wake(&word, 1) == 0 {
                thread::sleep(Duration::from_millis(1));
            }
        });
        w.os().futex_wait_by(&word, 0, deadline)
    });
    u32::from(r == Some(WaitEnd::Woken))
}

/// A thread the child started may wake the word, so the wait is not refused.
///
/// Doors: `os.futex_wait_by`.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_wait_a_childs_own_thread_wakes_is_not_refused() {
    let w = SimWorld::new();
    let child = w.child("futex_woken").spawn(futex_woken);
    let ChildOutcome::Exited(v) = ended_within(&child, 10) else {
        panic!("the child did not exit with a value")
    };
    expect(&v.as_i64()).eq(Some(1));
}

/// A crash gives the machine a new boot id and resets its knobs and pools, which a
/// child on Linux sees; a child's world starts from the default machine, so a fork after a crash
/// is refused.
///
/// Doors: `fs.read_to_string`.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_crash_before_a_fork_is_refused() {
    let w = SimWorld::new();
    w.machine().crash();
    let m = caught(|| drop(w.fork_with(|_cw| 0)));
    expect(&m).contains_substring("fork_with: this process changed state a child inherits or sees on Linux with `w.machine().crash()`");
    expect(&m).contains_substring("start the child before the change");
}

/// Writes a file through the child's world; 0 when it succeeded.
#[verb]
fn writer(w: SimWorld) -> u32 {
    match w.fs().write("/dev/shm/cleantest-limits", b"x") {
        Ok(()) => 0,
        Err(e) => 100 + e.raw_os_error().unwrap_or(99).cast_unsigned(),
    }
}

/// An un-narrowed `fail:`, even an optional one, that a child's call would match
/// is refused at that call, not left to pass unfaulted or to fail at the world's end.
///
/// Doors: `fs.write`.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_fail_only_a_childs_call_matches_is_refused_before_the_end() {
    let w = world_from("faults: { fs.write: { fail: EIO, optional: true } }", "r3").expect("a world");
    let child = w.child("writer").spawn(writer);
    panicked_with(
        &child.wait(),
        &[
            "world.faults.fs.write: this child's `fs.write` call would match the test's fault",
            "fault a call the test process makes",
        ],
    );
    let unfaulted = SimWorld::new();
    expect(&unfaulted.child("writer").spawn(writer).value().as_i64()).eq(Some(0));
}

/// A scheduling policy set through the world before a fork, which Linux's child
/// inherits, refuses the fork.
///
/// Doors: `os.sched_setscheduler`.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_policy_set_before_a_fork_is_refused() {
    let host = SimWorld::new();
    Host.os().sched_setscheduler(None, SchedPolicy::Batch, 0).expect("host setscheduler");
    let on_host = host.fork_with(|_cw| i32::from(Host.os().sched_getscheduler(None).ok() == Some(SchedPolicy::Batch)));
    expect(&on_host.value().as_i64()).eq(Some(1));
    Host.os().sched_setscheduler(None, SchedPolicy::Other, 0).expect("host back to other");
    let w = SimWorld::new();
    w.os().sched_setscheduler(None, SchedPolicy::Batch, 0).expect("sim setscheduler");
    let m = caught(|| drop(w.fork_with(|_cw| 0)));
    expect(&m).contains_substring("fork_with: this process changed state a child inherits or sees on Linux with `os.sched_setscheduler`");
    expect(&m).contains_substring("start the child before the change");
}

/// Allowed: a world declaring only a 2 MiB pool forks, and a private huge page
/// copies on write across the fork.
///
/// Doors: `os.mmap_anon`.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_pools_only_world_forks_and_a_private_huge_page_copies_on_write() {
    let w = world_from("host: { numa: [ { hugepages: { 2MiB: { nr: 4 } } } ] }", "r5").expect("a world");
    let m = w.os().mmap_anon(2 << 20, Prot::READ_WRITE, MapFlags::PRIVATE.huge_shift(21)).expect("mmap_anon 2MiB");
    let p = m.as_ptr();
    // SAFETY: one writable huge page, reached only through `p`.
    unsafe { p.write(1) };
    let child = w.fork_with(move |_cw| {
        // SAFETY: the child's copy of the page.
        unsafe { p.write(9) };
        // SAFETY: as above.
        i32::from(unsafe { p.read() })
    });
    expect(&child.value().as_i64()).eq(Some(9));
    // SAFETY: as above.
    expect(&unsafe { p.read() }).eq(1);
}

/// Allowed: forks and spawns refused for the declared machine leak no slot.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn refusals_do_not_leak_slots() {
    let w = world_from("host: { thp: { enabled: never } }", "r6").expect("a world");
    for _ in 0..70 {
        let _ = caught(|| drop(w.fork_with(|_w| 0)));
        let _ = caught(|| drop(w.child("idle").spawn(poll_sleeper)));
    }
    let pools = SimWorld::new();
    expect(&pools.fork_with(|_w| 3).value().as_i64()).eq(Some(3));
}

/// 63 forked children that ended but whose handles were never polled hold every
/// slot; the next fork names limit 5, counting each once it has died (they die at once, so the
/// case retries while the last are still exiting).
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn ended_but_unpolled_children_name_limit_5() {
    let w = SimWorld::new();
    let kids: Vec<_> = (0..63).map(|_| w.fork_with(|_w| 0)).collect();
    let start = Instant::now();
    let m = loop {
        let m = caught(|| drop(w.fork_with(|_w| 0)));
        if m.contains("63 of them") || start.elapsed() > Duration::from_secs(10) {
            break m;
        }
        thread::sleep(Duration::from_millis(50));
    };
    drop(kids);
    expect(&m.as_str()).contains_substring("63 of them by children that have ended");
    expect(&m.as_str()).contains_substring("drop the ended children's handles");
}

/// Returns the child's soft `RLIMIT_NOFILE`, capped to `u32`.
#[verb]
fn nofile(w: SimWorld) -> u32 {
    let l = w.os().getrlimit(RlimitResource::Nofile).expect("getrlimit");
    u32::try_from(l.soft.unwrap_or(u64::MAX).min(u64::from(u32::MAX))).unwrap_or(u32::MAX)
}

/// An rlimit set through the world, which a spawned child (fork and
/// exec) inherits on Linux, refuses the spawn.
///
/// Doors: `os.setrlimit`.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn an_rlimit_set_before_a_spawn_is_refused() {
    let w = SimWorld::new();
    let n = w.os().getrlimit(RlimitResource::Nofile).expect("getrlimit");
    let lower = Rlimit {
        soft: n.soft.map(|s| s.min(512)),
        hard: n.hard,
    };
    w.os().setrlimit(RlimitResource::Nofile, lower).expect("setrlimit");
    let r = catch_unwind(AssertUnwindSafe(|| w.child("nofile").spawn(nofile).value().as_i64()));
    let m = r.err().and_then(|p| p.downcast_ref::<String>().cloned()).unwrap_or_default();
    expect(&m.as_str()).contains_substring("w.child(..).spawn: this process changed state a child inherits or sees on Linux with `os.setrlimit`");
}
