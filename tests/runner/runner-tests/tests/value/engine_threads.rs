//! A check made off the test's thread names the test when it can be known (nextest
//! runs one test per process, named on its command line) and says honestly when it cannot
//! (libtest, several tests in one process): never another thread's name as a test's.

use std::{env, thread};

use cleantest::expect;

use crate::support::caught;

fn header_and_reproduce(r: &str, test: &str, thread: &str) {
    let first = r.lines().next().unwrap_or_default();
    let last = r.lines().last().unwrap_or_default();
    if env::var_os("NEXTEST").is_some() {
        assert!(first.starts_with(&format!("---- {test} (tests/runner/runner-tests/tests/value/engine_threads.rs:")), "{r}");
        assert!(last.ends_with(&format!("& test(={test})'")), "{r}");
    } else {
        assert!(
            first.starts_with(&format!(
                "---- unknown test: checked on thread `{thread}`, not the test's own (tests/runner/runner-tests/tests/value/engine_threads.rs:"
            )),
            "{r}"
        );
        assert_eq!(
            last, "reproduce: cargo test -p runner-tests --test runner (every test of the binary: the check ran off the test's thread, so its name is not known)",
            "{r}"
        );
    }
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn a_check_on_a_scoped_thread() {
    let r = thread::scope(|sc| {
        sc.spawn(|| {
            caught(|| {
                expect(&1).eq(2);
            })
        })
        .join()
        .expect("joins")
    });
    header_and_reproduce(&r, "value::engine_threads::a_check_on_a_scoped_thread", "<unnamed>");
    // On the test's own thread, the name is known under both runners.
    let own = caught(|| {
        expect(&1).eq(2);
    });
    assert!(
        own.starts_with("---- value::engine_threads::a_check_on_a_scoped_thread (tests/runner/runner-tests/tests/value/engine_threads.rs:"),
        "{own}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
async fn a_check_on_a_tokio_worker() {
    let r = tokio::spawn(async {
        caught(|| {
            expect(&1).eq(2);
        })
    })
    .await
    .expect("joins");
    // tokio names its workers `tokio-rt-worker` (1.4x); the header quotes whatever the thread is called.
    let worker = tokio::spawn(async { thread::current().name().unwrap_or("<unnamed>").to_owned() }).await.expect("joins");
    header_and_reproduce(&r, "value::engine_threads::a_check_on_a_tokio_worker", &worker);
}
