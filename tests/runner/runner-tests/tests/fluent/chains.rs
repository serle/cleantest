//! One fluent chain, each method the twin of the YAML operator of the
//! same name on one engine. Every matcher passes once, and fails once with its report line.
use std::panic::{UnwindSafe, catch_unwind, set_hook, take_hook};

use cleantest::{Bytes, expect, m};
use programs::book::{Fill, Quote};

use crate::support::payload_text;

/// The report a failing check panics with.
fn report<R>(f: impl FnOnce() -> R + UnwindSafe) -> String {
    let prev = take_hook();
    set_hook(Box::new(|_| {}));
    // The chain reports when it is dropped, inside the closure's frame.
    let r = catch_unwind(|| drop(f()));
    set_hook(prev);
    match r {
        Ok(()) => String::from("<passed>"),
        Err(p) => payload_text(&*p),
    }
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn comparisons_and_near() {
    let q = Quote { bid: 12.10, ask: 12.30 };
    expect(&q.bid).gt(12).lt(q.ask).le(12.10).ge(12.10).ne(0).eq(12.10).near(12.12, 0.05);
    let r = report(|| expect(&q.ask).lt(q.bid).near(12.0, 0.01));
    assert!(r.contains("q.ask: expected < 12.1, got 12.3"), "{r}");
    assert!(r.contains("q.ask: expected near 12.0 ± 0.01, got 12.3"), "{r}");
    assert!(r.contains("failed: a value differs from its expectation (and 1 more)"), "every failing matcher is reported: {r}");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn equality_one_of_none_of() {
    let right = "Call";
    expect(&right).eq("Call").one_of(["Call", "Put"]).none_of(["Straddle"]);
    let r = report(|| expect(&right).one_of(["Put"]));
    assert!(r.contains("right: expected one of [Put], got Call"), "{r}");
    let r = report(|| expect(&right).ne("Call"));
    assert!(r.contains("right: expected != Call, got Call"), "{r}");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn strings_and_matches_regex() {
    let symbol = "SPXW 250117C05000000";
    expect(&symbol).starts_with("SPXW").ends_with("000").contains_substring("C0500").matches_regex(r"SPXW? \d{6}[CP]\d{8}");
    let r = report(|| expect(&symbol).matches_regex(r"SPX \d{6}"));
    assert!(r.contains(r"symbol: expected a string matching /SPX \d{6}/, got SPXW 250117C05000000"), "{r}");
    let r = report(|| expect(&symbol).starts_with("NDX").contains_substring("P05"));
    assert!(r.contains("symbol: expected a string starting with \"NDX\""), "{r}");
    assert!(r.contains("symbol: expected a string containing \"P05\""), "{r}");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn collection_matchers_chain() {
    let strikes = vec![4950, 5000, 5050];
    expect(&strikes)
        .len(3)
        .len(m::ge(2))
        .contains(5000)
        .contains(m::gt(5040))
        .superset_of([5000, 4950])
        .subset_of([4900, 4950, 5000, 5050]);
    expect(&strikes)
        .unordered_elements_are([5050, 4950, 5000])
        .is_sorted()
        .all_unique()
        .each(m::gt(4900))
        .not(m::is_empty());
    expect(&Vec::<u32>::new()).is_empty();
    let r = report(|| expect(&strikes).len(2).superset_of([5100]).subset_of([5000]));
    assert!(r.contains("strikes: expected length 2, got 3 ([4950, 5000, 5050])"), "{r}");
    assert!(r.contains("strikes: expected a superset of [5100], got [4950, 5000, 5050] (missing: 5100)"), "{r}");
    assert!(r.contains("strikes: expected a subset of [5000], got [4950, 5000, 5050] (not in it: 4950, 5050)"), "{r}");
    let fills = vec![Fill { price: 12.20, qty: 2, seq: 1 }, Fill { price: 12.15, qty: 1, seq: 2 }];
    let r = report(|| expect(&fills).each(m::is("{ price: { $le: 12.15 }, .. }")).is_sorted());
    assert!(r.contains("fills[0].price: expected <= 12.15, got 12.2"), "each item is its own line: {r}");
    let r = report(|| expect(&strikes).contains(5100).all_unique().not(m::len(3)));
    assert!(r.contains("strikes: expected containing 5100"), "{r}");
    assert!(r.contains("strikes: expected not length 3"), "{r}");
    let r = report(|| expect(&[3, 1, 3]).is_sorted().all_unique().unordered_elements_are([1, 3]));
    assert!(r.contains("[3, 1, 3]: expected sorted, got [3, 1, 3]"), "{r}");
    assert!(r.contains("[3, 1, 3]: expected all unique, got [3, 1, 3]"), "{r}");
    assert!(r.contains("[3, 1, 3]: expected the items [1, 3] in any order"), "{r}");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn option_and_result() {
    let best_bid: Option<f64> = Some(12.10);
    let no_ask: Option<f64> = None;
    expect(&best_bid).some(m::gt(12)).some(m::anything());
    expect(&no_ask).none();
    let placed: Result<u32, String> = Ok(7);
    let rejected: Result<u32, String> = Err("crossed".into());
    expect(&placed).ok(7).ok(m::anything());
    expect(&rejected).err(m::contains_substring("cross"));
    let r = report(|| expect(&no_ask).some(m::anything()));
    assert!(r.contains("no_ask: expected Some(anything), got null"), "{r}");
    let r = report(|| expect(&best_bid).none().some(m::lt(12)));
    assert!(r.contains("best_bid: expected null, got 12.1"), "{r}");
    assert!(r.contains("best_bid: expected < 12, got 12.1"), "{r}");
    let r = report(|| expect(&rejected).ok(m::anything()));
    // A wrong variant is one difference, with no `..` hint.
    assert!(r.contains("failed: a value differs from its expectation\n  rejected: expected Ok(anything), got Err(crossed)\n"), "{r}");
    assert!(!r.contains("end the map with"), "{r}");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn numbers_nan_finite() {
    let iv = f64::NAN;
    let mid = 12.2;
    expect(&iv).is_nan().not(m::is_finite());
    expect(&mid).is_finite().not(m::is_nan());
    let r = report(|| expect(&mid).is_nan());
    assert!(r.contains("mid: expected NaN, got 12.2"), "{r}");
    let r = report(|| expect(&iv).is_finite());
    assert!(r.contains("iv: expected a finite number, got NaN"), "{r}");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn partial_is_at_variant_absent_type_any() {
    let fills = vec![Fill { price: 12.15, qty: 2, seq: 1 }, Fill { price: 12.20, qty: 1, seq: 2 }];
    expect(&fills).is("[{ price: 12.15, .. }, ..]").at("[1].price").ge(12.2);
    expect(&fills[0]).is("{ price: 12.15, qty: 2, seq: 1 }").absent("venue").has_type("map").anything();
    let r = report(|| expect(&fills).at("[1].price").le(12.15));
    assert!(r.contains("fills[1].price: expected <= 12.15, got 12.2"), "{r}");
    let r = report(|| expect(&fills[0]).is("{ price: 12.15 }"));
    assert!(r.contains("fills[0].qty: expected nothing, got 2 (add it, or end the map with `..`)"), "exact without `..`: {r}");
    let r = report(|| expect(&fills).at("[2].price").anything());
    assert!(r.contains("fills[2].price: expected a value, got nothing"), "{r}");
    let refusal = programs::book::QuoteRefused::Crossed { bid: 1.0, ask: 1.0 };
    expect(&refusal).variant("Crossed");
    let r = report(|| expect(&refusal).variant("Locked"));
    assert!(r.contains("refusal: expected variant Locked, got { Crossed: { bid: 1.0, ask: 1.0 } }"), "{r}");
    let r = report(|| expect(&fills[0]).absent("qty").has_type("list"));
    assert!(r.contains("fills[0].qty: expected absent, got 2"), "{r}");
    assert!(r.contains("fills[0]: expected type list"), "{r}");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn any_of_all_of_hex() {
    let qty = 7u32;
    expect(&qty).any_of([m::lt(1), m::gt(5)]).all_of([m::gt(5), m::lt(10)]);
    let r = report(|| expect(&qty).any_of([m::lt(1), m::gt(9)]).all_of([m::gt(5), m::lt(6)]));
    assert!(r.contains("qty: expected any of [< 1, > 9], got 7"), "{r}");
    assert!(r.contains("qty: expected < 6 (in all of), got 7"), "{r}");
    let frame = Bytes(&[0xde, 0xad]);
    expect(&frame).hex("dead");
    let r = report(|| expect(&frame).hex("beef"));
    assert!(r.contains("frame: expected hex beef"), "{r}");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn a_rustfmt_wrapped_call_is_labelled_whole() {
    let q = Quote { bid: 12.10, ask: 12.30 };
    let r = report(|| {
        expect(&q.ask).lt(q.bid);
    });
    assert!(r.contains("q.ask: expected < 12.1, got 12.3"), "{r}");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn a_chain_with_no_matcher_fails() {
    let q = 1u32;
    #[expect(unused_must_use, reason = "the fixture forgets its matcher on purpose")]
    let r = report(|| {
        expect(&q);
    });
    assert!(r.contains("q: `expect(..)` has no matcher, so it checks nothing"), "{r}");
}

#[test]
fn every_operator_has_its_yaml_twin() {
    let strikes = vec![4950, 5000, 5050];
    expect(&strikes).is(
        "{ $len: 3, $contains: 5000, $superset_of: [5000], $subset_of: [4950, 5000, 5050, 5100], $is_sorted: true, $all_unique: true, $each: { $gt: 4900 }, $unordered_elements_are: [5050, 5000, 4950] }",
    );
    expect(&"SPXW 250117C05000000").is(r#"{ $starts_with: SPXW, $ends_with: "000", $contains_substring: C05, $matches_regex: 'SPXW \d{6}C\d{8}' }"#);
    expect(&12.12).is("{ $near: [12.1, 0.05], $gt: 12, $lt: 13, $is_finite: true, $not: { $is_nan: true }, $any_of: [{ $lt: 1 }, { $gt: 2 }] }");
    expect(&Some(3)).is("{ $some: { $ge: 3 } }");
}
