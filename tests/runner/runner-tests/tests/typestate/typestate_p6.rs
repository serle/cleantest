//! P6 as data: a typestate driven by steps, its states walked at load.
use cleantest::prelude::*;
use programs::probe::{AnyProbe, Calibrated, Probe, Raw};

#[test]
fn a_probe_calibrates_then_reads_corrected_values() {
    AnyProbe::scenario(
        r"
        sut: { sensor: t1, offset: -0.5 }
        steps:
          - calibrate: 0.25
          - expect: { state: Calibrated, sensor: t1, offset: -0.25 }
          - read: 72.0
            out: { sensor: t1, celsius: 71.75 }
          - zero
        expect: { state: Calibrated, sensor: t1, offset: 0.0 }
        ",
    )
    .run();
}

#[each_file("tests/scenarios/probe")]
fn probe(s: Scenario<AnyProbe>) {
    s.run();
}

#[test]
fn a_trim_too_large_is_refused_and_the_probe_stays_calibrated() {
    AnyProbe::scenario(
        r"
        sut: { sensor: t1, offset: 0.0 }
        steps:
          - calibrate: 0.5
          - trim: 2.0
            expect_error: { TooLarge: { delta: 2.0, limit: 1.0 } }
          - trim: 0.25
            out: 0.75
        expect: { state: Calibrated, offset: 0.75, .. }
        ",
    )
    .run();
}

#[test]
fn a_start_built_in_code_starts_in_its_own_state() {
    let calibrated: Probe<Calibrated> = Probe::new("t2", 1.0).calibrate(-1.0);
    AnyProbe::scenario(
        r"
        steps:
          - zero
        expect: { state: Calibrated, sensor: t2, offset: 0.0 }
        ",
    )
    .with_sut(calibrated)
    .run();
}

#[test]
fn a_verb_of_another_state_is_a_load_error_naming_both() {
    let f = AnyProbe::scenario(
        r"
        sut: { sensor: t1, offset: -0.5 }
        steps:
          - read: 72.0
          - calibrate: 0.25
        ",
    )
    .try_run()
    .unwrap_err();
    expect(&f.to_string()).contains_substring("at steps[0] `read`: `read` is not a verb of state Raw (reached by the start); it is a verb of Calibrated");
}

#[test]
fn an_argument_of_the_wrong_type_for_the_state_reached_is_a_load_error() {
    let f = AnyProbe::scenario(
        r"
        sut: { sensor: t1, offset: -0.5 }
        steps:
          - calibrate: 0.25
          - read: warm
        ",
    )
    .try_run()
    .unwrap_err();
    expect(&f.to_string()).contains_substring("at steps[1] `read`, in state Calibrated: invalid type: string \"warm\", expected f64");
}

#[test]
fn a_state_is_still_its_own_type() {
    let raw: Probe<Raw> = Probe::new("t3", 0.5);
    expect(&AnyProbe::from(raw)).is("{ state: Raw, sensor: t3, offset: 0.5 }");
}
