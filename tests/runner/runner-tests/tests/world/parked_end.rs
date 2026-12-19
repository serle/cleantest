//! The less obvious cases of the parked scenario end, each a body this binary runs as
//! a child: correct code never aborts (a world moved to a joined thread ends at the thread's
//! end), a forked child never runs its parent's parked end, a failure in one test of a shared
//! libtest process is reported with the rest, and an isolated test settles its parked ends
//! before its outcome, on the fork server's path and the re-exec path alike.
#![cfg(not(miri))]

use std::{
    env,
    os::unix::process::ExitStatusExt,
    process::{Command, Output},
    thread,
    time::Duration,
};

use cleantest::prelude::*;
use worldports::prelude::*;

const PREFIX: &str = "world::parked_end::";

/// Runs this binary with `args` (and `vars` set), as a child.
fn run(args: &[&str], vars: &[(&str, &str)]) -> Output {
    let me = env::current_exe().expect("invariant: a running test binary has a path");
    let mut c = Command::new(me);
    c.args(args).env_remove("NEXTEST");
    for (k, v) in vars {
        c.env(k, v);
    }
    c.output().expect("the test binary runs as a child")
}

/// Runs the ignored body `name` alone.
fn alone(name: &str, vars: &[(&str, &str)]) -> Output {
    run(&[&format!("{PREFIX}{name}"), "--exact", "--ignored", "--nocapture"], vars)
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
#[ignore = "run by correct_code_with_the_one_statement_form_never_aborts"]
fn atkbody_moved_and_joined() {
    let w = Scenario::from_yaml("world: { env: { A: b } }").world();
    expect(&w.env().var("A").is_some()).eq(true);
    thread::spawn(move || {
        let _ = w.env().var("A");
        drop(w);
    })
    .join()
    .expect("the worker joins");
}

/// The world moved to a worker the test joins (`Desk::in_world(w, ..)`'s shape) ends at
/// the test thread's end, with no other handle left: the test passes.
#[test]
fn correct_code_with_the_one_statement_form_never_aborts() {
    let o = alone("atkbody_moved_and_joined", &[]);
    expect(&o.status.signal()).none();
    expect(&o.status.code()).some(0);
}

#[test]
#[ignore = "run by a_failure_in_a_shared_process_is_reported_with_the_others"]
fn atkbody_panics() {
    let w = Scenario::from_yaml("world: { env: { A: b } }").world();
    expect(&w.env().var("A").is_some()).eq(false);
}

#[test]
#[ignore = "run by a_failure_in_a_shared_process_is_reported_with_the_others"]
fn atkbody_unrelated_slow() {
    thread::sleep(Duration::from_millis(500));
    expect(&1).eq(1);
}

/// `cargo test`'s shape: several tests of one binary in one process. The failing test is
/// reported, the others finish, and nothing aborts the process.
#[test]
fn a_failure_in_a_shared_process_is_reported_with_the_others() {
    let o = run(&[&format!("{PREFIX}atkbody_"), "--ignored", "--test-threads=4", "--skip", "fork", "--skip", "isolated"], &[]);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    expect(&o.status.signal()).none();
    expect(&o.status.code()).some(101);
    expect(&out).contains_substring("atkbody_panics ... FAILED");
    expect(&out).contains_substring("atkbody_moved_and_joined ... ok");
    expect(&out).contains_substring("atkbody_unrelated_slow ... ok");
    expect(&out).contains_substring("test result: FAILED. 2 passed; 1 failed");
}

#[test]
#[ignore = "run by a_forked_child_never_runs_its_parents_parked_end"]
fn atkbody_fork_exit() {
    let w = Scenario::from_yaml("world: { fs: { files: { /x: 'y' } } }").world();
    let dir = w.fs().real_path("/").expect("the world's real path");
    expect(&w.fs().read_to_string("/x").expect("declared").as_str()).eq("y");
    // SAFETY: the child calls only `exit`, which runs its thread-local destructors: the case
    // under test.
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        std::process::exit(0);
    }
    let mut status = 0;
    // SAFETY: waits for the child just forked.
    unsafe { libc::waitpid(pid, &raw mut status, 0) };
    expect(&dir.exists()).eq(true);
    w.fs().write("/x", "z").expect("the world is still open");
    expect(&w.fs().read_to_string("/x").expect("read").as_str()).eq("z");
}

/// A forked child that calls `exit` forgets the parked end it inherited, so the parent's
/// world stays open.
#[test]
fn a_forked_child_never_runs_its_parents_parked_end() {
    let o = alone("atkbody_fork_exit", &[]);
    expect(&o.status.code()).some(0);
}

#[cleantest::isolated_test]
#[ignore = "run by an_isolated_test_settles_its_parked_end_before_its_outcome"]
fn atkbody_isolated_stranded_unfired() {
    let w = Scenario::from_yaml("world: { faults: { fs.write: { fail: ENOSPC } } }").world();
    expect(&w.env().var("HOME").is_none()).eq(true);
    thread::spawn(move || drop(w)).join().expect("the worker joins");
}

#[cleantest::isolated_test]
#[ignore = "run by an_isolated_test_settles_its_parked_end_before_its_outcome"]
fn atkbody_isolated_unfired_control() {
    let w = Scenario::from_yaml("world: { faults: { fs.write: { fail: ENOSPC } } }").world();
    expect(&w.env().var("HOME").is_none()).eq(true);
}

/// An isolated test whose parked end must fail (a fault that never fired) fails, on the
/// fork server's path and on the re-exec path (forced by naming another test), with its world
/// dropped off the test's thread or on it.
#[test]
fn an_isolated_test_settles_its_parked_end_before_its_outcome() {
    for body in ["atkbody_isolated_stranded_unfired", "atkbody_isolated_unfired_control"] {
        for vars in [&[][..], &[("CLEANTEST_ISOLATED_TEST", "not-this-test")][..]] {
            let o = alone(body, vars);
            expect(&o.status.code()).some(101);
            expect(&stderr(&o)).contains_substring("the fault never fired");
        }
    }
}
