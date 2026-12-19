//! The other rows of `xtask/must-fail/shapes.yaml`, each planted: the mistake a test could make,
//! and the failure it gets.
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Waker},
};

use cleantest::{FailureKind, Sink, prelude::*, sim_test};
use programs::{bank::Bank, watchlist::Watchlist};

use crate::support::caught;

#[test]
#[should_panic(expected = "types.readings was never read")]
fn a_types_input_never_read_fails() {
    let s = Scenario::from_yaml("types: { window_ms: 50, readings: [1, 2] }\nchecks: { window: 50 }");
    let window: u32 = s.build("window_ms");
    s.check("window", &window);
}

#[test]
#[should_panic(expected = "requires: `fpga_card` is not a capability of this type")]
fn a_misspelt_requires_name_is_a_load_error() {
    Watchlist::scenario("requires: [fpga_card]\nsut: { capacity: 1 }\nsteps: [ { add: 5000 } ]\nexpect: { .. }").run();
}

#[test]
#[should_panic(expected = "invariants: `range_is_orderd` is not an invariant of this type; it has: range_is_ordered")]
fn a_misspelt_invariants_name_is_a_load_error() {
    Bank::scenario("sut: { min: 0.0, max: 1.0 }\ninvariants: [range_is_orderd]\nsteps: [ { read: { sensor: t1, celsius: 0.5 } } ]").run();
}

#[test]
#[should_panic(expected = "`Some` beside an operator: a mapping is operators or keys, never both")]
fn a_mapping_that_mixes_operators_with_plain_keys_is_refused() {
    expect(&Some(5)).is("{ $gt: 1, Some: 5 }");
}

#[test]
#[should_panic(expected = "this scenario checks nothing")]
fn a_mode_1_scenario_that_checks_nothing_fails() {
    Watchlist::scenario("sut: { capacity: 1 }\nsteps: [ { remove: 5000 } ]").run();
}

#[test]
#[should_panic(expected = "returned 5000, and nothing checks it")]
fn a_step_whose_value_nothing_checks_fails() {
    Watchlist::scenario("sut: { capacity: 1 }\nsteps: [ { add: 5000 }, take_lowest ]\nexpect: { .. }").run();
}

#[test]
#[should_panic(expected = "steps[1] `as: low` is never read")]
fn an_as_name_nothing_reads_fails() {
    Watchlist::scenario("sut: { capacity: 1 }\nsteps: [ { add: 5000 }, { take_lowest: , as: low } ]\nexpect: { .. }").run();
}

#[test]
#[should_panic(expected = "steps[2].as: `low` is already the name of steps[1]")]
fn a_duplicate_as_name_is_a_load_error() {
    Watchlist::scenario("sut: { capacity: 2 }\nsteps: [ { add: 5000 }, { take_lowest: , as: low, out: 5000 }, { take_lowest: , as: low, out: null } ]").run();
}

#[test]
#[should_panic(expected = "steps[1].as: `expect` is a word of the scenario language")]
fn an_as_name_that_is_a_word_of_the_language_is_a_load_error() {
    Watchlist::scenario("sut: { capacity: 1 }\nsteps: [ { add: 5000 }, { take_lowest: , as: expect, out: 5000 } ]").run();
}

#[test]
#[should_panic(expected = "steps[1].as: `capacity` is also the sut's `capacity`")]
fn an_as_name_that_is_a_key_of_the_report_is_a_load_error() {
    Watchlist::scenario("sut: { capacity: 1 }\nsteps: [ { add: 5000 }, { take_lowest: , as: capacity, out: 5000 } ]").run();
}

/// Reported at `steps[0]`, after the first step: invariants are checked after each step, not on
/// the start alone.
#[test]
fn an_invariant_false_from_the_start_fails() {
    let f = Bank::scenario("sut: { min: 10.0, max: -10.0 }\nsteps: [ { read: { sensor: t1, celsius: 0.0 }, expect_error: { OutOfRange: { .. } } } ]")
        .try_run()
        .unwrap_err();
    expect(&f.kind()).eq(FailureKind::Invariant);
    expect(&f.to_string()).contains_substring("invariant range_is_ordered broke: min 10 > max -10");
}

#[test]
fn an_invariant_false_from_the_start_fails_with_no_steps() {
    let f = Bank::scenario("sut: { min: 10.0, max: -10.0 }\nexpect: { accepted: 0, .. }").try_run().unwrap_err();
    expect(&f.kind()).eq(FailureKind::Invariant);
    expect(&f.to_string()).contains_substring("at sut: invariant range_is_ordered broke: min 10 > max -10");
}

#[test]
#[should_panic(expected = "expected 9007199254740992, got 9007199254740993")]
fn two_integers_that_differ_beyond_2_53_differ() {
    expect(&9_007_199_254_740_993_u64).is("9007199254740992");
}

#[test]
#[should_panic(expected = "steps[1].expect_error: expected null, got the string \"Full\"")]
fn a_refusal_written_as_a_yaml_tag_is_refused() {
    Watchlist::scenario("sut: { capacity: 1 }\nsteps:\n  - add: 5000\n  - add: 5050\n    expect_error: !Full\nexpect: { .. }").run();
}

/// A hand `Report` that forgets to write its value.
struct Silent;

impl Report for Silent {
    fn report(&self, _out: Sink<'_>) {}
}

#[test]
#[should_panic(expected = "shapes::Silent`'s Report wrote no value (a hand Report must write exactly one)")]
fn a_hand_report_that_writes_nothing_equals_nothing() {
    expect(&Silent).is("{ $anything: true }");
}

#[test]
#[should_panic(expected = "expected null, got { Some: null }")]
fn some_unit_checked_against_null_fails() {
    expect(&Some(())).is("null");
}

#[sim_test]
async fn a_run_dropped_part_way_fails(sim: Sim) {
    // Under `run_in`, `clock.advance:` awaits the sim, so the run pends part-way.
    let mut run = Watchlist::scenario("world: { clock: { at: 0 } }\nsut: { capacity: 1 }\nsteps:\n  - add: 5000\n  - clock.advance: 1s\nexpect: { .. }\n").run_in(&sim);
    let w = Waker::noop();
    expect(&Pin::new(&mut run).poll(&mut Context::from_waker(w)).is_pending()).eq(true);
    let msg = caught(|| drop(run));
    expect(&msg).contains_substring("the scenario's run was dropped before its first step before it finished (a `select!` or a `timeout` that dropped it?)");
}

/// A fork beside another thread is refused before anything is forked, naming the thread: a child
/// that inherited a lock the thread held would wait on it for ever, or pass on a copy of state
/// caught mid-change.
#[isolated_test]
#[cfg_attr(miri, ignore = "starts a thread beside a fork")]
fn a_fork_beside_another_thread_is_refused() {
    use std::{sync::mpsc, thread};

    let w = SimWorld::new();
    let (stop, stopped) = mpsc::channel::<()>();
    let quoter = thread::Builder::new()
        .name("spx-quoter".into())
        .spawn(move || {
            let _ = stopped.recv();
        })
        .expect("the quoter");
    let refused = caught(|| w.fork_with(|_cw| 0));
    drop(stop);
    quoter.join().expect("the quoter ends");
    expect(&refused.as_str()).contains_substring("`fork_with` refused: 1 other thread(s) run beside the caller and the main thread");
    expect(&refused.as_str()).contains_substring("\"spx-quoter\"");
}
