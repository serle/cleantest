//! What a failing sweep prints: the failed check once, the test's own line, and the command that
//! replays the run, the same for a sweep of worlds and for a scenario's.

use std::{env, process::Command};

use cleantest::prelude::*;

const HERE: &str = "tests/runner/runner-tests/tests/world/sweep_reports.rs";

#[test]
#[ignore = "a fixture: it fails on purpose, and the tests below run it in a child process"]
fn a_sweep_of_worlds_fixture() {
    SimWorld::each_seed(3, |_| {
        expect(&12.40).eq(12.45);
    });
}

#[test]
#[ignore = "a fixture: it fails on purpose, and the tests below run it in a child process"]
fn a_sweep_of_a_scenario_fixture() {
    let s = Scenario::from_yaml("world: { threads: { seeds: 3 } }\nchecks: { mark: 12.45 }");
    s.each_seed(|s| s.check("mark", &12.40));
}

/// The stderr of `fixture`, run in a child process: under libtest, or as nextest runs it.
fn said(fixture: &str, nextest: bool) -> String {
    let mut run = Command::new(env::current_exe().expect("this binary"));
    run.args([&format!("world::sweep_reports::{fixture}"), "--exact", "--ignored", "--nocapture"]);
    for var in ["NEXTEST", "NEXTEST_BINARY_ID", "CLEANTEST_SEED", "CLEANTEST_REPLAY"] {
        run.env_remove(var);
    }
    if nextest {
        run.env("NEXTEST", "1").env("NEXTEST_BINARY_ID", "runner-tests::runner");
    }
    let out = run.output().expect("the fixture ran");
    assert!(!out.status.success(), "{fixture} fails");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_sweep_of_worlds_names_the_command_a_scenario_does() {
    for fixture in ["a_sweep_of_worlds_fixture", "a_sweep_of_a_scenario_fixture"] {
        let name = format!("world::sweep_reports::{fixture}");
        for (nextest, command) in [
            (true, format!("-E 'binary_id(runner-tests::runner) & test(={name})'")),
            (false, format!("--test runner -- --exact {name}")),
        ] {
            let said = said(fixture, nextest);
            let replay = said.lines().find(|l| l.trim_start().starts_with("replay:")).unwrap_or_default();
            assert!(replay.contains(" -p runner-tests") && replay.ends_with(&command), "no `{command}`:\n{said}");
        }
    }
}

#[test]
fn a_failed_check_of_a_sweep_is_printed_once() {
    for fixture in ["a_sweep_of_worlds_fixture", "a_sweep_of_a_scenario_fixture"] {
        let said = said(fixture, true);
        assert_eq!(said.matches("failed: a value differs from its expectation").count(), 1, "{said}");
    }
}

#[test]
fn every_place_a_sweep_names_is_the_tests() {
    for fixture in ["a_sweep_of_worlds_fixture", "a_sweep_of_a_scenario_fixture"] {
        let said = said(fixture, true);
        assert!(said.contains(&format!("the steps failed at {HERE}:")), "the check's line:\n{said}");
        assert!(!said.contains("crates/cleantest"), "a line of cleantest's own source:\n{said}");
    }
}
