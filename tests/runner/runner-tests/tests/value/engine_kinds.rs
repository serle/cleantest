//! Lines that name what differs when the text alone would read the same.
use std::collections::BTreeMap;

use cleantest::prelude::*;
use serde::Deserialize;

use crate::support::caught;

#[test]
fn a_kind_mismatch_names_both_kinds() {
    let f = caught(|| {
        expect(&String::from("42")).is("42");
    });
    expect(&f).contains_substring(r#"expected the int 42, got the string "42" (YAML reads 42 as an int; for the text, quote it: '42')"#);
    let f = caught(|| {
        expect(&String::from("null")).is("null");
    });
    expect(&f).contains_substring(r#"expected null, got the string "null" (YAML reads null as null; for the text, quote it: 'null')"#);
    let f = caught(|| {
        expect(&String::from("1.10")).is("1.10");
    });
    expect(&f).contains_substring(r#"expected the float 1.1, got the string "1.10" (YAML reads 1.10 as a float; for the text, quote it: '1.10')"#);
}

#[test]
fn nan_has_one_spelling_and_a_hint() {
    let f = caught(|| {
        expect(&f64::NAN).eq(f64::NAN);
    });
    expect(&f).contains_substring("expected == NaN, got NaN (NaN equals nothing: use `.is_nan()`)");
    expect(&f64::NAN).is_nan();
}

#[test]
fn contains_on_a_string_names_contains_substring() {
    let f = caught(|| {
        expect(&String::from("hello world")).contains("world");
    });
    expect(&f).contains_substring(r#"; a substring is `.contains_substring("world")`"#);
}

#[test]
fn any_and_all_name_the_operators_to_write() {
    let f = caught(|| {
        expect(&3).is("{ $any: [1, 3] }");
    });
    expect(&f).contains_substring("`$any` is not an operator; write `$any_of: [..]` (one of these matches) or `$anything: true` (any value)");
    let f = caught(|| {
        expect(&3).is("{ $all: [{ $gt: 1 }] }");
    });
    expect(&f).contains_substring("`$all` is not an operator; write `$all_of: [..]` (every one of these matches)");
}

#[test]
fn a_size_against_an_integer_is_a_number_line() {
    #[derive(Report)]
    struct R {
        len: u64,
    }
    let f = caught(|| {
        expect(&R { len: 1 << 20 }).at("len").is("2m");
    });
    expect(&f).contains_substring("expected 2m, got 1048576 (1m)");
    expect(&f.contains("the string")).eq(false);
}

#[test]
fn a_size_shows_the_actual_in_its_unit() {
    let f = caught(|| {
        expect(&(16u64 << 20)).is("18m");
    });
    expect(&f).contains_substring("expected 18m, got 16777216 (16m)");
    let f = caught(|| {
        expect(&((16u64 << 20) + 1)).is("18m");
    });
    expect(&f).contains_substring("expected 18m, got 16777217 (about 16.0m)");
    let f = caught(|| {
        expect(&(16u64 << 20)).is("18MiB");
    });
    expect(&f).contains_substring("expected 18MiB, got 16777216 (16MiB)");
}

/// A unit slip (`64m` for `64k`) shows as one, the actual in the largest unit it
/// is a whole number of.
#[test]
fn a_size_hint_uses_the_unit_that_divides() {
    let f = caught(|| {
        expect(&65536u64).is("64m");
    });
    expect(&f).contains_substring("expected 64m, got 65536 (64k)");
    let f = caught(|| {
        expect(&(2u64 << 30)).is("18m");
    });
    expect(&f).contains_substring("expected 18m, got 2147483648 (2g)");
    let f = caught(|| {
        expect(&0u64).is("18m");
    });
    expect(&f).contains_substring("expected 18m, got 0 (0m)");
    let f = caught(|| {
        expect(&1000u64).is("1k");
    });
    expect(&f).contains_substring("expected 1k, got 1000 (about 1.0k)");
}

#[test]
fn a_seed_on_a_type_that_reads_none_is_a_load_error() {
    let f = programs::watchlist::Watchlist::scenario("sut: { capacity: 1 }\nseed: 7\nexpect: { capacity: 1, .. }")
        .try_run()
        .unwrap_err()
        .to_string();
    expect(&f).contains_substring("seed: Watchlist reads no seed (write `#[sut(seed = field)]`, or `const SEED` on a hand `impl Sut`)");
}

/// A plain serde type: no `deny_unknown_fields`.
#[derive(Deserialize, Report)]
struct Plain {
    capacity: u32,
}

#[sut]
impl Plain {
    #[verb]
    pub fn grow(&mut self) {
        self.capacity += 1;
    }
}

#[test]
fn a_misspelt_key_under_sut_or_types_is_a_load_error() {
    let f = Plain::scenario(
        "sut: { capacity: 1, capasity: 3 }
expect: { capacity: 1 }",
    )
    .try_run()
    .unwrap_err()
    .to_string();
    expect(&f).contains_substring("sut.capasity: Plain has no field `capasity` (its `Deserialize` would ignore it)");
    let msg = caught(|| {
        let s = Scenario::from_yaml("types: { p: { capacity: 1, capasity: 3 } }");
        let p: Plain = s.build("p");
        s.expect(&p.capacity).eq(1);
    });
    expect(&msg).contains_substring("types.p.capasity: Plain has no field `capasity`");
}

#[derive(Report)]
enum Leg {
    Filled { qty: u32 },
    Resting,
}

/// On a map, `contains` and `each` read the values (not googletest's (key, value) pairs), and
/// `$variant` names a variant inside `$each` with no map around it (the twins).
#[test]
fn a_maps_values_are_its_items_and_a_variant_fits_inside_each() {
    let mut legs = BTreeMap::new();
    legs.insert("near", 5000);
    legs.insert("far", 5100);
    expect(&legs).contains(5100).each(m::ge(5000));
    expect(&legs).at("far").eq(5100);
    let fills = vec![Leg::Filled { qty: 1 }, Leg::Filled { qty: 2 }];
    expect(&fills).is("{ $each: { $variant: Filled } }");
    expect(&fills).each(m::variant("Filled"));
    let f = caught(|| {
        expect(&vec![Leg::Filled { qty: 1 }, Leg::Resting]).is("{ $each: { $variant: Filled } }");
    });
    expect(&f).contains_substring("[1]: expected variant Filled, got Resting");
}
