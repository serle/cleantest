# Scenarios

A *scenario* is the data of a test written as YAML: where it starts, what it does and what it
expects. The test is still a `#[test]` function. YAML holds the part that is easier to read as data
than as code, and Rust holds the rest.

<!-- diagram -->
```text
                        ┌───────────────── a test ─────────────────┐
                        │                                          │
                        │   data                     steps         │
   one case,            │   Rust                     Rust          │   expect(&value)
   nothing to declare   │                                          │
                        │                                          │
   data worth reading   │   YAML: types:, checks:    Rust          │   Scenario::from_yaml
                        │                                          │
   many inputs          │   YAML: one row a case     one function  │   table
                        │                                          │
   the order is         │   YAML: sut:, expect:      YAML: steps:  │   OrderBook::scenario
   the test             │                                          │
                        └──────────────────────────────────────────┘
```

This page has the second and third rows, and how to choose. The fourth row is
[Scripts](04-scripts.md).

## Which form to write

Three words first. The *SUT*, the system under test, is the value that a test drives, such as the
order book of [the first test](01-first-test.md). A *step* is one call on it. A test has its *steps
in code* when it makes the calls in Rust, and its *steps as data* when the YAML lists them and
cleantest makes them.

Start at the top, and stop at the first line that fits:

1. **One case.** Write `expect(&value)` ([Checking values](02-checking-values.md)).
2. **One case with data worth reading:** a book with six price levels, a long expected result. Steps
   in code, with the inputs and the expected values in YAML ([Test data from
   YAML](#test-data-from-yaml)).
3. **Many inputs of one function.** A table with a row for each ([Run many cases](#run-many-cases)).
4. **The order of the calls is the test.** Steps as data ([Scripts](04-scripts.md#make-a-type-scriptable)). The
   same works for a type whose steps change its Rust type ([Typestates](05-typestates.md)), and
   for several types at once ([Test several SUTs together](04-scripts.md#test-several-suts-together)). With two
   scripts or more, give each a file, and `#[each_file]` makes a test of each.
5. **As 4, but one step cannot be data,** because it takes a function, say. The YAML lists the
   steps, and the test performs each one in Rust ([Perform listed steps in
   code](04-scripts.md#perform-listed-steps-in-code)).

YAML pays for itself with many cases, or with data that a reviewer should read. It does not make a
small test shorter. Here are two programs tested in each form, in lines from the signature to the
closing brace:

| Program | Plain asserts | `expect` | Test data in YAML | Listed steps in code | Steps as data |
|---|---|---|---|---|---|
| P1, an alarm that sounds at most once in a window of time | 7 | 7 | 17 | | |
| P6, a probe that must be calibrated before it reads | 7 | 7 | 17 | 19 | 15 |

A type of another crate may have no `Report`, and then `expect` cannot check it. Check what it
prints, `expect(&x.to_string())`, or use `assert_eq!`.

## Test data from YAML

`types:` names the inputs, and `checks:` names the expected values. The test makes the calls:

<!-- file: tests/runner/runner-tests/tests/guide_test_data.rs -->
```rust
//! The starting values and the expected ones are data;
//! the steps stay Rust.
use cleantest::prelude::*;
use programs::book::OrderBook;

#[test]
fn a_buy_meets_its_named_checks() {
    let s = Scenario::from_yaml(
        r"
        types:
          book: { asks: [[12.10, 2], [12.15, 1], [12.20, 4]] }
          limit: 12.15
        checks:
          fills: [{ price: 12.10, qty: 2, .. }, { price: 12.15, qty: 1, .. }]
          resting: [[12.20, 4]]
        ",
    );
    let mut book: OrderBook = s.build("book");
    let limit: f64 = s.build("limit");

    let fills = book.buy(3, limit);

    s.check("fills", &fills);
    s.check("resting", &book.asks);
    for fill in &fills {
        s.expect(&fill.price).le(s.get("limit"));
    }
    s.expect(&book.best_ask()).some(12.20);
}
```

| Call | Does |
|---|---|
| `s.build("book")` | makes the value from `types:`, with the type's own `Deserialize` |
| `s.check("fills", &fills)` | compares a value with the entry of that name in `checks:` |
| `s.expect(&value)` | starts a chain of checks, as `expect` does |
| `s.get("limit")` | reads a value of `types:` for a check, whose failure then names it: `expected <= 12.15 (limit)` |

A failed `expect(..)` ends the test at once. `s.check` and `s.expect` remember the failure and go
on, and the scenario reports all of them when the test ends.

A check you forget is a failure too. The test must compare every entry of `checks:`. If there are
none, it must make at least one check of cleantest's; an `assert!` does not count, because cleantest
does not see it.

`Scenario::from_file(path)` reads the same YAML from a file. The path starts at the package's root.

### A refused build

A type may check its input as it is built. `Debounce`, the alarm of P1, does: serde first fills a
`DebounceBuilder`, and that is checked and turned into a `Debounce`. To test that a bad input is
refused, use `s.build_error::<T>(name)`. It expects the build to fail, and returns the message:

<!-- file: tests/runner/runner-tests/tests/seven_programs/p1_builder.rs -->
```rust
//! P1: inputs and named checks in YAML (`types:` and `checks:`), steps in code.
use cleantest::prelude::*;
use programs::sensors::{Debounce, Reading};

#[test]
fn a_burst_inside_the_window_raises_one_alarm() {
    let s = Scenario::from_yaml(
        r"
        types:
          filter: { window_ms: 50 }       # through Debounce's own builder
          readings: [[0, 71.5], [10, 72.0], [40, 72.4], [120, 70.1]]
        checks:
          alarms: [0, 120]
          suppressed: 2
        ",
    );
    let mut filter: Debounce = s.build("filter");
    let readings: Vec<(u64, f64)> = s.build("readings");
    let alarms: Vec<u64> = readings.into_iter().filter_map(|(at, celsius)| filter.offer(Reading { at, celsius })).collect();
    s.check("alarms", &alarms);
    s.check("suppressed", &filter.suppressed());
}

#[test]
fn a_zero_window_is_refused_by_the_builder() {
    let s = Scenario::from_yaml("types: { filter: { window_ms: 0 } }");
    let why = s.build_error::<Debounce>("filter");
    expect(&why).eq("window_ms must be at least 1");
}
```

## Run many cases

A *table* runs one function over many rows. `given:` is the input and `expect:` is the output. A row
whose input must be refused has `build_error:` instead, with some words of the message. `case:` is a
label for the report.

The function here is the width of a *call spread*: buying one call and selling another of the same
expiry at a higher strike. The width is the distance between the two strikes.

<!-- file: tests/runner/runner-tests/tests/guide_table.rs -->
```rust
//! Many rows of one function; a row's `build_error:` expects the input refused
//! by the type's own `Deserialize`.
use core::fmt::{self, Display, Formatter};

use cleantest::prelude::*;
use serde::Deserialize;

/// An SPX strike: a multiple of 5.
#[derive(Deserialize)]
#[serde(try_from = "u32")]
struct Strike(u32);

/// A strike off the 5-point grid.
#[derive(Debug)]
struct OffGrid(u32);

impl Display for OffGrid {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{} is not on the 5-point grid", self.0)
    }
}

impl TryFrom<u32> for Strike {
    type Error = OffGrid;
    fn try_from(k: u32) -> Result<Self, OffGrid> {
        if k.is_multiple_of(5) { Ok(Self(k)) } else { Err(OffGrid(k)) }
    }
}

/// The strikes of a call spread: the call bought at `strike`, the call sold `width` above it.
#[test]
fn a_call_spread_buys_one_strike_and_sells_a_higher_one() {
    table(
        |(strike, width): (Strike, u32)| [strike.0, strike.0 + width],
        r"
        - { case: fifty_wide, given: [5000, 50], expect: [5000, 5050] }
        - { case: five_wide, given: [5000, 5], expect: [5000, 5005] }
        - { case: off_grid, given: [5002, 50], build_error: not on the 5-point grid }
        ",
    );
}
```

The report names every row that differs, as `rows[i] (case)`, under one first line:
`table: N of M rows differ`.

## Build a byte-exact row

Some values live as raw bytes, in shared memory or on a wire, and have no `Deserialize`. Such a
*row* is a `#[repr(C)]` struct. It derives the byte traits of the crate zerocopy, and `PodFields`,
which tells cleantest the name, the place and the kind of each field. Padding is a field too, here
`_pad`, and is written as zero. The manifest for it is in [Make a type
testable](16-your-own-types.md).

<!-- file: tests/runner/fixtures/programs/src/quote.rs -->
```rust
//! An SPX quote row as a board stores it.
use cleantest_contract::PodFields;
use zerocopy::{Immutable, IntoBytes, KnownLayout, TryFromBytes};

/// Call or put.
#[repr(u8)]
#[derive(Clone, Copy, Debug, TryFromBytes, IntoBytes, KnownLayout, Immutable, PodFields)]
pub enum Right {
    /// A call.
    Call = 1,
    /// A put.
    Put = 2,
}

/// An SPX quote: 24 bytes, in the target's byte order (little-endian: `cleantest-contract` refuses big-endian targets).
#[repr(C)]
#[derive(Debug, TryFromBytes, IntoBytes, KnownLayout, Immutable, PodFields)]
pub struct QuoteRow {
    /// Strike, in index points.
    pub strike: u32,
    /// Call or put.
    pub right: Right,
    _pad: [u8; 3],
    /// Bid, in cents.
    pub bid_cents: u64,
    /// Ask, in cents.
    pub ask_cents: u64,
}
impl QuoteRow {
    /// Returns the mid, in cents, rounded down.
    #[must_use]
    pub fn mid_cents(&self) -> u64 {
        self.bid_cents.midpoint(self.ask_cents)
    }
}
```

`s.build_pod(name)` makes the row from the entry in `types:`. A number that does not fit its field
is refused, not cut short. `PodFields` gives the row its `Report` as well, so do not derive both.

<!-- file: tests/runner/runner-tests/tests/seven_programs/p5_pod.rs -->
```rust
//! P5: a Pod row built from named fields and compared field by field (no serde on the type).
use cleantest::prelude::*;
use programs::quote::QuoteRow;
use zerocopy::IntoBytes;

#[test]
fn a_quote_row_built_by_field_reads_back_by_field() {
    let s = Scenario::from_yaml(
        r"
        types:
          row: { strike: 5000, right: Call, bid_cents: 1250, ask_cents: 1270 }
        checks:
          row: { strike: 5000, right: Call, bid_cents: 1250, ask_cents: 1270 }
          bytes: 24
          mid_cents: 1260
        ",
    );
    let row: QuoteRow = s.build_pod("row");
    s.check("row", &row);
    s.check("bytes", &row.as_bytes().len());
    s.check("mid_cents", &row.mid_cents());
}
```

## Next

[Scripts](04-scripts.md) puts the steps in YAML too.
