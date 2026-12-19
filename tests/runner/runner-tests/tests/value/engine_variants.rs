//! A value checked for the wrong variant, a cell, a long list compared with `.eq`, and a chain
//! that checks nothing: each reported as one line the caller can act on, the
//! same through the Rust chain and the YAML twin.
use core::cell::{Cell, RefCell};

use cleantest::{FailureKind, expect, m, prelude::*};
use programs::watchlist::{Refused, Watchlist};

use crate::support::report;

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn a_wrong_variant_is_one_difference_in_rust() {
    let r: Result<u32, Refused> = Err(Refused::Full);
    let got = report(|| expect(&r).ok(7));
    expect(&got)
        .contains_substring("failed: a value differs from its expectation\n  r: expected Ok(7), got Err(Full)\n")
        .not(m::contains_substring("end the map with"));
    let ok: Result<u32, Refused> = Ok(3);
    let got = report(|| expect(&ok).err(m::starts_with("listed")));
    expect(&got).contains_substring("ok: expected Err(a string starting with \"listed\"), got Ok(3)\n");
    let listed: Result<u32, Refused> = Err(Refused::Listed { strike: 5000 });
    let got = report(|| expect(&listed).is_ok());
    expect(&got).contains_substring("listed: expected Ok(anything), got Err(Listed { strike: 5000 })\n");
    let got = report(|| expect(&listed).is("{ Ok: 1 }"));
    expect(&got).contains_substring("listed: expected Ok(1), got Err(Listed { strike: 5000 })\n");
}

#[test]
fn a_wrong_variant_is_one_difference_in_yaml() {
    let f = Watchlist::scenario("sut: { capacity: 1 }\nsteps:\n  - add: 5000\n  - add: 5000\n    expect_error: Full\n")
        .try_run()
        .unwrap_err();
    expect(&f.kind()).eq(FailureKind::Mismatch);
    expect(&f.to_string())
        .contains_substring("expected Full, got Listed { strike: 5000 }")
        .not(m::contains_substring("end the map with"));
    let f = Watchlist::scenario("sut: { capacity: 2 }\nsteps:\n  - add: 5000\n  - add: 5000\n    expect_error: { Full: { .. } }\n")
        .try_run()
        .unwrap_err();
    expect(&f.to_string()).contains_substring("expected Full { .. }, got Listed { strike: 5000 }");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn a_cell_reports_its_value_and_a_held_refcell_reports_borrowed() {
    let c = Cell::new(3_u32);
    expect(&c).eq(3);
    let r = RefCell::new(vec![1_u32, 2]);
    expect(&r).eq([1, 2]);
    let held = r.borrow_mut();
    let got = report(|| expect(&r).eq([1, 2]));
    expect(&got).contains_substring("r: expected == [1, 2], got <borrowed>");
    drop(held);
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn a_long_list_compared_with_eq_reports_the_items_that_differ() {
    let lines = ["libc.so.6 2.17 (needs 2.18)", "  alpha: ok", "  beta: ok", "  gamma: ok", "  delta: libc:newer"];
    let got = report(|| expect(&lines).eq(["libc.so.6 2.17 (needs 2.18)", "  alpha: ok", "  beta: ok", "  gamma: newer", "  delta: libc:newer"]));
    expect(&got)
        .contains_substring("failed: a value differs from its expectation\n  lines[3]: expected == '  gamma: newer', got '  gamma: ok'\n")
        .not(m::contains_substring("(and 1 more)"));
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn a_chain_with_no_matcher_checks_nothing() {
    let x = 3;
    let got = report(|| expect(&x));
    expect(&got).contains_substring("failed: the test never checked part of its scenario\n  x: `expect(..)` has no matcher");
}
