//! A value against its expectation in three shapes: a refusal matched by its variant alone (or a
//! unit struct's name), a struct or enum value as the equality matcher in every matcher argument,
//! and a multi-line string compared line by line.

use cleantest::prelude::*;
use serde::Deserialize;

use crate::support::caught;

/// Why the book refused a strike.
#[derive(Debug, Report)]
pub enum Why {
    Full,
    Listed { strike: u32 },
}
/// A capped book of strikes.
#[derive(Debug, Deserialize, Report)]
pub struct Book {
    cap: usize,
    #[serde(default)]
    n: Vec<u32>,
}
#[sut]
impl Book {
    #[verb]
    pub fn add(&mut self, k: u32) -> Result<u32, Why> {
        if self.n.contains(&k) {
            return Err(Why::Listed { strike: k });
        }
        if self.n.len() == self.cap {
            return Err(Why::Full);
        }
        self.n.push(k);
        Ok(k)
    }
}

/// `{ V: { .. } }` is "variant `V`, any fields", zero included: it matches a unit
/// variant and a variant with fields alike, and refuses another variant.
#[test]
fn a_variant_with_any_fields_matches_a_unit_variant() {
    Book::scenario("sut: { cap: 1 }\nsteps:\n  - add: 1\n    out: 1\n  - add: 2\n    expect_error: { Full: { .. } }\n  - add: 1\n    expect_error: { Listed: { .. } }\n").run();
    let f = Book::scenario("sut: { cap: 1 }\nsteps:\n  - add: 1\n    out: 1\n  - add: 2\n    expect_error: { Listed: { .. } }\n")
        .try_run()
        .unwrap_err()
        .to_string();
    assert!(f.contains("steps[1].expect_error: expected Listed { .. }, got Full"), "{f}");
}

/// `$variant` under `expect_error:` is a load error naming the one form.
#[test]
fn the_variant_operator_under_expect_error_is_a_load_error() {
    let f = Book::scenario("sut: { cap: 1 }\nsteps:\n  - add: 1\n    out: 1\n  - add: 2\n    expect_error: { $variant: Full }\n")
        .try_run()
        .unwrap_err()
        .to_string();
    assert!(
        f.contains("steps[1].expect_error: a refusal by its variant alone is written `{ Full: { .. } }` (any fields, none included), not `$variant`"),
        "{f}"
    );
}

/// A send under a lease id the row no longer holds.
#[derive(Debug, Report)]
pub struct Gone;
/// A row that holds one lease id at a time.
#[derive(Debug, Deserialize, Report)]
pub struct Row {
    id: u32,
}
#[sut]
impl Row {
    #[verb]
    pub fn send(&mut self, id: u32) -> Result<(), Gone> {
        if id == self.id { Ok(()) } else { Err(Gone) }
    }
}

/// A unit struct reports as its name, as a unit variant does: `expect_error: Gone` matches it,
/// and `null` does not.
#[test]
fn a_unit_struct_refusal_matches_its_name() {
    Row::scenario("sut: { id: 2 }\nsteps:\n  - send: 2\n  - send: 1\n    expect_error: Gone\n").run();
    let f = Row::scenario("sut: { id: 2 }\nsteps:\n  - send: 1\n    expect_error: null\n").try_run().unwrap_err().to_string();
    assert!(f.contains("steps[0].expect_error: expected null, got the string \"Gone\""), "{f}");
}

/// A two-sided quote.
#[derive(Debug, Clone, PartialEq, Report)]
pub struct Quote {
    bid: f64,
    ask: f64,
}

/// A plain value is the equality matcher in every matcher argument, struct and enum
/// values included (`IntoExpectation`, any `Report`).
#[test]
#[cfg_attr(miri, ignore = "asserts the label read from the source; under Miri the label is `file:line:col`")]
fn a_struct_value_is_an_equality_matcher() {
    let q = Some(Quote { bid: 1.0, ask: 2.0 });
    expect(&q).some(Quote { bid: 1.0, ask: 2.0 });
    let quotes = vec![Quote { bid: 1.0, ask: 2.0 }, Quote { bid: 1.5, ask: 2.5 }];
    expect(&quotes).contains(Quote { bid: 1.5, ask: 2.5 }).not(m::contains(Quote { bid: 9.0, ask: 9.5 }));
    let r: Result<u32, Why> = Err(Why::Listed { strike: 5000 });
    expect(&r).err(Why::Listed { strike: 5000 });
    let f = caught(|| {
        expect(&q).some(Quote { bid: 1.0, ask: 2.5 });
    });
    assert!(f.contains("q: expected { bid: 1.0, ask: 2.5 }, got { bid: 1.0, ask: 2.0 }"), "{f}");
}

/// A multi-line string compares line by line; the report names the line and column and
/// prints the two lines one above the other.
#[test]
#[cfg_attr(miri, ignore = "asserts the label read from the source; under Miri the label is `file:line:col`")]
fn a_multi_line_string_names_the_line_that_differs() {
    let got = "floor 2.28   ok\n  delta  2.28\n  gamma  2.17\n  resolved: devlib".to_owned();
    let m = caught(|| {
        expect(&got).eq("floor 2.28   ok\n  delta  2.28\n  gamma  2.18\n  resolved: devlib");
    });
    assert!(
        m.contains("got: line 3 of 4, column 13: expected == \"  gamma  2.18\"\n                               got         \"  gamma  2.17\"\n"),
        "{m}"
    );
}
