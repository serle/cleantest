//! The skip door and its run-time ledger (binary, test, kind, reason); the reproduce line names
//! the real test.
use std::{env, fs, process::Command};

use cleantest::{FailureKind, prelude::*};
use programs::watchlist::Watchlist;

fn ledger_has(line: &str) -> bool {
    // The ledger is found from the test binary's own path.
    let exe = env::current_exe().expect("the test binary's path");
    let target = exe.ancestors().find(|d| d.join("CACHEDIR.TAG").is_file()).expect("the target directory");
    let dir = target.join("cleantest/skips");
    fs::read_dir(&dir)
        .expect("the skip ledger")
        .filter_map(Result::ok)
        .any(|e| fs::read_to_string(e.path()).unwrap_or_default().contains(line))
}

#[test]
fn a_skip_is_written_to_the_ledger() {
    let has_rdma = false;
    if !has_rdma {
        return skip("no RDMA NIC on this host");
    }
    unreachable!();
}

#[test]
fn the_ledger_holds_the_test_kind_and_reason() {
    let has_rdma = false;
    if !has_rdma {
        let () = skip("no RDMA NIC (second)");
        assert!(ledger_has(
            "runner-tests::runner\tscenario::skip_and_names::the_ledger_holds_the_test_kind_and_reason\tskip\tno RDMA NIC (second)"
        ));
    }
}

#[test]
fn a_skip_disarms_a_live_scenario() {
    // Loaded, never run: without the skip this fails at drop ("never run").
    let _s = Watchlist::scenario("sut: { capacity: 1 }\nsteps: [ { add: 5000 } ]");
    let has_rdma = false;
    if !has_rdma {
        skip("no RDMA NIC on this host")
    }
}

#[test]
#[should_panic(expected = "skip() was called without `return`")]
fn a_scenario_call_after_a_forgotten_return_fails() {
    let s = Scenario::from_yaml("sut: { capacity: 1 }");
    #[expect(unused_must_use, reason = "the fixture forgets `return` on purpose")]
    {
        skip("no RDMA NIC on this host");
    }
    let _w: Watchlist = s.sut();
}

#[test]
fn a_failure_names_the_test_that_reproduces_it() {
    let f = Watchlist::scenario("sut: { capacity: 1 }\nsteps: [ { add: 5000 }, { add: 5050 } ]").try_run().unwrap_err();
    assert_eq!(f.kind(), FailureKind::Refused);
    let text = f.to_string();
    assert!(text.contains("at steps[1] `add`: refused with Full"), "{text}");
    assert!(text.contains("--- sut after steps[1]"), "{text}");
    // Unique across binaries: the binary is named, under either runner.
    let want = if env::var_os("NEXTEST").is_some() {
        "reproduce: cargo nextest run -p runner-tests -E 'binary_id(runner-tests::runner) & test(=scenario::skip_and_names::a_failure_names_the_test_that_reproduces_it)'"
    } else {
        "reproduce: cargo test -p runner-tests --test runner -- --exact scenario::skip_and_names::a_failure_names_the_test_that_reproduces_it"
    };
    assert!(text.contains(want), "{text}");
}

/// A library under `backend: software` requires its software device, so a scenario on a host
/// without it skips, as `requires:` naming it would; on a host with it, the scenario runs. The
/// host is a fake one: a directory read as `/`, holding only the devices the test put there.
#[test]
#[cfg_attr(miri, ignore = "makes a fake host's directory")]
fn a_software_backend_skips_on_a_host_without_its_device() {
    let root = env::temp_dir().join(format!("cleantest-fake-host-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("sys/class/infiniband")).expect("the fake host's RDMA class");
    let doc = "world: { libraries: { libibverbs.so.1: { backend: software } } }\nsut: { capacity: 1 }\nexpect: { capacity: 1, .. }";
    cleantest::__private::with_host_root(&root, || Watchlist::scenario(doc).run());
    let skipped = ledger_has(
        "runner-tests::runner\tscenario::skip_and_names::a_software_backend_skips_on_a_host_without_its_device\trequires\t`libibverbs.so.1` under `backend: software` needs `rxe`, which this host lacks",
    );
    fs::create_dir_all(root.join("sys/class/infiniband/rxe0")).expect("the fake host's rxe device");
    let ran = cleantest::__private::with_host_root(&root, || Watchlist::scenario(doc).try_run());
    let _ = fs::remove_dir_all(&root);
    assert!(skipped, "no skip in the ledger for the host without rxe");
    assert!(ran.is_ok(), "the scenario on the host with rxe: {ran:?}");
}

/// A test binary run by its path, with no variable of cargo's, still says which package to run.
#[test]
#[cfg_attr(miri, ignore = "spawns a process")]
fn a_failure_outside_cargo_names_its_package() {
    let out = Command::new(env::current_exe().expect("the test binary"))
        .args(["--exact", "scenario::skip_and_names::a_failure_names_the_test_that_reproduces_it"])
        .env_remove("CARGO_PKG_NAME")
        .env_remove("NEXTEST")
        .output()
        .expect("the binary runs");
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && said.contains("1 passed"), "{said}");
}
