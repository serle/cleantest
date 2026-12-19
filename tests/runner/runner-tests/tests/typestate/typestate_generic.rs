//! A generic state listed as its instances, and an awaited verb.
use cleantest::prelude::*;
use programs::gauge::AnyGauge;

#[tokio::test]
async fn one_block_serves_every_unit_and_zeroing_is_awaited() {
    AnyGauge::scenario(
        r"
        sut: { count: 215 }
        steps:
          - zero
          - in_fahrenheit
          - add: 100
            out: 50.0
          - unscale
          - in_celsius
          - add: 5
            out: 10.5
        expect: { state: ScaledCelsius, count: 105, zeroed: 1 }
        ",
    )
    .run()
    .await;
}

#[tokio::test]
async fn a_verb_of_the_shared_block_is_named_with_every_state_that_has_it() {
    let f = AnyGauge::scenario(
        r"
        sut: { count: 0 }
        steps: [add: 1]
        ",
    )
    .try_run()
    .await
    .unwrap_err();
    expect(&f.to_string()).contains_substring("`add` is not a verb of state Raw (reached by the start); it is a verb of ScaledCelsius, ScaledFahrenheit");
}

#[tokio::test]
async fn an_awaited_transition_changes_the_state() {
    AnyGauge::scenario(
        r"
        sut: { count: 215 }
        steps:
          - settle
          - add: 5
            out: 22.0
        expect: { state: ScaledCelsius, count: 220, zeroed: 0 }
        ",
    )
    .run()
    .await;
}
