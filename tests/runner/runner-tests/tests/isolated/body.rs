//! Where and how an isolated body runs: on a thread named after the test, with libtest's stack,
//! in a worker of the fork server when there is one; and never twice, whatever fails after its
//! worker was forked.

use std::{env, fs, hint::black_box, io::Write as _, os::unix::process::parent_id, process, thread, time::Duration};

use cleantest::{__traits::__private as private, isolated_test};

use super::second_run;

/// The body runs on a thread libtest would have named: the test's own name.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks")]
fn the_body_runs_on_a_thread_named_after_the_test() {
    assert_eq!(thread::current().name(), Some("isolated::body::the_body_runs_on_a_thread_named_after_the_test"));
}

/// A recursion about 4 MiB deep (4.1 MiB for 1024 frames, measured in debug and release builds):
/// within the program's 8 MiB main thread, past libtest's 2 MiB. The frame's address escapes, so
/// every frame keeps its 4 KiB.
fn deep(n: u32) -> u64 {
    let frame = [n.to_le_bytes()[0]; 4096];
    black_box(&frame);
    if n == 0 { 0 } else { deep(n - 1) + u64::from(frame[0]) }
}

/// Turns core files off for this process, so the crashing cases leave nothing on disk.
fn no_core_files() {
    let zero = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: a valid `rlimit` for `RLIMIT_CORE`.
    unsafe { libc::setrlimit(libc::RLIMIT_CORE, &raw const zero) };
}

#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn recurses_four_mib_isolated() {
    no_core_files();
    println!("{}", deep(1024));
}

#[test]
#[ignore = "run by its outer case, in a second run"]
fn recurses_four_mib_plain() {
    no_core_files();
    println!("{}", deep(1024));
}

/// A recursion too deep for a libtest thread fails isolated as it does as a plain test, and the
/// isolated failure names the stack overflow.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_recursion_too_deep_for_libtest_overflows_isolated_too() {
    let two_mib = [("RUST_MIN_STACK", "2097152".as_ref())];
    let plain = second_run(
        "recurses_four_mib_plain",
        &["isolated::body::recurses_four_mib_plain", "--exact", "--ignored"],
        &two_mib,
        Duration::from_secs(60),
    );
    assert!(!plain.status.success(), "the plain test passed:\n{}", plain.stdout);
    let run = second_run(
        "recurses_four_mib_isolated",
        &["isolated::body::recurses_four_mib_isolated", "--exact", "--ignored"],
        &two_mib,
        Duration::from_secs(60),
    );
    let text = format!("{}{}", run.stdout, run.stderr);
    assert!(!run.status.success(), "the isolated test passed:\n{text}");
    assert!(
        text.contains("isolated test `isolated::body::recurses_four_mib_isolated` probably overflowed its stack (SIGSEGV at 0x") && text.contains(", 2 MiB stack): killed by SIGSEGV"),
        "{text}"
    );
}

#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn runs_in_a_worker_of_the_fork_server() {
    assert!(env::var_os("CLEANTEST_ISOLATED_TEST").is_none(), "re-executed, not a worker");
    let parent = parent_id();
    let threads = fs::read_dir(format!("/proc/{parent}/task")).expect("the parent's threads").count();
    assert_eq!(threads, 1, "the parent ({parent}) has {threads} threads: it is the test process, not the fork server");
    println!("a worker of the fork server");
}

/// Under plain libtest an isolated test runs in a worker of the fork server: not re-executed, and
/// not in the test process.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn plain_libtest_runs_an_isolated_test_in_a_worker() {
    let run = second_run(
        "runs_in_a_worker_of_the_fork_server",
        &["isolated::body::runs_in_a_worker_of_the_fork_server", "--exact", "--ignored", "--nocapture"],
        &[],
        Duration::from_secs(60),
    );
    assert!(run.status.success() && run.stdout.contains("a worker of the fork server"), "{}\n{}", run.stdout, run.stderr);
}

/// The variable naming the file each run of the counted body appends to.
const COUNT_VAR: &str = "CLEANTEST_ISOLATED_COUNT";

/// Appends one byte to the file [`COUNT_VAR`] names.
fn counted_body() {
    let path = env::var_os(COUNT_VAR).expect("the count file");
    let mut f = fs::OpenOptions::new().append(true).create(true).open(path).expect("the count file");
    f.write_all(b"x").expect("a byte");
}

/// `#[isolated_test]`'s expansion with the relay failing after the fork: written out, since the
/// attribute has no such key.
#[test]
#[ignore = "run by its outer case, in a second run"]
fn relay_fails_after_the_fork() {
    #[private::linkme::distributed_slice(private::isolated::TESTS)]
    #[linkme(crate = private::linkme)]
    static ENTRY: private::isolated::Entry = private::isolated::entry(private::verb_test_name(concat!(module_path!(), "::relay_fails_after_the_fork")), counted_body);
    private::isolated::run_relay_failing(&ENTRY);
}

/// A failure after the worker was forked fails the test, and the body ran once: it is never
/// re-executed, which would run it twice.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_failure_after_the_fork_fails_the_test_and_the_body_ran_once() {
    let count = env::temp_dir().join(format!("cleantest-isolated-count-{}-{:?}", process::id(), thread::current().id()));
    let _ = fs::remove_file(&count);
    let run = second_run(
        "relay_fails_after_the_fork",
        &["isolated::body::relay_fails_after_the_fork", "--exact", "--ignored"],
        &[(COUNT_VAR, count.as_os_str())],
        Duration::from_secs(60),
    );
    let ran = fs::read_to_string(&count).unwrap_or_default();
    let _ = fs::remove_file(&count);
    let text = format!("{}{}", run.stdout, run.stderr);
    assert!(!run.status.success(), "the test passed:\n{text}");
    assert!(text.contains("could not be run: a failure planted in the relay, after the fork"), "{text}");
    assert_eq!(ran, "x", "the body ran {} times", ran.len());
}

/// `#[isolated_test]`'s expansion with the fork server's reply taken as improper once the worker
/// has run: written out, since the attribute has no such key.
#[test]
#[ignore = "run by its outer case, in a second run"]
fn unanswered_by_the_server() {
    #[private::linkme::distributed_slice(private::isolated::TESTS)]
    #[linkme(crate = private::linkme)]
    static ENTRY: private::isolated::Entry = private::isolated::entry(private::verb_test_name(concat!(module_path!(), "::unanswered_by_the_server")), counted_body);
    private::isolated::run_unanswered(&ENTRY);
}

/// A request the server took and never properly answered fails the test, and the body ran once,
/// in the worker the request forked: it is never re-executed. The client's own reading of a
/// missing or malformed reply is tested against stand-in servers in forktools.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_request_left_unanswered_fails_the_test_and_is_not_run_again() {
    let count = env::temp_dir().join(format!("cleantest-isolated-unanswered-{}-{:?}", process::id(), thread::current().id()));
    let _ = fs::remove_file(&count);
    let run = second_run(
        "unanswered_by_the_server",
        &["isolated::body::unanswered_by_the_server", "--exact", "--ignored"],
        &[(COUNT_VAR, count.as_os_str())],
        Duration::from_secs(60),
    );
    let ran = fs::read_to_string(&count).unwrap_or_default();
    let _ = fs::remove_file(&count);
    let text = format!("{}{}", run.stdout, run.stderr);
    assert!(!run.status.success(), "the test passed:\n{text}");
    assert!(text.contains("gave no proper reply, so a worker may have been forked"), "{text}");
    assert!(!text.contains("re-executed"), "{text}");
    assert_eq!(ran, "x", "the body ran {} times", ran.len());
}
