//! P4: a refusal is matched by its variant and the fields that matter; every invariant in the
//! type's own table is checked after every step.
use cleantest::{FailureKind, prelude::*};
use programs::bank::Bank;

#[test]
fn a_reading_out_of_range_is_refused_with_the_reading() {
    Bank::scenario(
        r"
        sut: { min: -40.0, max: 125.0 }
        steps:
          - read: { sensor: t1, celsius: 21.5 }
          - read: { sensor: t2, celsius: 140.0 }
            expect_error: { OutOfRange: { sensor: t2, celsius: 140.0, .. } }
        expect: { accepted: 1, .. }
        ",
    )
    .run();
}

#[test]
fn an_invariant_is_checked_after_every_step_even_a_refused_one() {
    let f = Bank::scenario(
        r"
        sut: { min: 10.0, max: -10.0 }
        steps:
          - read: { sensor: t1, celsius: 0.0 }
            expect_error: { OutOfRange: { .. } }
        ",
    )
    .try_run()
    .unwrap_err();
    expect(&f.kind()).eq(FailureKind::Invariant);
    expect(&f.to_string()).contains_substring("invariant range_is_ordered broke: min 10 > max -10");
}

#[test]
fn invariants_narrows_the_set_or_opts_out() {
    let broken = "sut: { min: 10.0, max: -10.0 }\nsteps:\n  - read: { sensor: t1, celsius: 0.0 }\n    expect_error: { OutOfRange: { .. } }\n";
    Bank::scenario(&format!("{broken}invariants: none\n")).run();
    let f = Bank::scenario(&format!("{broken}invariants: [range_is_ordered]\n")).try_run().unwrap_err();
    expect(&f.kind()).eq(FailureKind::Invariant);
    let f = Bank::scenario(&format!("{broken}invariants: []\n")).try_run().unwrap_err();
    expect(&f.to_string()).contains_substring("invariants: an empty list; every invariant of the type is checked by default: to check none, write `invariants: none`");
}
