//! `.against`: the SUT and each model agree after every step on the refusal, the output
//! and the state, or the run fails where they first disagree.

use cleantest::{FailureKind, SutExt};

use super::{
    models::{Doubled, Reference, Unbounded, planted},
    sample::Ring,
};

#[test]
fn a_scenario_with_no_expectation_runs_against_the_model() {
    Ring::scenario("{ sut: { capacity: 2 }, steps: [ { push: 1 }, { push: 2 }, { push: 3 }, pop, pop, pop ] }")
        .against::<Reference>()
        .run();
}

#[test]
fn the_planted_ring_disagrees_at_the_pop_that_shows_the_bug() {
    // push 1, pop: head 1; push 2, 3: the second lands at 1 + 1 = 2, the third at 3, the spare.
    let f = planted::Ring::scenario("{ sut: { capacity: 3 }, steps: [ { push: 1 }, pop, { push: 2 }, { push: 3 }, { push: 4 }, pop, pop, pop ] }")
        .against::<Reference>()
        .try_run()
        .unwrap_err();
    assert_eq!(f.kind(), FailureKind::Disagrees);
    let r = f.to_string();
    assert!(r.contains("at steps[7] `pop`: Ring and Reference disagree at out: Ring 1, Reference 4"), "{r}");
    // One disagreement per model: what follows from it is not reported again.
    assert_eq!(r.matches("disagree at").count(), 1, "{r}");
}

#[test]
fn a_refusal_the_model_does_not_share_is_a_disagreement() {
    let f = Ring::scenario("{ sut: { capacity: 1 }, steps: [ { push: 1 }, { push: 2 } ] }")
        .against::<Unbounded>()
        .try_run()
        .unwrap_err();
    let r = f.to_string();
    assert!(
        r.contains("at steps[1] `push`: Ring and Unbounded disagree at refusal: Ring refused with Full, Unbounded accepted the step"),
        "{r}"
    );
}

#[test]
fn the_starts_are_compared_before_any_step() {
    let f = Ring::scenario("{ sut: { capacity: 2 }, steps: [ pop ] }").against::<Doubled>().try_run().unwrap_err();
    let r = f.to_string();
    assert!(r.contains("at sut: Ring and Doubled disagree at state.capacity: Ring 2, Doubled 4"), "{r}");
}

#[test]
fn a_written_expectation_is_still_checked_beside_the_model() {
    let f = Ring::scenario("{ sut: { capacity: 2 }, steps: [ { push: 1 }, { pop: ~, out: 2 } ] }")
        .against::<Reference>()
        .try_run()
        .unwrap_err();
    let r = f.to_string();
    assert!(r.contains("steps[1].out: expected 2, got 1"), "{r}");
    assert!(!r.contains("disagree"), "{r}");
}

#[test]
fn a_model_is_built_from_the_same_sut_and_refuses_a_start_built_in_code() {
    let f = Ring::scenario("{ sut: { capacity: 2, colour: red }, steps: [ pop ] }").against::<Reference>().try_run().unwrap_err();
    assert_eq!(f.kind(), FailureKind::Load);
    let r = f.to_string();
    assert!(r.contains("colour"), "{r}");
    let start: Ring = serde_yaml_ng::from_str("{ capacity: 2 }").unwrap();
    let f = Ring::scenario("{ steps: [ pop ] }").with_sut(start).against::<Reference>().try_run().unwrap_err();
    assert!(f.to_string().contains("a model is built from the scenario's `sut:`"), "{f}");
}

#[test]
fn two_models_are_each_compared() {
    let f = Ring::scenario("{ sut: { capacity: 1 }, steps: [ { push: 1 }, { push: 2 } ] }")
        .against::<Reference>()
        .against::<Unbounded>()
        .try_run()
        .unwrap_err();
    let r = f.to_string();
    assert!(r.contains("Ring and Unbounded disagree at refusal"), "{r}");
    assert!(!r.contains("Ring and Reference disagree"), "{r}");
}
