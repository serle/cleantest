//! One engine. Every operator, from Rust and from YAML, gives the same verdict and
//! the same report line; and the seven table rows, each pinned.
use std::time::Duration;

use cleantest::{Bytes, Expect, Report, Scenario, expect, m};
use programs::book::{Fill, OnTick, OrderBook, QuoteRefused};

use crate::support::panic_text;

/// The difference lines of a failed check, without the report's frame; `None`: it passed.
fn lines(f: impl FnOnce()) -> Option<String> {
    let msg = panic_text(f)?;
    let body: Vec<&str> = msg.lines().skip_while(|l| !l.starts_with("failed:")).skip(1).take_while(|l| !l.starts_with("reproduce:")).collect();
    Some(body.join("\n"))
}

/// The Rust chain and its YAML twin on one value: (rust, yaml) outcomes.
fn pair<T: Report + ?Sized>(v: &T, rust: impl FnOnce(Expect<'_, T>) -> Expect<'_, T>, yaml: &str) -> (Option<String>, Option<String>) {
    let r = lines(|| {
        let _ = rust(expect(v));
    });
    let y = lines(|| {
        let _ = expect(v).is(yaml);
    });
    (r, y)
}

/// Same verdict, same line, and the verdict is `pass`.
#[track_caller]
fn same<T: Report + ?Sized>(v: &T, rust: impl FnOnce(Expect<'_, T>) -> Expect<'_, T>, yaml: &str, pass: bool) -> Option<String> {
    let (r, y) = pair(v, rust, yaml);
    assert_eq!(r, y, "Rust and `{yaml}` disagree");
    assert_eq!(r.is_none(), pass, "`{yaml}`: expected {}, got {r:?}", if pass { "a pass" } else { "a failure" });
    r
}

#[test]
#[cfg_attr(miri, ignore = "under Miri a chain is labelled file:line:col, so a Rust line and its YAML twin differ by label")]
fn every_operator_one_verdict_one_line() {
    let fills = [Fill { price: 12.15, qty: 2, seq: 1 }, Fill { price: 12.20, qty: 1, seq: 2 }];
    let v = 5u32;
    let mut seen = vec![];
    let mut note = |l: Option<String>| seen.extend(l);
    note(same(&v, |e| e.eq(5), "{ $eq: 5 }", true));
    note(same(&v, |e| e.eq(6), "{ $eq: 6 }", false));
    note(same(&v, |e| e.ne(5), "{ $ne: 5 }", false));
    note(same(&v, |e| e.lt(5), "{ $lt: 5 }", false));
    note(same(&v, |e| e.le(5), "{ $le: 5 }", true));
    note(same(&v, |e| e.gt(7), "{ $gt: 7 }", false));
    note(same(&v, |e| e.ge(5.0), "{ $ge: 5.0 }", true));
    note(same(&v, |e| e.ge(5.5), "{ $ge: 5.5 }", false));
    note(same(&12.12, |e| e.near(12.1, 0.05), "{ $near: [12.1, 0.05] }", true));
    note(same(&12.2, |e| e.near(12.1, 0.05), "{ $near: [12.1, 0.05] }", false));
    note(same(&v, |e| e.one_of([1, 2]), "{ $one_of: [1, 2] }", false));
    note(same(&v, |e| e.none_of([5]), "{ $none_of: [5] }", false));
    let sym = "SPXW 241220C05000000";
    note(same(sym, |e| e.matches_regex("SPXW"), "{ $matches_regex: SPXW }", false));
    note(same(sym, |e| e.contains_substring("C05"), "{ $contains_substring: C05 }", true));
    note(same(sym, |e| e.contains_substring("P05"), "{ $contains_substring: P05 }", false));
    note(same(sym, |e| e.starts_with("SPX "), "{ $starts_with: 'SPX ' }", false));
    note(same(sym, |e| e.ends_with("000"), "{ $ends_with: '000' }", true));
    let strikes = vec![4950, 5000, 5050];
    note(same(&strikes, |e| e.contains(5100), "{ $contains: 5100 }", false));
    note(same(&strikes, |e| e.superset_of([5100]), "{ $superset_of: [5100] }", false));
    note(same(&strikes, |e| e.subset_of([5000]), "{ $subset_of: [5000] }", false));
    note(same(
        &strikes,
        |e| e.unordered_elements_are([5050, 4950, 5000]),
        "{ $unordered_elements_are: [5050, 4950, 5000] }",
        true,
    ));
    note(same(&strikes, |e| e.unordered_elements_are([5050, 4950]), "{ $unordered_elements_are: [5050, 4950] }", false));
    note(same(&strikes, |e| e.each(m::gt(4975)), "{ $each: { $gt: 4975 } }", false));
    note(same(&strikes, |e| e.len(2), "{ $len: 2 }", false));
    note(same(&strikes, |e| e.len(m::ge(3)), "{ $len: { $ge: 3 } }", true));
    note(same(&strikes, |e| e.is_empty(), "{ $is_empty: true }", false));
    note(same(&vec![5050, 4950], |e| e.is_sorted(), "{ $is_sorted: true }", false));
    note(same(&vec![5050, 5050], |e| e.all_unique(), "{ $all_unique: true }", false));
    note(same(&Bytes(&[0xde, 0xad]), |e| e.hex("dead"), "{ $hex: dead }", true));
    note(same(&Bytes(&[0xde, 0xad]), |e| e.hex("beef"), "{ $hex: beef }", false));
    note(same(&v, |e| e.has_type("string"), "{ $type: string }", false));
    let refusal = QuoteRefused::Crossed { bid: 1.0, ask: 1.0 };
    note(same(&refusal, |e| e.variant("Locked"), "{ $variant: Locked }", false));
    note(same(&Some(12.1), |e| e.some(m::lt(12)), "{ $some: { $lt: 12 } }", false));
    note(same(&Some(1), |e| e.none(), "null", false));
    let placed: Result<u32, String> = Ok(7);
    note(same(&placed, |e| e.ok(8), "{ Ok: 8 }", false));
    note(same(&placed, |e| e.err("full"), "{ Err: full }", false));
    note(same(&5.0, |e| e.is_nan(), "{ $is_nan: true }", false));
    note(same(&f64::INFINITY, |e| e.is_finite(), "{ $is_finite: true }", false));
    note(same(&v, |e| e.not(m::eq(5)), "{ $not: { $eq: 5 } }", false));
    note(same(&v, |e| e.any_of([m::lt(1), m::gt(9)]), "{ $any_of: [{ $lt: 1 }, { $gt: 9 }] }", false));
    note(same(&v, |e| e.all_of([m::gt(1), m::gt(9)]), "{ $all_of: [{ $gt: 1 }, { $gt: 9 }] }", false));
    note(same(&v, |e| e.anything(), "{ $anything: true }", true));
    note(same(&fills[0], |e| e.absent("price"), "{ price: { $absent: true }, .. }", false));
    note(same(&Duration::from_millis(250), |e| e.lt(Duration::from_millis(200)), "{ $lt: 200ms }", false));
    note(same(&Duration::from_millis(250), |e| e.eq("250ms"), "{ $eq: 250ms }", true));
    // `.is` (a YAML literal) is the YAML side itself; `$ref` and `$satisfies` need a scenario.
    assert!(seen.len() > 30, "{seen:?}");
}

/// `$satisfies` and `$ref`: the Rust chain and the YAML in one scenario, the same lines.
#[test]
fn satisfies_and_ref_one_line() {
    let r = lines(|| {
        let s = Scenario::from_yaml("checks: { a: { $satisfies: { on_tick: 0.05 } }, b: { $satisfies: price_time_ordered } }\ntypes: { limit: 12.15 }").matchers_of::<OrderBook>();
        let v = 12.12;
        let swept = vec![Fill { price: 12.30, qty: 1, seq: 1 }, Fill { price: 12.20, qty: 1, seq: 2 }];
        s.expect(&v).satisfies_with(OnTick, 0.05).le(s.get("limit"));
        s.check("a", &v);
        s.expect(&swept).satisfies(programs::book::PriceTimeOrdered);
        s.check("b", &swept);
        s.expect(&12.2).le(s.get("limit"));
    })
    .expect("fails");
    let body: Vec<&str> = r.lines().collect();
    let after = |l: &str| l.split_once(": ").map(|(_, r)| r.to_owned()).unwrap_or_default();
    // [0] Rust on_tick, [1] YAML on_tick; then the block lines of the two price_time_ordered.
    assert_eq!(after(body[0]), after(body[1]), "{r}");
    let rust_b: Vec<&str> = body[2..5].to_vec();
    let yaml_b: Vec<&str> = body[5..8].to_vec();
    assert_eq!(after(rust_b[0]), after(yaml_b[0]), "{r}");
    assert_eq!(rust_b[1..], yaml_b[1..], "{r}");
    assert_eq!(after(body[8]), "expected <= 12.15 (limit), got 12.2", "{r}");
}

/// The seven rows: each pinned to its one meaning, from both sides.
#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn the_seven_rows_mean_one_thing_from_both_sides() {
    // 1. `5.0f64`: an integer equals an integral float.
    same(&5.0f64, |e| e.eq(5), "{ $eq: 5 }", true);
    same(&5.0f64, |e| e.eq(5), "5", true);
    // 2. `5u32` against `5.0`.
    same(&5u32, |e| e.eq(5.0), "5.0", true);
    same(&5u32, |e| e.eq(5.0), "{ $eq: 5.0 }", true);
    // 3. `vec![5.0]` contains 5.
    same(&vec![5.0], |e| e.contains(5), "{ $contains: 5 }", true);
    // 4. NaN equals nothing, a NaN included: one line from both sides.
    let l = same(&f64::NAN, |e| e.eq(f64::NAN), "{ $eq: .nan }", false);
    assert_eq!(l.as_deref(), Some("  v: expected == NaN, got NaN (NaN equals nothing: use `.is_nan()`)"));
    // 5. a size string read by the actual's type, in a list operand and alone.
    same(&65536u64, |e| e.one_of(["64k"]), "{ $one_of: [64k] }", true);
    same(&65536u64, |e| e.eq("64k"), "{ $eq: 64k }", true);
    // 6. a duration string, the same.
    same(&Duration::from_millis(250), |e| e.one_of(["250ms"]), "{ $one_of: [250ms] }", true);
    same(&Duration::from_millis(250), |e| e.eq("250ms"), "{ $eq: 250ms }", true);
    // 7. `..` is the rest marker only in YAML source: a Rust string `".."` is a string.
    let abc = vec!["a", "b", "c"];
    let r = lines(|| {
        let _ = expect(&abc).one_of([vec!["a", ".."]]);
    });
    assert_eq!(r.as_deref(), Some("  abc: expected one of [[a, ..]], got [a, b, c]"));
    assert_eq!(
        lines(|| {
            let _ = expect(&abc).is("{ $one_of: [[a, ..]] }");
        }),
        None,
        "a YAML `..` is the marker"
    );
}

/// A string's `.len` is its bytes, as `str::len`; its characters are `.char_count`. The
/// argument-free `.is_some()`, `.is_ok()` and `.is_err()` are `$anything` inside the variant.
/// `$sorted` and `$unique` name the check (`$is_sorted`, `$all_unique`) when written.
#[test]
#[cfg_attr(miri, ignore = "under Miri a chain is labelled file:line:col, so a Rust line and its YAML twin differ by label")]
fn len_counts_bytes_char_count_counts_characters_and_the_argument_free_variants() {
    let s = "Ω5000";
    expect(&s.len()).eq(6);
    same(&s, |e| e.len(6), "{ $len: 6 }", true);
    same(&s, |e| e.char_count(5), "{ $char_count: 5 }", true);
    let l = same(&s, |e| e.len(5), "{ $len: 5 }", false).unwrap_or_default();
    expect(&l).contains_substring("expected length 5, got 6");
    same(&Some(4950u32), |e| e.is_some(), "{ $some: { $anything: true } }", true);
    same(&None::<u32>, |e| e.is_some(), "{ $some: { $anything: true } }", false);
    same(&Ok::<u32, String>(1), |e| e.is_ok(), "{ Ok: { $anything: true } }", true);
    same(&Err::<u32, String>("full".into()), |e| e.is_err(), "{ Err: { $anything: true } }", true);
    same(&Ok::<u32, String>(1), |e| e.is_err(), "{ Err: { $anything: true } }", false);
    let r = lines(|| {
        let _ = expect(&vec![1, 2]).is("{ $sorted: true }");
    })
    .unwrap_or_default();
    expect(&r).contains_substring("`$sorted` is not an operator; write `$is_sorted: true` (std's `is_sorted`: a check, not a sort)");
}
