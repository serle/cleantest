//! `Invariants::verify`: the first broken invariant, by name, as a typed error.

use std::{format, string::String};

use crate::{BrokenInvariant, Detail, Invariant, Invariants};

struct Range {
    low: u32,
    high: u32,
}

fn ordered(r: &Range, why: Detail<'_>) -> bool {
    let ok = r.low <= r.high;
    if !ok {
        write!(why, "{} > {}", r.low, r.high);
    }
    ok
}

fn bounded(r: &Range, _: Detail<'_>) -> bool {
    r.high <= 100
}

impl Invariants for Range {
    const INVARIANTS: &'static [Invariant<Self>] = &[("ordered", ordered), ("bounded", bounded)];
}

#[test]
fn verify_names_the_first_broken_invariant_and_writes_its_reason() {
    let mut why = String::new();
    assert_eq!(Range { low: 1, high: 2 }.verify(&mut why), Ok(()));
    let broken = Range { low: 300, high: 200 }.verify(&mut why).expect_err("both invariants are broken");
    assert_eq!(broken, BrokenInvariant { name: "ordered" });
    assert_eq!(why, "300 > 200");
    assert_eq!(format!("{broken}"), "invariant `ordered` does not hold");
}
