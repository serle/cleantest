//! P6 in each form: plain asserts, fluent checks in a plain test, and steps in code
//! with named checks; the verb-checked form is `p6_typestate.rs`.
use cleantest::{Scenario, expect};
use programs::probe::{Probe, Raw};

#[test]
fn p6_plain_asserts() {
    let mut probe = Probe::new("t1", -0.5).calibrate(0.25);
    assert_eq!(probe.offset(), -0.25);
    assert_eq!(probe.read(72.0).celsius(), 71.75);
    probe.zero();
    assert_eq!(probe.offset(), 0.0);
}

#[test]
fn p6_fluent() {
    let mut probe = Probe::new("t1", -0.5).calibrate(0.25);
    expect(&probe).is("{ sensor: t1, offset: -0.25 }");
    expect(&probe.read(72.0)).is("{ sensor: t1, celsius: 71.75 }");
    probe.zero();
    expect(&probe).is("{ sensor: t1, offset: 0.0 }");
}

#[test]
fn p6_free_form() {
    let s = Scenario::from_yaml(
        r"
        sut: { sensor: t1, offset: -0.5 }
        checks:
          calibrated: { sensor: t1, offset: -0.25 }
          reading: { sensor: t1, celsius: 71.75 }
          zeroed: { sensor: t1, offset: 0.0 }
        ",
    );
    let probe: Probe<Raw> = s.sut();
    let mut probe = probe.calibrate(0.25);
    s.check("calibrated", &probe);
    s.check("reading", &probe.read(72.0));
    probe.zero();
    s.check("zeroed", &probe);
}
