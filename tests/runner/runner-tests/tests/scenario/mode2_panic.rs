//! A scenario's recorded differences outlive a panic: when the test panics after `s.expect`
//! recorded a difference, the difference is on stderr, as a free chain's is.
use std::{env, process};

use cleantest::Scenario;

#[test]
fn child_a_difference_then_a_panic() {
    if env::var_os("MODE2_CHILD").is_some() {
        let s = Scenario::from_yaml("checks: { limit: 2 }\n");
        s.check("limit", &3);
        panic!("the test's own panic");
    }
}

#[test]
#[cfg_attr(miri, ignore = "spawns a process")]
fn recorded_differences_are_printed_when_the_test_panics() {
    let out = process::Command::new(env::current_exe().expect("the test binary"))
        .args(["--exact", "scenario::mode2_panic::child_a_difference_then_a_panic", "--nocapture", "--test-threads=1"])
        .env("MODE2_CHILD", "1")
        .output()
        .expect("run the child");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("the test's own panic"), "{stderr}");
    assert!(stderr.contains("failed: a value differs from its expectation"), "{stderr}");
}
