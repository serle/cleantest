//! CPU affinity is a thread's own: each call, `sched_getcpu` and the files of `/proc` answer for the
//! thread asked of, and what a thread starts begins with its own.

use cleantest_contract::{
    ChildOutcome, SimWorld,
    scheduled::{RunEnded, RunSettings},
    verb,
};
use worldports::{CpuSet, Pid, Timestamp, prelude::*};

fn cpus(w: &SimWorld, thread: Option<Pid>) -> Vec<u32> {
    w.os().sched_getaffinity(thread).expect("sched_getaffinity").cpus().to_vec()
}

fn pin(w: &SimWorld, thread: Option<Pid>, cpu: u32) {
    w.os().sched_setaffinity(thread, &CpuSet::of([cpu])).expect("sched_setaffinity");
}

/// What a thread started on `w` as `name` returns.
fn on_a_thread<R: Send + 'static>(w: &SimWorld, name: &str, f: impl FnOnce(SimWorld) -> R + Send + 'static) -> R {
    let theirs = w.clone();
    let mut thread = w.threads().spawn(name, move || f(theirs)).expect("a thread");
    w.threads().join_by(&mut thread, Timestamp::MAX).expect("joined").expect("ended").expect("no panic")
}

/// The CPUs the status file at `path` allows.
fn shown(w: &SimWorld, path: &str) -> String {
    let status = w.fs().read_to_string(path).expect("a status file");
    status.lines().find_map(|l| l.strip_prefix("Cpus_allowed_list:\t")).expect("the line").to_owned()
}

fn each_thread_has_its_own(w: &SimWorld) {
    pin(w, None, 1);
    let (inherited, tid, ran_on, own_file) = on_a_thread(w, "other", |w| {
        let inherited = cpus(&w, None);
        pin(&w, None, 3);
        (inherited, w.os().gettid(), w.os().sched_getcpu().expect("getcpu"), shown(&w, "/proc/thread-self/status"))
    });
    assert_eq!((inherited, ran_on, own_file.as_str()), (vec![1], 3, "3"));
    assert_eq!((cpus(w, None), w.os().sched_getcpu().expect("getcpu")), (vec![1], 1));

    let tid = Pid::from_raw(tid.as_raw()).expect("a TID is positive");
    assert_eq!(cpus(w, Some(tid)), [3]);
    pin(w, Some(tid), 2);
    assert_eq!((cpus(w, Some(tid)), cpus(w, None), cpus(w, Some(w.os().getpid()))), (vec![2], vec![1], vec![1]));
    let nobody = w.os().sched_getaffinity(Pid::from_raw(4_000_000)).expect_err("no such thread");
    assert_eq!(nobody.raw_os_error(), Some(libc::ESRCH));

    assert_eq!(shown(w, "/proc/self/status"), "1");
    assert_eq!(shown(w, &format!("/proc/self/task/{}/status", tid.as_raw())), "2");
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn two_threads_pinned_apart_each_read_their_own_cpu() {
    each_thread_has_its_own(&SimWorld::new());
    let inside = SimWorld::new().run_scheduled(&RunSettings::seeded(1), |w| each_thread_has_its_own(&w));
    assert_eq!(inside.end, RunEnded::Finished, "{:?}", inside.end);
}

#[verb]
fn own_cpus(w: SimWorld) -> Vec<u32> {
    cpus(&w, None)
}

/// A process starts with the affinity of the thread that started it, not of its starter's first.
#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn a_process_starts_with_the_affinity_of_the_thread_that_starts_it() {
    let inside = SimWorld::new().run_scheduled(&RunSettings::seeded(1), |w| {
        pin(&w, None, 1);
        let ended = on_a_thread(&w, "starter", |w| {
            pin(&w, None, 3);
            w.child("reader").spawn(own_cpus).wait()
        });
        let ChildOutcome::Exited(read) = ended else { panic!("{ended:?}") };
        assert_eq!(format!("{read:?}"), "[3]");
    });
    assert_eq!(inside.end, RunEnded::Finished, "{:?}", inside.end);
}

#[test]
#[cfg_attr(miri, ignore = "forks")]
fn a_forked_copy_keeps_the_affinity_of_the_thread_that_forked() {
    let w = SimWorld::new();
    pin(&w, None, 1);
    let status = on_a_thread(&w, "forker", |w| {
        pin(&w, None, 3);
        w.fork_copy(&mut || i32::try_from(w.os().sched_getcpu().unwrap_or(99)).unwrap_or(99))
    });
    assert!(format!("{status:?}").contains('3'), "{status:?}");
}
