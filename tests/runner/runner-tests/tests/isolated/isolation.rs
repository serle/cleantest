//! The guarantee: an isolated test forks freely while sibling tests hammer the process it was
//! started from (stdout, `OnceLock`s, thread starts), under parallel `cargo test`, one test at a
//! time, and nextest.
//!
//! `forks_two_hundred_times` and the eight busy siblings run together in a second run of this
//! binary (`second_run`), watched for a hang. Under parallel `cargo test` a fork in the test
//! process itself would be refused (or, without the refusal, could hang on a lock a sibling held);
//! the worker is a copy of a process that never had a sibling.

use std::{
    env, fs,
    io::{self, Write as _},
    path::Path,
    process,
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};

use cleantest::{SimWorld, isolated_test};

use super::second_run;

/// The variable naming the file the forking test creates when it is done: set by the run that
/// puts the siblings beside it, so they hammer until then; unset, each hammers in a short burst.
const DONE_VAR: &str = "CLEANTEST_ISOLATION_DONE";

/// Whether the siblings should stop: the forking test is done, or their time is up.
fn done(until: Instant) -> bool {
    Instant::now() >= until || env::var_os(DONE_VAR).is_some_and(|p| Path::new(&p).exists())
}

/// A sibling: prints, initialises fresh `OnceLock`s slowly (holding their init), and starts and
/// joins threads, until the forking test is done (at most 60 s) or, alone, for a short burst.
fn hammer(n: u32) {
    let until = Instant::now() + if env::var_os(DONE_VAR).is_some() { Duration::from_secs(60) } else { Duration::from_millis(100) };
    let mut i = 0_u64;
    while !done(until) {
        let cell = OnceLock::new();
        let _ = cell.get_or_init(|| {
            thread::sleep(Duration::from_micros(50));
            i
        });
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "sibling {n} line {i}");
        drop(out);
        thread::spawn(move || i).join().expect("a short thread");
        i += 1;
    }
}

#[test]
fn busy_0() {
    hammer(0);
}
#[test]
fn busy_1() {
    hammer(1);
}
#[test]
fn busy_2() {
    hammer(2);
}
#[test]
fn busy_3() {
    hammer(3);
}
#[test]
fn busy_4() {
    hammer(4);
}
#[test]
fn busy_5() {
    hammer(5);
}
#[test]
fn busy_6() {
    hammer(6);
}
#[test]
fn busy_7() {
    hammer(7);
}

/// Forks 200 children, each of which allocates, prints and starts a thread.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks")]
fn forks_two_hundred_times() {
    let w = SimWorld::new();
    for i in 0..200 {
        let c = w.fork_with(move |_cw| {
            let quotes: Vec<String> = (0..64).map(|k| format!("SPX {}", 4800 + k)).collect();
            println!("child {i}: {} quotes", quotes.len());
            let t = thread::spawn(move || quotes.len());
            i32::try_from(t.join().expect("the child's thread")).expect("64") + i
        });
        assert_eq!(c.value().as_i64(), Some(i64::from(64 + i)), "fork {i}");
    }
    if let Some(p) = env::var_os(DONE_VAR) {
        fs::write(p, "done").expect("the done file");
    }
}

/// The forking test and its siblings in a second run with a thread for each of them (with fewer, as
/// on a machine of four processors, the siblings would hold every thread and wait for a fork that
/// never starts), the siblings hammering until the forks are done; then one test at a time. Each run ends, every test
/// passing.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn forks_beside_busy_siblings_never_hang_whatever_the_threads() {
    let done = env::temp_dir().join(format!("cleantest-isolation-{}-{:?}", process::id(), thread::current().id()));
    let _ = fs::remove_file(&done);
    let parallel = second_run(
        "isolation, parallel",
        &["isolated::isolation::", "--skip", "never_hang", "--test-threads=9"],
        &[(DONE_VAR, done.as_os_str())],
        Duration::from_secs(120),
    );
    let _ = fs::remove_file(&done);
    assert!(
        parallel.status.success() && parallel.stdout.contains("test result: ok. 9 passed"),
        "{}\n{}",
        parallel.stdout,
        parallel.stderr
    );
    let alone = second_run(
        "isolation, one at a time",
        &["isolated::isolation::", "--skip", "never_hang", "--test-threads=1"],
        &[],
        Duration::from_secs(120),
    );
    assert!(alone.status.success() && alone.stdout.contains("test result: ok. 9 passed"), "{}\n{}", alone.stdout, alone.stderr);
}
