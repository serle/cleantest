//! P6: a typestate probe driven in code. What a step returns is its `out:` (the calibrated
//! probe, the lent reading), exactly as in mode 1; a checkpoint compares the state handed to
//! `s.check`. A verb of no argument takes a closure of no argument.
use cleantest::Scenario;
use programs::probe::{Probe, Raw};

#[test]
fn a_probe_calibrates_then_reads_corrected_values() {
    let s = Scenario::from_yaml(
        r"
        sut: { sensor: t1, offset: -0.5 }
        steps:
          - calibrate: 0.25
            out: { sensor: t1, offset: -0.25 }
          - read: 72.0
            out: { sensor: t1, celsius: 71.75 }
          - zero
          - expect: { sensor: t1, offset: 0.0 }
        ",
    );
    let probe: Probe<Raw> = s.sut();
    let mut probe = s.step("calibrate", |delta| probe.calibrate(delta));
    s.step("read", |raw| probe.read(raw));
    s.step("zero", || probe.zero());
    s.checkpoint(&probe);
}
