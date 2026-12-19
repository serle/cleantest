//! The state in the report: `state:` beside the fields, a value a verb
//! took reported as `{ state: Gone, by: verb }`, and every expectation's `state:` checked
//! against the state the script reaches, at load.
use cleantest::{
    __traits::{__private::typestate::WalkCursor, Scripted},
    prelude::*,
};
use programs::{
    block::{Anon, AnyBlock},
    probe::AnyProbe,
    watchlist::Watchlist,
};
use serde_yaml_ng::Value;

#[test]
fn a_wrong_field_is_reported_beside_the_state() {
    let f = AnyProbe::scenario(
        r"
        sut: { sensor: t1, offset: -0.5 }
        steps:
          - calibrate: 0.25
          - expect: { state: Calibrated, sensor: t1, offset: -0.5 }
        ",
    )
    .try_run()
    .unwrap_err()
    .to_string();
    expect(&f).contains_substring("steps[1].expect.offset: expected -0.5, got -0.25");
    expect(&f).contains_substring("--- sut after steps[1]\n  state: Calibrated\n  sensor: t1\n  offset: -0.25");
}

#[test]
fn a_released_value_reports_gone_and_the_verb_that_took_it() {
    let f = AnyBlock::<Anon>::scenario(
        r"
        sut: { len: 4096 }
        steps:
          - place
          - populate
          - reach
          - prime_zeroed
          - quiesce
          - release:
            out: { $anything: true }
        expect: { state: Gone, by: quiesce }
        ",
    )
    .try_run()
    .unwrap_err()
    .to_string();
    expect(&f).contains_substring("expect.by: expected quiesce, got release");
}

#[test]
fn a_final_state_the_script_cannot_reach_is_a_load_error_naming_where_it_ends() {
    let f = AnyBlock::<Anon>::scenario(
        r"
        sut: { len: 4096 }
        steps: [place, populate, reach, prime_zeroed, quiesce, release]
        expect: { state: Live, .. }
        ",
    )
    .try_run()
    .unwrap_err()
    .to_string();
    expect(&f).contains_substring("failed: the scenario did not load");
    expect(&f).contains_substring("`expect:`: `state: Live`, but the script ends in state Gone: steps[5] `release` took it (`release(self)` returns no state); the check can never pass");
}

#[test]
fn a_checkpoints_state_is_checked_at_load_too() {
    let f = AnyProbe::scenario(
        r"
        sut: { sensor: t1, offset: -0.5 }
        steps:
          - calibrate: 0.25
          - expect: { state: Raw, .. }
          - zero
        ",
    )
    .try_run()
    .unwrap_err()
    .to_string();
    expect(&f).contains_substring("at steps[1] (checkpoint): `state: Raw`, but the script is in state Calibrated (reached by steps[0] `calibrate`); the check can never pass");
}

#[test]
fn a_state_the_typestate_does_not_have_is_named_with_the_states_it_has() {
    let f = AnyProbe::scenario(
        r"
        sut: { sensor: t1, offset: -0.5 }
        steps: [calibrate: 0.25]
        expect: { state: Calibrate, .. }
        ",
    )
    .try_run()
    .unwrap_err()
    .to_string();
    expect(&f).contains_substring("`expect:`: `state: Calibrate` is not a state of this typestate; its states are Raw, Calibrated, and Gone");
}

#[test]
fn a_refusal_the_script_expects_leaves_the_state_the_walk_checks() {
    AnyBlock::<Anon>::scenario(
        r"
        sut: { len: 4096, fail_at: Populate }
        steps:
          - place
          - populate:
            expect_error: { $anything: true }
          - expect: { state: Placed, .. }
        expect: { state: Placed, .. }
        ",
    )
    .run();
}

/// A model reads a typestate's step through its accessors: the verb, and the argument as the
/// verb's type.
#[test]
fn a_typestate_step_reads_its_verb_and_argument() {
    let st: <AnyProbe as Scripted>::Step = serde_yaml_ng::from_str("calibrate: 0.25").expect("a step");
    assert_eq!(st.verb(), "calibrate");
    assert_eq!(st.arg::<f64>().expect("a number"), 0.25);
    assert!(st.arg::<String>().is_err());
}

/// A generated step of a typestate is drawn from the verbs the walk accepts after the drawn
/// prefix, one step of the walk per draw; a hand SUT answers `None`.
#[test]
fn a_typestate_draws_only_the_verbs_its_walk_accepts() {
    let start: AnyProbe = serde_yaml_ng::from_str::<Value>("{ sensor: t1, offset: -0.5 }")
        .map(|v| <AnyProbe as Scripted>::from_sut(v).expect("a start"))
        .expect("yaml");
    let mut cursor = WalkCursor::default();
    assert_eq!(start.__drawable(&mut cursor), Some(vec!["calibrate".to_owned()]));
    cursor.push(0, "calibrate", None, false);
    let after = start.__drawable(&mut cursor).expect("a machine");
    assert!(after.contains(&"read".to_owned()) && !after.contains(&"calibrate".to_owned()), "{after:?}");
    let mut hand = WalkCursor::default();
    let list: Watchlist = serde_yaml_ng::from_str("{ capacity: 1 }").expect("a watchlist");
    assert_eq!(list.__drawable(&mut hand), None);
}
