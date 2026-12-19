//! A world's lifetime and the clock rules of listed steps: a world ends when its test ends, not
//! with its last clone; a world built in code is named by its test, never its thread; listed
//! steps follow mode 1's clock rules; environment values are the YAML text as written; and
//! declined calls are compared as a multiset and count as a check.
#![cfg(not(miri))]

use std::{
    collections::BTreeSet,
    env, fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    process::{Command, ExitStatus},
    thread,
    time::Duration,
};

use cleantest::{prelude::*, sim_test};
use cleantest_contract::__private::{exact_test, test_id};
use tokio::runtime;
use worldports::{Timestamp, World, prelude::*};
use worldports_host::Host;

use crate::support::{caught, quotes, target_dir};

/// Where a world's evidence is kept: `target/cleantest/<slug>-<n>/`.
fn kept(w: &SimWorld, n: u32) -> PathBuf {
    target_dir().join("cleantest").join(format!("{}-{n}", w.test_id().slug()))
}

/// Runs this binary's ignored test `name` alone, as nextest runs a test, and returns its exit
/// status and stderr.
fn run_alone(name: &str) -> (ExitStatus, String) {
    let me = env::current_exe().expect("invariant: a running test binary has a path");
    let out = Command::new(me)
        .args([format!("world::world_lifetime::{name}").as_str(), "--exact", "--ignored", "--nocapture"])
        .output()
        .expect("the test binary runs as a child");
    (out.status, String::from_utf8_lossy(&out.stderr).into_owned())
}

/// A SUT that waits on its clock in a verb, and can start a thread that outlives the test.
#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
struct Napper<W: World = Host> {
    w: W,
    woke: bool,
}

#[sut(crate = ::cleantest)]
impl<W: World> Napper<W> {
    fn in_world(w: W) -> Self {
        Self { w, woke: false }
    }
    #[verb]
    pub fn nap(&mut self) {
        let t = self.w.clock().now() + Duration::from_secs(1);
        self.w.clock().sleep_by(t);
        self.woke = true;
    }
    /// A heartbeat thread holding a clone of the world, never joined, which reads `/proc` once after the test has ended.
    #[verb]
    pub fn heartbeat(&mut self) {
        let w = self.w.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            let _ = catch_unwind(AssertUnwindSafe(|| w.fs().read_to_string("/proc/loadavg")));
        });
    }
    #[verb]
    pub fn tick(&mut self) {}
}

/// A world in code ends when the value `SimWorld::new()` returned drops, though a SUT's thread
/// keeps a clone: its directory goes, and a declined call the thread makes later is written to
/// the evidence (and stderr), never lost, never called a killed test.
#[test]
fn a_world_in_code_ends_with_its_test_not_its_last_clone() {
    let w = SimWorld::new();
    let evidence = kept(&w, 0);
    let _ = fs::remove_dir_all(&evidence);
    let mut n = Napper::in_world(w.clone());
    n.heartbeat();
    let dir = w.fs().real_path("/").expect("the world's real path");
    drop(n);
    drop(w);
    expect(&dir.exists()).eq(false);
    thread::sleep(Duration::from_millis(600));
    let journal = fs::read_to_string(evidence.join("journal.txt")).unwrap_or_default();
    expect(&journal).contains_substring("after the world's end: the SUT's call `fs.read_to_string /proc/loadavg`");
    expect(&journal.contains("killed:")).eq(false);
    let _ = fs::remove_dir_all(&evidence);
}

/// The same under a scenario: the scenario's end is the world's.
#[test]
fn a_scenarios_world_ends_with_the_scenario() {
    let s = Napper::scenario("steps: [ heartbeat, tick ]\nexpect: { woke: false }\n");
    let w = s.world();
    let dir = w.fs().real_path("/").expect("the world's real path");
    let evidence = kept(&w, 0);
    let _ = fs::remove_dir_all(&evidence);
    drop(w);
    s.run();
    expect(&dir.exists()).eq(false);
    thread::sleep(Duration::from_millis(600));
    let journal = fs::read_to_string(evidence.join("journal.txt")).unwrap_or_default();
    expect(&journal).contains_substring("after the world's end:");
    let _ = fs::remove_dir_all(&evidence);
}

/// A world built in code on a helper thread or a runtime's worker is named by its test under
/// nextest (one name for all three), and by its call site under libtest; never by its thread.
#[test]
fn a_world_in_code_is_named_by_its_test_on_any_thread() {
    let main = SimWorld::new().test_id().name().to_owned();
    let unnamed = thread::spawn(|| SimWorld::new().test_id().name().to_owned()).join().expect("invariant: making a world does not panic");
    let rt = runtime::Builder::new_multi_thread().worker_threads(1).build().expect("a one-thread runtime builds");
    let worker = rt.block_on(async {
        tokio::spawn(async { SimWorld::new().test_id().name().to_owned() })
            .await
            .expect("invariant: making a world does not panic")
    });
    if exact_test().is_some() {
        expect(&unnamed).eq(&main);
        expect(&worker).eq(&main);
    } else {
        for n in [&main, &unnamed, &worker] {
            expect(n.as_str()).contains_substring("tests/world/world_lifetime.rs:");
        }
    }
    for n in [&main, &unnamed, &worker] {
        expect(n.as_str()).ne("main").ne("tokio-runtime-worker");
    }
}

/// A SUT whose `Drop` tells the quotes service it is going (a publisher shutting down).
#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
struct Board<W: World = Host> {
    w: W,
    n: u32,
}

impl<W: World> Drop for Board<W> {
    fn drop(&mut self) {
        let _ = quotes::ask(&self.w, "BYE");
    }
}

#[sut(crate = ::cleantest)]
impl<W: World> Board<W> {
    fn in_world(w: W) -> Self {
        Self { w, n: 0 }
    }
    #[verb]
    pub fn publish(&mut self) {
        self.n += 1;
    }
}

/// The SUT is dropped before the world's end checks, so a call its `Drop` makes is taken by
/// `expect_declined:`.
#[test]
fn a_declined_call_in_a_suts_drop_is_taken_by_expect_declined() {
    Board::scenario("steps: [ publish ]\nexpect: { n: 1 }\nexpect_declined: [ { part: quotes, call: 'call \"BYE\"', .. } ]\n").run();
}

#[test]
#[ignore = "run by a_failing_test_whose_sut_refuses_in_drop_fails_without_aborting"]
fn failing_board_body() {
    Board::scenario("steps: [ publish ]\nexpect: { n: 2 }\n").run();
}

#[test]
#[ignore = "run by a_failing_test_whose_sut_refuses_in_drop_fails_without_aborting"]
fn panicking_board_body() {
    let s = Scenario::from_yaml("world: {}");
    let _b = Board::in_world(s.world());
    panic!("the test fails while the SUT is alive");
}

/// A declined call raised while the thread already panics is recorded and answers as nothing
/// happened: the test fails with its own failure, and the process does not abort.
#[test]
fn a_failing_test_whose_sut_refuses_in_drop_fails_without_aborting() {
    for body in ["failing_board_body", "panicking_board_body"] {
        let (status, err) = run_alone(body);
        expect(&status.code()).some(101);
        expect(&err.contains("aborting")).eq(false);
    }
}

/// Listed steps: a step that waits for a later `clock.advance:` is in flight while the scenario
/// performs it, as in mode 1.
#[test]
fn a_listed_step_waits_in_flight_for_the_advance_after_it() {
    let s = Scenario::from_yaml("world: { clock: { at: 0 } }\nsteps:\n  - nap\n  - clock.advance: 1s\nexpect: { woke: true, .. }\n");
    let mut n = Napper::in_world(s.world());
    s.step("nap", || n.nap());
    expect(&s.world().clock().now().to_string()).eq("t+1s");
    s.finish(&n);
}

/// The same YAML, as steps as data.
#[test]
fn the_same_yaml_in_mode_1() {
    Napper::scenario("world: { clock: { at: 0 } }\nsteps:\n  - nap\n  - clock.advance: 1s\nexpect: { woke: true, .. }\n").run();
}

/// A SUT whose state changes when its clock passes a deadline.
#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
struct Lease<W: World = Host> {
    w: W,
    until: Timestamp,
    expired: bool,
}

#[sut(crate = ::cleantest)]
impl<W: World> Lease<W> {
    fn in_world(w: W) -> Self {
        let until = w.clock().now() + Duration::from_secs(1);
        Self { w, until, expired: false }
    }
    #[verb]
    pub fn poll(&mut self) {
        self.expired = self.w.clock().now() >= self.until;
    }
    #[verb]
    pub fn is_expired(&self) -> bool {
        self.w.clock().now() >= self.until
    }
}

/// A checkpoint after a `clock.advance:` entry sees the state after it: the advance is
/// performed as soon as the step before it returns, before the test builds the checkpoint.
#[test]
fn a_listed_checkpoint_reads_the_state_after_the_advance_before_it() {
    let s = Scenario::from_yaml("world: { clock: { at: 0 } }\nsteps:\n  - poll\n  - clock.advance: 2s\n  - expect: true\n  - poll\nexpect: { expired: true, .. }\n");
    let mut l = Lease::in_world(s.world());
    s.step("poll", || l.poll());
    s.checkpoint(&l.is_expired());
    s.step("poll", || l.poll());
    s.finish(&l);
}

/// Two declined calls, made on two threads in either order.
#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
struct Two<W: World = Host> {
    w: W,
}

#[sut(crate = ::cleantest)]
impl<W: World> Two<W> {
    fn in_world(w: W) -> Self {
        Self { w }
    }
    #[verb]
    pub fn both(&mut self) {
        let (a, b) = (self.w.clone(), self.w.clone());
        let ha = thread::spawn(move || {
            let _ = quotes::ask(&a, "SPX");
        });
        let hb = thread::spawn(move || {
            let _ = quotes::ask(&b, "NDX");
        });
        let _ = ha.join();
        let _ = hb.join();
    }
}

/// `expect_declined:` matches as a multiset, and it is the scenario's check: listed in either
/// order, it passes every run.
#[test]
fn expect_declined_matches_in_any_order_and_counts_as_a_check() {
    for _ in 0..50 {
        Two::scenario("steps: [ both ]\nexpect_declined: [ { call: 'call \"NDX\"', .. }, { call: 'call \"SPX\"', .. } ]\n").run();
        Two::scenario("steps: [ both ]\nexpect_declined: [ { call: 'call \"SPX\"', .. }, { call: 'call \"NDX\"', .. } ]\n").run();
    }
}

/// Taken in code, declined calls come in one order (part, call, site), whatever the threads did.
#[test]
fn declined_calls_are_taken_in_one_order() {
    let mut orders = BTreeSet::new();
    for _ in 0..50 {
        let w = SimWorld::new();
        let mut t = Two::in_world(w.clone());
        t.both();
        orders.insert(w.take_declined().iter().map(|r| r.call().to_owned()).collect::<Vec<_>>().join(" | "));
    }
    expect(&orders.len()).eq(1);
}

/// `take_declined` on a scenario's world cannot silence a declined call: it names
/// `s.expect_declined()`, which checks.
#[test]
fn take_declined_on_a_scenarios_world_names_expect_declined() {
    let s = Scenario::from_yaml("world: {}");
    let w = s.world();
    let m = caught(|| w.take_declined());
    expect(&m).contains_substring("take its declined calls with `s.expect_declined()`");
    s.expect_declined().len(0);
}

/// `SimWorld::new()` inside a `#[sim_test]` would be a second timeline: refused, naming
/// `sim.world()`.
#[sim_test]
async fn simworld_new_inside_a_sim_test_is_refused(sim: Sim) {
    let m = caught(SimWorld::new);
    expect(&m).contains_substring("the test's world is `sim.world()`");
    sim.advance(Duration::from_secs(1)).await;
}

#[test]
#[ignore = "run by a_failure_taken_with_try_run_then_a_failing_test_keeps_the_evidence"]
fn try_run_then_fail_body() {
    let f = Napper::scenario("world: { fs: { files: { /etc/x: \"1\" } } }\nsteps: [ tick ]\nexpect: { woke: true }\n")
        .try_run()
        .unwrap_err();
    expect(&f.to_string()).contains_substring("this text is not there");
}

/// A failure a test takes with `try_run`, then fails on: the failure holds the world, so the
/// evidence its report names is kept.
#[test]
fn a_failure_taken_with_try_run_then_a_failing_test_keeps_the_evidence() {
    let slug = test_id("world::world_lifetime::try_run_then_fail_body", None).slug();
    let evidence = target_dir().join("cleantest").join(format!("{slug}-0"));
    let _ = fs::remove_dir_all(&evidence);
    let (status, _) = run_alone("try_run_then_fail_body");
    expect(&status.success()).eq(false);
    expect(&fs::read_to_string(evidence.join("fs/etc/x")).ok()).some("1");
    let _ = fs::remove_dir_all(&evidence);
}

/// Environment values reach the SUT as the scenario wrote them.
#[test]
fn environment_values_are_the_yaml_text_as_written() {
    let s = Scenario::from_yaml("world: { env: { V: 1.10, Z: 007, H: 0x1F, E: 1e3, B: true, P: 8080 } }");
    let w = s.world();
    let got: Vec<String> = ["V", "Z", "H", "E", "B", "P"].iter().map(|k| w.env().var(k).unwrap_or_default()).collect();
    s.expect(&got).is("['1.10', '007', '0x1F', '1e3', 'true', '8080']");
}

/// A value that is not a scalar names its key.
#[test]
fn a_bad_environment_value_names_its_key() {
    let m = caught(|| {
        let s = Scenario::from_yaml("world: { env: { N: ~ } }");
        let _ = s.world();
    });
    expect(&m).contains_substring("world.env.N: a variable's value is text, a number or a boolean");
}

/// Several worlds in one process (libtest runs a binary's tests on threads): one world's end
/// never removes the process's directory under another world that is being made.
#[test]
fn worlds_made_and_ended_at_once_in_one_process_all_start() {
    let hs: Vec<_> = (0..2)
        .map(|_| {
            thread::spawn(|| {
                for _ in 0..2000 {
                    let w = SimWorld::new();
                    w.fs().write("/x", b"1").expect("the world's files");
                }
            })
        })
        .collect();
    for h in hs {
        expect(&h.join().is_ok()).eq(true);
    }
}

/// A checkpoint right after the script's opening advances would be built before them: a load
/// error.
#[test]
fn a_checkpoint_right_after_the_opening_advances_is_a_load_error() {
    let m = caught(|| Scenario::from_yaml("world: { clock: { at: 0 } }\nsteps:\n  - clock.advance: 2s\n  - expect: true\n"));
    expect(&m).contains_substring("steps[1]: a checkpoint right after the script's opening `clock.advance:` entries");
}

/// The one-statement form keeps its scenario: `Scenario::from_yaml(..).world()` drops the
/// scenario at the end of the statement, and the scenario's end waits for the world's last
/// handle. The world is open after the statement, a fault that fires after it counts, and the
/// world closes when `w` drops.
#[test]
fn the_one_statement_form_keeps_the_scenario_until_the_world_drops() {
    let w = Scenario::from_yaml("world: { fs: { files: { /etc/desk.yaml: 'port: 9000' } }, faults: { fs.write: { fail: ENOSPC } } }").world();
    let dir = w.fs().real_path("/").expect("the world is open after the statement");
    expect(&w.fs().read_to_string("/etc/desk.yaml").expect("declared").as_str()).eq("port: 9000");
    expect(&w.fs().write("/etc/desk.yaml", "port: 9001").map_err(|e| e.raw_os_error())).err(Some(28));
    expect(&dir.exists()).eq(true);
    drop(w);
    expect(&dir.exists()).eq(false);
}

/// The held form: the scenario in a `let` ends at its own drop, after the world's.
#[test]
fn the_held_form_ends_the_world_with_the_scenario() {
    let s = Scenario::from_yaml("world: { fs: { files: { /etc/desk.yaml: 'port: 9000' } } }");
    let w = s.world();
    let dir = w.fs().real_path("/").expect("the world's real path");
    expect(&w.fs().read_to_string("/etc/desk.yaml").expect("declared").as_str()).eq("port: 9000");
    drop(w);
    expect(&dir.exists()).eq(true);
    drop(s);
    expect(&dir.exists()).eq(false);
}

#[test]
#[ignore = "run by the_one_statement_form_still_fails_what_its_scenario_finds"]
fn one_statement_checking_nothing_body() {
    let w = Scenario::from_yaml("world: { env: { DESK_REGION: us-east } }").world();
    let _ = w.env().var("DESK_REGION");
}

#[test]
#[ignore = "run by the_one_statement_form_still_fails_what_its_scenario_finds"]
fn one_statement_unfired_fault_body() {
    let w = Scenario::from_yaml("world: { faults: { fs.write: { fail: ENOSPC } } }").world();
    expect(&w.env().var("HOME").is_none()).eq(true);
}

#[test]
#[ignore = "run by the_one_statement_form_still_fails_what_its_scenario_finds"]
fn one_statement_leaked_clone_body() {
    let w = Scenario::from_yaml("world: {}").world();
    expect(&w.env().var("HOME").is_none()).eq(true);
    let keep = w.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(30));
        drop(keep);
    });
}

/// The one-statement form fails the test as the held form does: a scenario that checks
/// nothing, and a declared fault that never fired, each fail it when the world drops; a clone
/// still held when the test's thread ends aborts the run, naming the cause, rather than leave
/// the checks unrun.
#[test]
fn the_one_statement_form_still_fails_what_its_scenario_finds() {
    let (status, err) = run_alone("one_statement_checking_nothing_body");
    expect(&status.code()).some(101);
    expect(&err).contains_substring("this test checks nothing");
    let (status, err) = run_alone("one_statement_unfired_fault_body");
    expect(&status.code()).some(101);
    expect(&err).contains_substring("the fault never fired (no matching call)");
    let (status, err) = run_alone("one_statement_leaked_clone_body");
    expect(&status.success()).eq(false);
    expect(&err).contains_substring("other handle(s) of its world still held");
}
