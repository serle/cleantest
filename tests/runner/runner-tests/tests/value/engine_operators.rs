//! Googletest's names; a retired name, an unknown operator, and
//! `$anything`/`$absent` with a value are load errors naming the path and what to write.

use cleantest::{SutExt, expect, m, table};
use programs::book::OrderBook;

use crate::support::caught;

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn retired_and_unknown_operators_are_load_errors() {
    for (yaml, want) in [
        (
            "{ fills: { $is_empty: true }, .., bid: { $nan: true } }",
            "expect.bid.$nan: `$nan` is not an operator; googletest's name is `$is_nan`",
        ),
        ("{ fills: { $empty: true }, .. }", "expect.fills.$empty: `$empty` is not an operator; googletest's name is `$is_empty`"),
        ("{ bid: { $finite: true }, .. }", "expect.bid.$finite: `$finite` is not an operator; googletest's name is `$is_finite`"),
        (
            "{ bid: { $any: true }, .. }",
            "expect.bid.$any: `$any` is not an operator; write `$any_of: [..]` (one of these matches) or `$anything: true` (any value)",
        ),
        (
            "{ bid: { $anything: false }, .. }",
            "expect.bid.$anything: `$anything` takes no value (or `true`): it matches any value, so there is nothing to negate; a key that must be missing is `$absent`, not `false`",
        ),
        (
            "{ venue: { $absent: 1 }, .. }",
            "expect.venue.$absent: `$absent` takes no value (or `true`): it says the key is missing; a key that must be present is `$anything`, not `1`",
        ),
        ("{ bid: { $gte: 1 }, .. }", "expect.bid.$gte: unknown operator `$gte`; expected one of $eq, $ne, $lt"),
    ] {
        let r = caught(|| OrderBook::scenario(&format!("sut: {{}}\nexpect: {yaml}")).run());
        assert!(r.contains("failed: the scenario did not load\n"), "{r}");
        assert!(r.contains(want), "{want}\n{r}");
    }
    // In `.is`, the same names fail on their line.
    let r = caught(|| {
        expect(&5).is("{ $any: true }");
    });
    assert!(
        r.contains("  5: `$any` is not an operator; write `$any_of: [..]` (one of these matches) or `$anything: true` (any value)\n"),
        "{r}"
    );
    let r = caught(|| {
        expect(&5).is("{ $anything: false }");
    });
    assert!(r.contains("  5: `$anything` takes no value (or `true`), not `false`\n"), "{r}");
    // A table row's expectation is checked the same way.
    let r = caught(|| table(|n: u32| n, "- given: 1\n  expect: { $nan: true }"));
    assert!(r.contains("  rows[0].expect.$nan: `$nan` is not an operator; googletest's name is `$is_nan`\n"), "{r}");
}

#[test]
fn googletests_names_work() {
    expect(&Vec::<u32>::new()).is_empty().is("{ $is_empty: true }");
    expect(&f64::NAN).is_nan().is("{ $is_nan: true }");
    expect(&1.5).is_finite().is("{ $is_finite: true }").anything().is("{ $anything: true }").is("{ $anything: }");
    expect(&vec![1]).not(m::is_empty()).any_of([m::len(1), m::is_empty()]);
}
