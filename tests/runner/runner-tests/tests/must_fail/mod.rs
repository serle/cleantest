//! Every shape that would pass without checking anything fails instead (must-fail fixtures).
use std::{convert::Infallible, num::ParseIntError, time::Duration};

use cleantest::{Emit, prelude::*};
use programs::watchlist::Watchlist;
use serde::{Deserialize, Deserializer};

use crate::support::caught;

#[test]
#[should_panic(expected = "the scenario was loaded but never run: call `.run()`")]
fn a_scenario_never_run_fails_at_drop() {
    #[expect(unused_must_use, reason = "the fixture forgets `.run()` on purpose")]
    {
        Watchlist::scenario("sut: { capacity: 1 }");
    }
}

#[test]
#[should_panic(expected = "1 of 2 steps were never performed")]
fn a_step_never_performed_fails_at_drop() {
    let s = Scenario::from_yaml("sut: { capacity: 1 }\nsteps: [ { add: 5000 }, { add: 5050 } ]");
    let mut w: Watchlist = s.sut();
    s.attempt("add", |k| w.add(k));
}

#[test]
#[should_panic(expected = "`expect:` was never compared")]
fn an_expectation_never_compared_fails_at_drop() {
    let s = Scenario::from_yaml("sut: { capacity: 1 }\nexpect: { capacity: 1, strikes: [] }");
    let _w: Watchlist = s.sut();
}

#[test]
#[should_panic(expected = "an empty table checks nothing")]
fn an_empty_table_fails() {
    table(|x: u32| x, "[]");
}

#[test]
#[should_panic(expected = "steps[0] is `- add`, but the test performed `remove`")]
fn a_step_performed_out_of_order_fails() {
    let s = Scenario::from_yaml("sut: { capacity: 1 }\nsteps: [ { add: 5000 } ]");
    let mut w: Watchlist = s.sut();
    s.step("remove", |k| w.remove(k));
}

#[test]
#[should_panic(expected = "`invariants:` is not a key of a scenario whose steps are code (`Scenario::from_yaml`): it needs `T::scenario`")]
fn a_key_a_mode_cannot_honour_is_a_load_error() {
    let _ = Scenario::from_yaml("invariants: [range_is_ordered]");
}

#[test]
#[should_panic(expected = "`types:` is read by `s.build(..)`")]
fn types_in_a_mode_1_scenario_is_a_load_error() {
    Watchlist::scenario("types: { x: 1 }").run();
}

#[test]
#[should_panic(expected = "expected refusal Full, got success")]
fn an_expected_refusal_that_succeeds_fails() {
    Watchlist::scenario("sut: { capacity: 1 }\nsteps:\n  - add: 5000\n    expect_error: Full").run();
}

/// A hand `Sut` that emits items: a feed handler splitting a line into packets.
#[derive(Deserialize, Report, Default)]
#[report(crate = ::cleantest)]
struct Feed {
    seen: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum FeedStep {
    Feed(u32),
}

impl Sut for Feed {
    type Step = FeedStep;
    type Refusal = Infallible;
    fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        <Self as Deserialize>::deserialize(d)
    }
    fn apply(&mut self, step: &FeedStep) -> Result<(), Self::Refusal> {
        let FeedStep::Feed(n) = step;
        self.seen += n;
        Ok(())
    }
    fn perform(&mut self, step: &FeedStep, out: &mut Emit<'_>) -> Result<(), Self::Refusal> {
        let FeedStep::Feed(n) = step;
        for seq in 0..*n {
            out.item(&seq);
        }
        self.apply(step)
    }
}

#[test]
#[should_panic(expected = "emitted 2 items, and nothing checks them: add `out:`")]
fn items_nobody_checked_fail() {
    Feed::scenario("sut: { seen: 0 }\nsteps: [ feed: 2 ]\nexpect: { seen: 2 }").run();
}

#[test]
fn items_are_a_list_out() {
    Feed::scenario("sut: { seen: 0 }\nsteps:\n  - feed: 2\n    out: [0, 1]\n  - feed: 1\n    out: { $anything: true }\nexpect: { seen: 3 }").run();
}

#[test]
#[should_panic(expected = "`cases:` is not a key of a scenario: a `table` runs one function over many rows")]
fn cases_in_a_mode_2_scenario_is_a_load_error() {
    let _s = Scenario::from_yaml("sut: { capacity: 1 }\ncases: [ { variant: one } ]");
}

#[test]
fn a_later_key_is_refused_not_ignored() {
    for key in ["cases: []", "matrix: {}", "seeds: 3", "isolate: process", "env: {}", "known_failure: x", "skip: x"] {
        let f = Watchlist::scenario(&format!("sut: {{ capacity: 1 }}\n{key}")).try_run().unwrap_err();
        let name = key.split(':').next().unwrap_or_default();
        let text = f.to_string();
        // Each says what does the key's work.
        let instead = match name {
            "cases" | "matrix" => "a `table` runs one function over many rows",
            "seeds" => "`world: { threads: { seeds: 200 } }`",
            "isolate" => "`#[isolated_test]`",
            "env" => "`world: { env: { NAME: value } }`",
            "known_failure" => "`#[should_panic]`",
            _ => "`requires:`",
        };
        assert!(text.contains(&format!("`{name}:` is not a key of a scenario: ")) && text.contains(instead), "{f}");
    }
}

/// A hand `Sut` whose step returns an output and emits items: `out:` would mean two things.
#[derive(Deserialize, Report, Default)]
#[report(crate = ::cleantest)]
struct Splitter {
    seen: u32,
}

impl Sut for Splitter {
    type Step = FeedStep;
    type Refusal = Infallible;
    fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        <Self as Deserialize>::deserialize(d)
    }
    fn apply(&mut self, _: &FeedStep) -> Result<(), Self::Refusal> {
        Ok(())
    }
    fn perform(&mut self, step: &FeedStep, out: &mut Emit<'_>) -> Result<(), Self::Refusal> {
        let FeedStep::Feed(n) = step;
        out.output(n);
        out.item(&0u32);
        Ok(())
    }
}

#[test]
#[should_panic(expected = "at steps[0] `feed`: the step returned an output and emitted 1 items; a step has one `out:`, so it does one or the other")]
fn a_step_with_an_output_and_items_fails() {
    Splitter::scenario("sut: { seen: 0 }\nsteps:\n  - feed: 2\n    out: { $anything: true }").run();
}

/// An early `?` drops a live scenario unrun. The drop guard fails the test and says
/// so; the test's own `Err` is not shown (libtest never receives it).
#[test]
fn an_early_question_mark_drops_a_live_scenario_and_says_so() {
    fn body() -> Result<(), ParseIntError> {
        let s = Watchlist::scenario("sut: { capacity: 1 }\nsteps: [ { add: 5000 } ]\nexpect: { .. }");
        let _n: u32 = "not a number".parse()?;
        s.run();
        Ok(())
    }
    let msg = caught(body);
    assert!(msg.contains("a `return` or `?` before `.run()` drops it unrun, and the test's own `Err` is then not shown"), "{msg}");
    assert!(!msg.contains("invalid digit"), "{msg}");
}

/// Test data alone (`types:`), and nothing checked after it loaded: the test checks nothing.
#[test]
#[should_panic(expected = "this test checks nothing: the scenario holds no check of its own (`types:`)")]
fn a_scenario_of_test_data_that_nothing_checks_fails() {
    let s = Scenario::from_yaml("types: { w: { capacity: 2 } }");
    let _w: Watchlist = s.build("w");
}

/// The same data, checked by a free chain after it loaded: it passes.
#[test]
fn a_scenario_of_test_data_checked_by_a_free_chain_passes() {
    let s = Scenario::from_yaml("types: { w: { capacity: 2 } }");
    let w: Watchlist = s.build("w");
    expect(&w).is("{ capacity: 2, .. }");
}

/// A polled check given the other kind's window fails, naming the right one.
#[test]
#[should_panic(expected = "`.during(..)` is `expect_consistently`'s window; `expect_eventually` takes a deadline, `.within(Duration)`")]
fn a_deadline_given_as_a_window_fails() {
    let clock = SimClock::at_zero();
    expect_eventually(&clock, || 1).eq(1).during(Duration::from_secs(1));
}

mod shapes;

/// The keys the world took over (`clock:`, `files:`) name their home under `world:`, and a key
/// the world does not have says what to do: none is ignored.
#[test]
fn a_key_the_world_owns_names_its_home() {
    for (key, said) in [
        ("clock: { at: 0 }", "the clock is a part of the world: `world: { clock: { at: 0 } }`"),
        ("files: {}", "the test's files are the world's: `world: { fs: { files:"),
        ("world: { random: {} }", "`world.random:` is not a key of the world: the world's random numbers"),
        ("world: { endpoints: {} }", "`world.endpoints:` is not a key of the world: cleantest simulates no endpoint"),
        ("world: { clocks: {} }", "`world.clocks:` is not a key of the world; expected one of clock, env, faults, fs, host"),
    ] {
        let f = Watchlist::scenario(&format!("sut: {{ capacity: 1 }}\n{key}")).try_run().unwrap_err().to_string();
        assert!(f.contains(said), "{key}: {f}");
    }
}

/// An unknown key's message lists only the keys a scenario may write now, never a later one.
#[test]
fn an_unknown_key_lists_only_the_keys_a_scenario_may_write() {
    let f = Watchlist::scenario("sut: { capacity: 1 }\nsteps: []\nexpect: { .. }\nexpectt: 1\n").try_run().unwrap_err().to_string();
    expect(&f).contains_substring(
        "`expectt:` is not a key of a scenario of steps as data (`T::scenario`); expected one of sut, world, steps, expect, expect_declined, expect_sites, invariants, relations, requires, seed, type, meta",
    );
}
