//! A constructor that starts a thread before `cleantest`'s leaves no process of one thread to fork
//! the server from: the server stays off, saying why, and an isolated test is re-executed instead.
//!
//! The constructor here starts its thread only in a run with [`EARLY_VAR`] set, which only this
//! module's outer case makes.

use std::{
    env,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use cleantest::{SimWorld, isolated_test};

use super::second_run;

/// The variable that asks the constructor below for its thread.
const EARLY_VAR: &str = "CLEANTEST_EARLY_THREAD";

/// The early thread, until a test stops it.
static EARLY: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
/// Set to end the early thread.
static STOP: AtomicBool = AtomicBool::new(false);

/// Starts a parked thread when [`EARLY_VAR`] is set; std's runtime is not up yet, but spawning a
/// thread needs nothing of it.
extern "C" fn start_an_early_thread(_: libc::c_int, _: *const *const u8, _: *const *const u8) {
    if env::var_os(EARLY_VAR).is_some()
        && let Ok(t) = thread::Builder::new().name("early-quoter".into()).spawn(|| {
            while !STOP.load(Ordering::Acquire) {
                thread::park();
            }
        })
    {
        *EARLY.lock().unwrap_or_else(PoisonError::into_inner) = Some(t);
    }
}

/// Ends the early thread and waits for it, so this process has only libtest's threads.
fn stop_the_early_thread() {
    STOP.store(true, Ordering::Release);
    let early = EARLY.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(t) = early {
        t.thread().unpark();
        t.join().expect("the early thread");
    }
}

// The `.init_array` entry: a function of the signature the loader calls its entries with, which
// touches no state a later constructor relies on. Its priority puts it before every constructor
// without one, `cleantest`'s among them.
#[cfg(not(miri))]
#[used]
#[unsafe(link_section = ".init_array.00200")]
static EARLY_THREAD: extern "C" fn(libc::c_int, *const *const u8, *const *const u8) = start_an_early_thread;

/// Passes only re-executed: a worker of the server has no `CLEANTEST_ISOLATED_TEST`.
#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn runs_re_executed() {
    assert!(env::var_os("CLEANTEST_ISOLATED_TEST").is_some(), "the test ran in a fork server's worker");
    println!("re-executed and passed");
}

/// With a thread started before `main`, the isolated test still runs and passes, re-executed, and
/// the capture says why the server is off.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_thread_started_before_main_turns_the_server_off_and_the_test_is_re_executed() {
    let run = second_run(
        "runs_re_executed",
        &["isolated::early_thread::runs_re_executed", "--exact", "--ignored", "--nocapture"],
        &[(EARLY_VAR, "1".as_ref())],
        Duration::from_secs(60),
    );
    assert!(run.status.success(), "{}\n{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("re-executed and passed"), "{}", run.stdout);
    assert!(
        run.stdout
            .contains("re-executed, since there is no fork server: 2 threads ran before `main` (a constructor started one)"),
        "{}",
        run.stdout
    );
}

/// Re-executed, with only libtest's main thread beside its own once the early thread is stopped:
/// `fork_with` holds there, since the main thread is parked by libtest.
#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn forks_re_executed() {
    assert!(env::var_os("CLEANTEST_ISOLATED_TEST").is_some(), "the test ran in a fork server's worker");
    stop_the_early_thread();
    let w = SimWorld::new();
    let c = w.fork_with(|_| 4800);
    assert_eq!(c.value().as_i64(), Some(4800));
    println!("re-executed and forked");
}

/// On the re-exec path the body runs on libtest's test thread beside its waiting main thread:
/// `fork_with`'s rule allows that thread, so the fork goes ahead.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_re_executed_test_forks_beside_libtest_s_main_thread() {
    let run = second_run(
        "forks_re_executed",
        &["isolated::early_thread::forks_re_executed", "--exact", "--ignored", "--nocapture"],
        &[(EARLY_VAR, "1".as_ref())],
        Duration::from_secs(60),
    );
    assert!(run.status.success() && run.stdout.contains("re-executed and forked"), "{}\n{}", run.stdout, run.stderr);
}
