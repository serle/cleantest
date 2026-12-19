//! `Probe<Raw>` becomes `Probe<Calibrated>`, and the steps are
//! still data. `#[sut(states = [Raw, Calibrated])]` on the struct writes `AnyProbe`, the probe in
//! either state; `#[sut(state)]` on each state's impl block makes its `#[verb]` methods that
//! state's verbs.
use cleantest::prelude::*;
use programs::probe::AnyProbe;

#[test]
fn a_probe_calibrates_then_reads() {
    AnyProbe::scenario(
        r"
        sut: { sensor: t1, offset: -0.5 }
        steps:
          - calibrate: 0.25
          - trim: 2.0
            expect_error: { TooLarge: { delta: 2.0, limit: 1.0 } }
          - read: 72.0
            out: { sensor: t1, celsius: 71.75 }
          - zero
        expect: { state: Calibrated, sensor: t1, offset: 0.0 }
        ",
    )
    .run();
}
