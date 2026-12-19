# Scripts: the steps as data

Sometimes the order of operations is what a test is about: place, cancel, place again, buy. Then the
steps themselves read better as data, and the next case is a few lines of YAML rather than another
function.

<!-- diagram -->
```text
   sut:    { asks: [[12.10, 2]] }        the start, built by the type's Deserialize
      │
      ▼
   steps:                                                    ┌─ after every step ──┐
     - buy: { qty: 1, limit: 12.20 } ──► book.buy(1, 12.20)  │ the type's          │
         out: [{ price: 12.10, .. }] ◄── what it returned    │ invariants          │
     - expect: { fills: { $len: 1 } } ◄─ the whole value     │ and `relations:`    │
      │                                                      └─────────────────────┘
      ▼
   expect: { asks: [[12.10, 1]], .. }    the end, compared as a whole
```

The value under test is the *SUT*, the system under test. Its type says which of its methods are
steps. cleantest reads the YAML, calls the methods and compares.

## Make a type scriptable

Put `#[sut]` on the type's own `impl` block, and `#[verb]` on each method that a script may call.
Such a method is a *verb*, and a *step* is one call of it. This is the whole order book, production
code with two attributes more:

<!-- file: tests/runner/fixtures/programs/src/book/order_book.rs -->
```rust
//! An order book: top of book, resting asks, and the fills a buy makes.
use cleantest_contract::{Report, sut, verb};
use serde::Deserialize;

use super::{OnTick, PriceTimeOrdered, Quote};

/// One fill of a buy.
#[derive(Clone, Copy, Debug, Deserialize, Report)]
pub struct Fill {
    /// The price.
    pub price: f64,
    /// Contracts filled.
    pub qty: u32,
    /// The book's sequence number when it filled (time priority).
    pub seq: u64,
}

/// An order book's top of book and the fills it has made.
#[derive(Debug, Default, Deserialize, Report)]
#[serde(default)]
pub struct OrderBook {
    /// The best bid.
    pub bid: f64,
    /// The best ask.
    pub ask: f64,
    /// Ask levels, `(price, qty)`, best first.
    pub asks: Vec<(f64, u32)>,
    /// The fills so far, in the order they happened.
    pub fills: Vec<Fill>,
    seq: u64,
}

impl OrderBook {
    /// Creates a book resting these asks, best first.
    #[must_use]
    pub fn with_asks(asks: Vec<(f64, u32)>) -> Self {
        Self { asks, ..Self::default() }
    }
    /// Returns the best (lowest) resting ask, if any.
    #[must_use]
    pub fn best_ask(&self) -> Option<f64> {
        self.asks.first().map(|&(price, _)| price)
    }
}

#[sut(matchers = [PriceTimeOrdered, OnTick])]
impl OrderBook {
    /// Rests a sell of `qty` contracts at `price`: behind every sell at a price as good or better.
    #[verb]
    pub fn place_sell(&mut self, price: f64, qty: u32) {
        let at = self.asks.partition_point(|&(p, _)| p <= price);
        self.asks.insert(at, (price, qty));
    }
    /// Takes a quote as the new top of book.
    #[verb]
    pub fn take(&mut self, quote: Quote) {
        self.bid = quote.bid;
        self.ask = quote.ask;
    }
    /// Buys up to `qty` contracts at `limit` or better and returns the fills, best price first.
    #[verb]
    pub fn buy(&mut self, qty: u32, limit: f64) -> Vec<Fill> {
        let mut left = qty;
        let mut out = vec![];
        for (price, avail) in &mut self.asks {
            if left == 0 || *price > limit {
                break;
            }
            let n = left.min(*avail);
            *avail -= n;
            left -= n;
            self.seq += 1;
            out.push(Fill { price: *price, qty: n, seq: self.seq });
        }
        self.asks.retain(|(_, q)| *q > 0);
        self.fills.extend(out.iter().copied());
        out
    }
    /// Buys with a planted bug: it walks the ask levels from the worst (for the failing
    /// report of the custom matcher).
    #[verb]
    pub fn sweep_backwards(&mut self, qty: u32) -> Vec<Fill> {
        self.asks.reverse();
        let f = self.buy(qty, f64::MAX);
        self.asks.reverse();
        f
    }
}
```

A release build is the same as without them: what they write exists only in a test build. The
attributes come from `cleantest_contract`, a small crate the library depends on ([Your own
types](16-your-own-types.md)).

Now the test is a script:

<!-- file: tests/runner/runner-tests/tests/guide_steps.rs -->
```rust
//! `#[sut]` on `OrderBook`'s own impl and `#[verb]` on
//! each of its steps made them steps. A step's return value is its `out:`, and `- expect:` among
//! the steps checks the book at that point.
use cleantest::prelude::*;
use programs::book::OrderBook;

#[test]
fn a_buy_fills_the_best_sells_first() {
    OrderBook::scenario(
        r"
        steps:
          - place_sell: { price: 12.20, qty: 4 }
          - place_sell: { price: 12.10, qty: 2 }
          - expect: { asks: [[12.10, 2], [12.20, 4]], .. }
          - buy: { qty: 3, limit: 12.15 }
            out: [{ price: 12.10, qty: 2, seq: 1 }]
        expect: { asks: [[12.20, 4]], .. }
        ",
    )
    .run();
}
```

- `sut:` is the start, built through `Deserialize`. Left out, it is an empty map, and every field
  takes its serde default.
- A step is a verb and its arguments. One argument is the value itself, `- add: 5000`. Several are a
  map of their names, or a list in their order. None is the bare name, `- clear`.
- `out:` beside a step checks what the step returned.
- `- expect:` among the steps checks the whole value at that point. The `expect:` at the end checks
  it when the script is done.

An output that nothing checks is a failure, so that a wrong one cannot pass unseen. Check it with
`out:`, or write `out: { $anything: true }` to say that you leave it unchecked.

Every argument of a verb must be readable from YAML, and what it returns must have a `Report`. A
verb that takes a closure, say, stops the build at that method with the reason. A method without
`#[verb]` stays an ordinary method, and a script that names it is told which steps there are.

### Expect a step's error

A step may return a `Result`. An `Err` fails the test, unless the step has an `expect_error:` that
matches it. The example is a feed that refuses a *crossed* quote, one whose bid is at or above its
ask:

<!-- file: tests/runner/fixtures/programs/src/book/feed.rs -->
```rust
//! An SPX option quote feed: it publishes two-sided quotes, and refuses a crossed one.
use cleantest_contract::{Report, sut, verb};
use serde::Deserialize;
use thiserror::Error;

/// A two-sided quote.
#[derive(Clone, Copy, Debug, Deserialize, Report)]
pub struct Quote {
    /// The best bid.
    pub bid: f64,
    /// The best ask.
    pub ask: f64,
}

/// Why the feed refused a quote.
#[derive(Debug, Error, Report)]
#[non_exhaustive]
pub enum QuoteRefused {
    /// The bid is at or above the ask.
    #[error("the bid, {bid}, is at or above the ask, {ask}")]
    Crossed {
        /// The bid.
        bid: f64,
        /// The ask.
        ask: f64,
    },
}

/// A quote feed for one SPX option: it publishes two-sided quotes, numbered.
#[derive(Debug, Default, Deserialize, Report)]
pub struct Feed {
    /// Quotes published so far.
    #[serde(default)]
    pub published: u32,
}

#[sut]
impl Feed {
    /// Publishes a quote; its output is the quote, which a step may name with `as:`.
    ///
    /// # Errors
    ///
    /// [`QuoteRefused::Crossed`] when `bid >= ask`.
    #[verb]
    pub fn publish(&mut self, bid: f64, ask: f64) -> Result<Quote, QuoteRefused> {
        if bid >= ask {
            return Err(QuoteRefused::Crossed { bid, ask });
        }
        self.published += 1;
        Ok(Quote { bid, ask })
    }
}
```

<!-- file: tests/runner/runner-tests/tests/guide_refusal.rs -->
```rust
//! A step's `Err` is matched by `expect_error:`, by its fields,
//! or by its variant alone (`{ Crossed: { .. } }`); an error nothing expected fails the test.
use cleantest::{FailureKind, prelude::*};
use programs::book::Feed;

#[test]
fn a_crossed_quote_is_refused() {
    Feed::scenario(
        r"
        steps:
          - publish: { bid: 12.10, ask: 12.30 }
            out: { bid: 12.10, ask: 12.30 }
          - publish: { bid: 12.30, ask: 12.10 }
            expect_error: { Crossed: { bid: 12.30, ask: 12.10 } }
          - publish: { bid: 12.20, ask: 12.20 }
            expect_error: { Crossed: { .. } }
        expect: { published: 1 }
        ",
    )
    .run();
}

#[test]
fn an_unexpected_refusal_is_a_failure() {
    let failure = Feed::scenario("steps: [ { publish: { bid: 12.30, ask: 12.10 } } ]").try_run().unwrap_err();
    expect(&failure.kind()).eq(FailureKind::Refused);
    expect(&failure.to_string()).contains_substring("and no `expect_error:` expected it");
}
```

An error is written as its variant, with all its fields, with some of them
(`{ OutOfRange: { sensor: t2, .. } }`), or with none (`{ Crossed: { .. } }`). A variant that has no
fields is just its name: `expect_error: Full`.

The second test shows how to test a failure itself. `try_run()` returns it. `failure.kind()` is its
kind, and its text is the report that `run()` would print.

### Name an invariant

An *invariant* is a rule that a value must keep at all times. A type lists its invariants once, and
every scenario of the type checks them after each step, with nothing to write in the YAML. Here the
rule is that the low end of a range is not above its high end:

<!-- file: tests/runner/fixtures/programs/src/bank.rs -->
```rust
//! A bank of temperature sensors that refuses readings outside its range.
use cleantest_contract::{Detail, Report, invariants, sut, verb};
use serde::Deserialize;
use thiserror::Error;

/// A bank of sensors with an accepted range.
#[derive(Debug, Deserialize, Report)]
pub struct Bank {
    min: f64,
    max: f64,
    #[serde(default)]
    accepted: u32,
}

/// Why a reading was refused.
#[derive(Debug, Error, Report)]
#[non_exhaustive]
pub enum Refused {
    /// Outside `min..=max`.
    #[error("sensor `{sensor}` read {celsius}, outside {min}..={max}")]
    OutOfRange {
        /// Which sensor.
        sensor: String,
        /// What it read.
        celsius: f64,
        /// The range's low end.
        min: f64,
        /// The range's high end.
        max: f64,
    },
}

#[sut]
impl Bank {
    /// Accepts one reading.
    ///
    /// # Errors
    ///
    /// [`Refused::OutOfRange`] outside the range.
    #[verb]
    pub fn read(&mut self, sensor: &str, celsius: f64) -> Result<(), Refused> {
        if !(self.min..=self.max).contains(&celsius) {
            return Err(Refused::OutOfRange {
                sensor: sensor.to_owned(),
                celsius,
                min: self.min,
                max: self.max,
            });
        }
        self.accepted += 1;
        Ok(())
    }
}

// The bank's one table of invariants: production calls `verify`, a scenario checks them all.
invariants!(Bank: range_is_ordered);

/// The range's low end is at most its high end.
fn range_is_ordered(b: &Bank, why: Detail<'_>) -> bool {
    let ok = b.min <= b.max;
    if !ok {
        write!(why, "min {} > max {}", b.min, b.max);
    }
    ok
}
```

Production code can call the same functions: `verify` runs them all.

<!-- file: tests/runner/runner-tests/tests/seven_programs/p4_refusal.rs -->
```rust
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
```

A scenario that must break a rule for a while says which rules it keeps,
`invariants: [range_is_ordered]`, or `invariants: none`.

A type that takes its world as a parameter ([The world](06-the-world.md)) lists its invariants for every
world: `invariants!(impl<W: World> X<W>: a_rule)`. `#[sut]` does not compile if the world of the
tests was left out.

## Run a directory of scenarios

With the script in a file, a new case needs no Rust. `#[each_file(dir)]` on a function makes one
test for each `.yaml` file in `dir`, named `<fn>::<file stem>`. A folder in it becomes a module.

<!-- file: tests/runner/runner-tests/tests/scenarios/guide/book/one_level.yaml -->
```yaml
sut: { asks: [[12.10, 2]] }
steps:
  - buy: { qty: 5, limit: 12.10 }
    out: [{ price: 12.10, qty: 2, .. }]
expect: { asks: [], .. }
```

<!-- file: tests/runner/runner-tests/tests/scenarios/guide/book/above_the_limit.yaml -->
```yaml
sut: { asks: [[12.20, 4]] }
steps:
  - buy: { qty: 1, limit: 12.15 }
    out: []
expect: { asks: [[12.20, 4]], .. }
```

<!-- file: tests/runner/runner-tests/tests/guide_dir.rs -->
```rust
//! One test per file, `book::<file stem>`.
use cleantest::prelude::*;
use programs::book::OrderBook;

#[each_file("tests/scenarios/guide/book")]
fn book(s: Scenario<OrderBook>) {
    s.run();
}
```

The list of files is fixed when the tests are built. If a file is added later, the next run fails
and says so, and the run after that has the new test:

<!-- output: `cargo nextest run -p runner-tests -E 'test(/^seven_programs::p2_watchlist::/)'` after adding `tests/scenarios/watchlist/zz_added_later.yaml`; the next run passed, 10 tests, `tests/runner/runner-tests/tests/captures/each_file_added.txt` -->
```text
tests/scenarios/watchlist: the scenario files changed since this test binary was built (added ["zz_added_later.yaml"], removed []); tests/runner/runner-tests/tests/seven_programs/p2_watchlist.rs was touched, so the next `cargo test` rebuilds it: re-run
```

To run one file, use `T::scenario_file(path)`, with the path from the package's root:

<!-- file: tests/runner/runner-tests/tests/guide_scenario_file.rs -->
```rust
//! `T::scenario_file(path)`, relative to the package root; and
//! `#[verb]`: only a marked method is a step, so an unmarked `pub fn(&mut self)` is none.
use cleantest::prelude::*;
use programs::book::OrderBook;
use serde::Deserialize;

#[test]
fn one_file_of_steps() {
    OrderBook::scenario_file("tests/scenarios/guide/book/one_level.yaml").run();
}

#[derive(Deserialize, Report)]
struct Tally {
    trades: u32,
}

#[sut]
impl Tally {
    #[verb]
    pub fn record(&mut self) {
        self.trades += 1;
    }
    pub fn clear(&mut self) {
        self.trades = 0;
    }
}

#[test]
fn an_unmarked_method_is_not_a_step() {
    let failure = Tally::scenario("sut: { trades: 0 }\nsteps: [ record, clear ]").try_run().unwrap_err();
    expect(&failure.to_string()).contains_substring("`clear` is a method of `Tally` but not a step: mark it `#[verb]` to script it (Tally's steps: record)");
    let mut tally = Tally { trades: 2 };
    tally.clear();
    expect(&tally.trades).eq(0);
}
```

## Test several SUTs together

A script can drive several types at once. Put `#[sut]` on a struct whose fields are SUTs. This is a
*composite*, and its steps are `field.verb`. Here a desk is a quote feed and a book:

<!-- file: tests/runner/fixtures/programs/src/book/desk.rs -->
```rust
//! A desk: a feed and a book, driven together as one multi-SUT.
use cleantest_contract::sut;

use super::{Feed, OrderBook};

/// A trading desk: a feed and a book, driven together. Steps are `feed.publish`
/// and `book.take`; its report is `{ feed: …, book: … }`.
#[sut]
#[derive(Debug)]
pub struct Desk {
    /// The quote feed.
    pub feed: Feed,
    /// The order book.
    pub book: OrderBook,
}
```

<!-- file: tests/runner/runner-tests/tests/guide_desk.rs -->
```rust
//! A desk of a feed and a book. Steps are `part.verb`; `as:` names a step's
//! output and `$ref` reads it; `relations:` hold after every step.
use cleantest::prelude::*;
use programs::book::Desk;

#[test]
fn a_quote_flows_from_the_feed_to_the_book() {
    Desk::scenario(
        r"
        relations:
          book.bid: { $le: { $ref: book.ask } }
        steps:
          - feed.publish: { bid: 12.10, ask: 12.30 }
            as: q1
          - book.take: { $ref: q1 }
          - expect: { book: { bid: { $ref: q1.bid }, .. }, .. }
          - feed.publish: { bid: 12.20, ask: 12.20 }
            expect_error: { Crossed: { .. } }
        expect: { feed: { published: 1 }, book: { ask: 12.30, .. } }
        ",
    )
    .run();
}
```

- `as: q1` gives the output of a step a name, and `{ $ref: q1 }` uses it in a later step or check. A
  name that nothing uses is an error.
- A `$ref` that starts with a field and not with such a name reads the SUT itself:
  `{ $ref: book.ask }` is the book's ask at that moment.
- `relations:` are checks that must hold after every step. This one says that the bid is never above
  the ask. It is `$le` and not `$lt`, because both start at 0.

## Mix steps as data and steps in code

`run_into()` runs a script and returns the SUT, so that code can go on with it. `with_sut(value)`
starts a script from a SUT that code has built:

<!-- file: tests/runner/runner-tests/tests/guide_crossing.rs -->
```rust
//! Hand a book the script built to code, or a
//! book code built to the script.
use cleantest::prelude::*;
use programs::book::OrderBook;

#[test]
fn the_script_hands_the_book_to_code() {
    let mut book = OrderBook::scenario(
        r"
        steps:
          - place_sell: { price: 12.10, qty: 2 }
          - place_sell: { price: 12.20, qty: 4 }
        ",
    )
    .run_into();
    let mut filled = 0;
    for _ in 0..6 {
        for fill in book.buy(1, 12.20) {
            filled += fill.qty;
        }
    }
    expect(&filled).eq(6);
    expect(&book.best_ask()).none();
}

#[test]
fn code_hands_a_book_to_the_script() {
    let mut book = OrderBook::default();
    for i in 0..5 {
        book.place_sell(12.20 + f64::from(i) * 0.05, 2);
    }
    OrderBook::scenario(
        r"
        steps:
          - buy: { qty: 3, limit: 12.25 }
            out: [{ price: 12.20, qty: 2, .. }, { price: 12.25, qty: 1, .. }]
        ",
    )
    .with_sut(book)
    .run();
}
```

### Perform listed steps in code

Some steps cannot be data. A watchlist's `retain` takes a closure, and no YAML can hold one. The
YAML can still list the steps, with their outputs and errors, while the test performs each one in
Rust. cleantest checks that the test performs the step that the list names next:

<!-- file: tests/runner/runner-tests/tests/guide_verbs.rs -->
```rust
//! The YAML lists the steps, their outputs and refusals; the test performs
//! each one in Rust, and the script checks it is the step it expects. `retain` takes a function,
//! so it cannot be data; the steps beside it are listed the same way, so the YAML holds the order.
use cleantest::prelude::*;
use programs::watchlist::Watchlist;

#[test]
fn the_test_performs_the_listed_steps() {
    let s = Scenario::from_yaml(
        r"
        sut: { capacity: 3 }
        steps:
          - add: 4950
          - add: 5000
          - add: 5000
            expect_error: { Listed: { strike: 5000 } }
          - add: 5050
          - expect: { capacity: 3, strikes: [4950, 5000, 5050] }
          - retain: 5000
            out: 1
        expect: { capacity: 3, strikes: [5000, 5050] }
        ",
    );
    let mut list: Watchlist = s.sut();
    s.attempt("add", |strike| list.add(strike));
    s.attempt("add", |strike| list.add(strike));
    s.attempt("add", |strike| list.add(strike));
    s.attempt("add", |strike| list.add(strike));
    s.checkpoint(&list);
    s.step("retain", |floor: u32| list.retain(|strike| strike >= floor));
    s.finish(&list);
}
```

| Call | Does |
|---|---|
| `s.sut()` | builds `sut:` as the type you annotate |
| `s.step(verb, f)` | calls `f` with the step's argument, and compares what it returns with `out:` |
| `s.attempt(verb, f)` | the same for a step that returns a `Result`, whose `Err` is compared with `expect_error:` |
| `s.checkpoint(&value)` | compares the value with the next `- expect:` |
| `s.finish(&value)` | compares the value with the `expect:` at the end |

The closure takes the step's argument. A step with several, written as a list, is a tuple:
`|(bid, ask): (f64, f64)|`. Written as a map, it is a struct with those fields that derives
`Deserialize`.

A step you forget to perform, or a check you forget to make, fails the test when it ends.

## Next

[Typestates](05-typestates.md) scripts a type whose steps change its type. [The
world](06-the-world.md) scripts a type that uses files, time and the machine.
