//! The world's faults under threads and by a call's arguments: concurrent calls are
//! counted in the order they reach the world, so `times:` and `nth:` hold under threads; a
//! condition no call of an entry can meet is excluded with its reason; a condition that depends
//! on the call's arguments is checked against them; a site's fault fires only on the call its
//! site labels.
use std::{
    cell::Cell,
    io,
    panic::catch_unwind,
    path::Path,
    sync::{Barrier, Mutex},
    thread,
};

use cleantest::prelude::*;
use worldports::{FlockOp, OpenOptions, prelude::*};

use crate::support::caught;

/// The errno of a result, by name, or `ok`.
fn errno<T>(r: io::Result<T>) -> &'static str {
    match r.map_err(|e| e.raw_os_error()) {
        Ok(_) => "ok",
        Err(Some(libc::EIO)) => "EIO",
        Err(Some(libc::EACCES)) => "EACCES",
        Err(Some(libc::EINTR)) => "EINTR",
        Err(Some(libc::EWOULDBLOCK)) => "EWOULDBLOCK",
        Err(_) => "other",
    }
}

/// How many rounds a threaded test runs: enough for the scheduler to interleave the calls, and
/// fewer under Miri, whose threads are slow.
const ROUNDS: usize = if cfg!(miri) { 3 } else { 300 };

/// `n` threads, released together, each making one `fs.write` on the world: their answers, sorted.
fn race(yaml: &str, n: usize) -> Vec<&'static str> {
    let s = Scenario::from_yaml(yaml);
    let w = s.world();
    let got = Mutex::new(vec![]);
    let gate = Barrier::new(n);
    thread::scope(|sc| {
        for _ in 0..n {
            sc.spawn(|| {
                let fs = w.fs();
                gate.wait();
                let r = errno(fs.write("/p", "1"));
                got.lock().expect("unpoisoned").push(r);
            });
        }
    });
    s.check("x", &1);
    let mut got = got.into_inner().expect("unpoisoned");
    got.sort_unstable();
    got
}

/// Eight threads each write once under `times: 1`; exactly one call fails, in every
/// round.
#[test]
fn times_one_fails_exactly_one_of_eight_concurrent_calls() {
    for round in 0..ROUNDS {
        let got = race("world:\n  fs: { files: { /p: x } }\n  faults:\n    fs.write: { fail: EIO, times: 1 }\nchecks: { x: 1 }", 8);
        let failed = got.iter().filter(|e| **e == "EIO").count();
        assert_eq!(failed, 1, "round {round}: `times: 1` failed {failed} of 8 concurrent calls: {got:?}");
    }
}

/// Two `nth:` faults on one point, four threads each writing once: the second call
/// in the world's order fails with EIO and the third with EACCES, so both fire in every round,
/// and the world's end finds no fault that never fired.
#[test]
fn two_nth_faults_on_one_point_both_fire_under_threads() {
    for round in 0..ROUNDS {
        let r = catch_unwind(|| {
            race(
                "world:\n  fs: { files: { /p: x } }\n  faults:\n    fs.write: [ { fail: EIO, nth: 2 }, { fail: EACCES, nth: 3 } ]\nchecks: { x: 1 }",
                4,
            )
        });
        match r {
            Ok(got) => assert_eq!(got, ["EACCES", "EIO", "ok", "ok"], "round {round}"),
            Err(e) => panic!("round {round}: {:?}", e.downcast_ref::<String>()),
        }
    }
}

/// A condition no call of the entry can meet is excluded, with its reason: the world's
/// files are regular files, which never block, so `EAGAIN` on a file's read or write is refused;
/// the world's `ofd_lock` is `F_OFD_SETLK`, which never waits, so `EINTR/1` is excluded and the
/// `EINTR` it can meet (a signal before the lock is checked) is the one armed.
#[test]
fn a_condition_no_call_can_meet_is_excluded_with_its_reason() {
    let m = caught(|| drop(Scenario::from_yaml("world: { faults: { fs.file.read: { fail: EAGAIN } } }\nchecks: { x: 1 }")));
    expect(&m).contains_substring("world.faults.fs.file.read.fail: EAGAIN has no condition file.read returns to a correct program: EAGAIN/1 (");
    expect(&m).contains_substring("is excluded (a regular file never blocks, and the world's files are regular files)");
    let m = caught(|| drop(Scenario::from_yaml("world: { faults: { fs.file.write: { fail: EWOULDBLOCK } } }\nchecks: { x: 1 }")));
    expect(&m).contains_substring("world.faults.fs.file.write.fail: EWOULDBLOCK has no condition file.write returns to a correct program");
    let s = Scenario::from_yaml("world:\n  fs: { files: { /p: x } }\n  faults: { fs.ofd_lock: { fail: EINTR, optional: true } }\nchecks: { x: 1 }");
    s.check("x", &1);
}

/// `flock`'s `EWOULDBLOCK` is returned only to a call with `LOCK_NB`, and its `EINTR`
/// only to one that waits: each fault fires on the calls whose arguments meet its condition and
/// counts no other; a fault no call met says why at the world's end.
#[test]
fn a_flock_fault_fires_only_on_calls_whose_flags_meet_its_condition() {
    let s = Scenario::from_yaml("world:\n  fs: { files: { /p: x } }\n  faults:\n    fs.flock: [ { fail: EWOULDBLOCK, nth: 1 }, { fail: EINTR, nth: 1 } ]\nchecks: { got: [EINTR, EWOULDBLOCK, ok] }");
    let w = s.world();
    let f = w.fs().open("/p", OpenOptions::new().read(true)).expect("open");
    let got = vec![
        errno(w.fs().flock(&f, FlockOp::EXCLUSIVE)),
        errno(w.fs().flock(&f, FlockOp::EXCLUSIVE | FlockOp::NONBLOCK)),
        errno(w.fs().flock(&f, FlockOp::UNLOCK)),
    ];
    s.check("got", &got);
    drop(f);

    let s = Scenario::from_yaml("world:\n  fs: { files: { /p: x } }\n  faults: { fs.flock: { fail: EWOULDBLOCK } }\nchecks: { got: ok }");
    let w = s.world();
    let f = w.fs().open("/p", OpenOptions::new().read(true)).expect("open");
    s.check("got", &errno(w.fs().flock(&f, FlockOp::EXCLUSIVE)));
    drop(f);
    let m = caught(move || {
        drop(w);
        drop(s);
    });
    expect(&m).contains_substring(
        "world.faults.fs.flock: the fault never fired: EWOULDBLOCK is returned only to a call with `FlockOp::NONBLOCK` (LOCK_NB), and the 1 call(s) of `fs.flock` it would match had none",
    );
}

/// A library that labels its writes.
mod desk {
    use worldports::sites;

    sites! { till.put: fs.write }
    pub use self::sites::*;
}

/// A path whose `as_ref` makes another world call, as a caller's `AsRef<Path>` impl run inside
/// the labelled call might.
struct Sneaky<'a>(&'a dyn Fn());

impl AsRef<Path> for Sneaky<'_> {
    fn as_ref(&self) -> &Path {
        (self.0)();
        Path::new("/p")
    }
}

/// A site's fault fires only on the call its table labels: a world call of another
/// entry made while the labelled call runs is not the site's call, and takes no fault.
#[test]
#[cfg_attr(miri, ignore = "names a site")]
fn a_sites_fault_fires_only_on_the_call_its_site_labels() {
    let s = Scenario::from_yaml("world:\n  fs: { files: { /p: x, /q: y } }\n  faults: { till.put: { fail: EIO } }\nchecks: { inner: ok, outer: EIO }");
    let w = s.world();
    let inner = Cell::new("unread");
    let read = || inner.set(errno(w.fs().read_to_string("/q")));
    let outer = errno(w.at(desk::PUT).write(Sneaky(&read), "1"));
    s.check("inner", &inner.get());
    s.check("outer", &outer);
}
