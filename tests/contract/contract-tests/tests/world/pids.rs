//! The world's PID map across its processes: each participant reports its own model
//! PID, names another's through the map, finds a dead one's gone, and `machine().reuse_pid` gives
//! a dead participant's PID to the next one started.

use std::{
    fs,
    os::{
        fd::{AsFd, AsRawFd},
        unix::fs::MetadataExt,
    },
    thread,
};

use cleantest_contract::{SimWorld, isolated_test, verb};
use worldports::{Fs as _, Os, Pid, World as _, WorldExt as _};

use crate::support::{caught, expect};

mod ready {
    worldports::sites! { pids.ready: point }
    pub use self::sites::*;
}

/// Reports its PID, after a point a test parks it at.
#[verb]
fn reporter(w: SimWorld) -> i32 {
    w.at(ready::READY).reach();
    w.os().getpid().as_raw()
}

/// Opens a pidfd on the PID the test wrote at `/target`, and reports the errno, or 0.
#[verb]
fn opener(w: SimWorld) -> i32 {
    let target: i32 = w.fs().read_to_string("/target").expect("the target").parse().expect("a PID");
    match w.os().pidfd_open(Pid::from_raw(target).expect("a PID")) {
        Ok(_) => 0,
        Err(e) => e.raw_os_error().unwrap_or(-1),
    }
}

/// The inode of a pidfd: the process it names, one per life.
fn ino(fd: &impl AsFd) -> u64 {
    fs::metadata(format!("/proc/self/fd/{}", fd.as_fd().as_raw_fd())).expect("the pidfd").ino()
}

/// A child's PID is its own, not the test process's, and its handle reports the PID its
/// `getpid()` does; a forked child's too (forked first: a spawn starts the world's thread, beside
/// which a fork is refused).
#[isolated_test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn each_participant_reports_its_own_pid() {
    let w = SimWorld::new();
    let forked = w.fork_with(|cw| cw.os().getpid().as_raw());
    expect(&forked.value().as_i64()).eq(Some(i64::from(forked.pid().as_raw())));
    let a = w.child("a").spawn(reporter);
    let b = w.child("b").spawn(reporter);
    let (pa, pb) = (a.value().as_i64(), b.value().as_i64());
    expect(&pa).eq(Some(i64::from(a.pid().as_raw())));
    expect(&pb).eq(Some(i64::from(b.pid().as_raw())));
    expect(&(pa != pb && pa != Some(i64::from(w.os().getpid().as_raw())))).eq(true);
}

/// A child names a sibling through the world's map: found while it runs, `ESRCH` once it died.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_child_names_a_sibling_while_it_lives_and_not_after() {
    let w = SimWorld::new();
    let target = w.child("target").park_at(ready::READY).spawn(reporter);
    w.fs().write("/target", target.pid().as_raw().to_string()).expect("the target");
    expect(&w.child("while").spawn(opener).value().as_i64()).eq(Some(0));
    target.kill();
    target.wait();
    expect(&w.child("after").spawn(opener).value().as_i64()).eq(Some(i64::from(libc::ESRCH)));
}

/// `reuse_pid` gives a dead participant's PID to the next one started: the test opens a new
/// process through it, a new pidfs inode; until then the PID names nothing.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_reused_pid_names_the_next_participant() {
    let w = SimWorld::new();
    let creator = w.child("creator").park_at(ready::READY).spawn(reporter);
    let pid = creator.pid();
    let first = ino(&w.os().pidfd_open(pid).expect("the creator lives"));
    creator.kill();
    creator.wait();
    expect(&w.os().pidfd_open(pid).map(drop).map_err(|e| e.raw_os_error())).eq(Err(Some(libc::ESRCH)));
    w.machine().reuse_pid("creator");
    let retry = w.child("retry").park_at(ready::READY).spawn(reporter);
    expect(&retry.pid()).eq(pid);
    let second = ino(&w.os().pidfd_open(pid).expect("the retry lives"));
    expect(&(first != second)).eq(true);
    retry.release();
    expect(&retry.value().as_i64()).eq(Some(i64::from(pid.as_raw())));
}

/// A thread of the test process asking its TID between `reuse_pid` and the next start takes
/// neither the reused PID nor any participant's: the next participant still gets the reused PID.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_threads_tid_never_takes_a_reused_pid() {
    let w = SimWorld::new();
    let creator = w.child("creator").spawn(reporter);
    let pid = creator.pid();
    creator.wait();
    w.machine().reuse_pid("creator");
    let tid = thread::scope(|s| s.spawn(|| w.os().gettid()).join().expect("the thread"));
    expect(&(tid.as_raw() != pid.as_raw())).eq(true);
    let retry = w.child("retry").spawn(reporter);
    expect(&retry.pid()).eq(pid);
    expect(&retry.value().as_i64()).eq(Some(i64::from(pid.as_raw())));
}

/// `reuse_pid` refuses a participant still running, and a name the world never started.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn reuse_pid_refuses_a_running_participant_and_an_unknown_name() {
    let w = SimWorld::new();
    let running = w.child("running").park_at(ready::READY).spawn(reporter);
    expect(&caught(|| w.machine().reuse_pid("running"))).contains_substring("`running` (PID");
    expect(&caught(|| w.machine().reuse_pid("ghost"))).contains_substring("this world started no participant named `ghost`; it started: running");
    running.release();
    running.wait();
}
