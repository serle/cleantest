# Your first test

From an empty project to a failing test you can read. It takes a Linux machine with a kernel of 7.0
or later (`uname -r` says which) and Rust 1.100 or later.

## Add cleantest

A test needs one *dev-dependency*: a dependency that only tests are built with, never your release.

<!-- file: tests/runner/runner-tests/tests/guide_dev_manifest.toml -->
```toml
[dev-dependencies]
cleantest = { git = "https://github.com/serle/cleantest" }
```

A test that builds one of your types from YAML uses serde's `Deserialize`, so it adds
`serde = { version = "1", features = ["derive"] }` too. A library whose own types are checked by
tests takes one more, described in [Your own types](16-your-own-types.md).

Install [cargo-nextest](https://nexte.st) if you can. It runs every test in a process of its own, so
tests cannot disturb each other, and it can stop a test that hangs. Everything here works with
`cargo test` as well.

## Write the test

The example is an *order book*: the list of orders waiting to trade. Here it holds sells of one
SPX option. A buy takes the cheapest sells first, up to a limit price. Each trade it makes is a
*fill*, with a price, a quantity and a sequence number.

<!-- diagram -->
```text
   the book                        buy(3, limit 12.15)            what is left

   12.20 × 4   ◄─ over the limit                                  12.20 × 4
   12.15 × 1   ────────────────────►  fill 2: 1 at 12.15
   12.10 × 2   ────────────────────►  fill 1: 2 at 12.10
```

<!-- file: tests/runner/runner-tests/tests/guide_first.rs -->
```rust
//! A plain `#[test]` with fluent checks.
use cleantest::prelude::*;
use programs::book::OrderBook;

#[test]
fn a_buy_fills_the_best_sells_first() {
    let mut book = OrderBook::default();
    book.place_sell(12.20, 4);
    book.place_sell(12.10, 2);
    book.place_sell(12.15, 1);

    let fills = book.buy(3, 12.15);

    expect(&fills).len(2).each(m::is("{ price: { $le: 12.15 }, .. }"));
    expect(&book.best_ask()).some(12.20);
}
```

Line by line:

- `use cleantest::prelude::*;` brings in the names a test writes. Every example starts with it.
- `expect(&fills)` starts a *chain*: a value, and the checks on it.
- `.len(2)` checks that the list has two items.
- `.each(..)` checks every item with a *matcher*, a check written as a value. `m` holds the matchers.
  Each method of a chain has one: `m::le(12.15)` is `.le(12.15)`.
- `m::is(text)` matches what the text spells out, in YAML. `{ price: { $le: 12.15 }, .. }` is a map
  whose `price` is at most 12.15. `$le` means "less than or equal", and `..` means "and other fields
  I do not check".
- `.some(12.20)` checks an `Option`: it holds a value, and the value is 12.20.

`OrderBook` is an ordinary struct. Its whole source is in [Scripts](04-scripts.md), where the test
drives it from YAML.

## Run it, and break it

Run it with `cargo nextest run`. It passes. Now change the order to `book.buy(4, 12.20)`, which lets
the buy reach the third sell:

<!-- output: nextest with `book.buy(3, 12.15)` changed to `book.buy(4, 12.20)`, the test's stderr, `tests/runner/runner-tests/tests/captures/first_planted.txt` -->
```text
---- guide_first::a_buy_fills_the_best_sells_first (tests/runner/runner-tests/tests/guide_first.rs:14 (inline)) ----
failed: a value differs from its expectation (and 1 more)
  fills: expected length 2, got 3 items:
      - { price: 12.1, qty: 2, seq: 1 }
      - { price: 12.15, qty: 1, seq: 2 }
      - { price: 12.2, qty: 1, seq: 3 }
  fills[2].price: expected <= 12.15, got 12.2
reproduce: cargo nextest run -p runner-tests -E 'binary_id(runner-tests::runner) & test(=guide_first::a_buy_fills_the_best_sells_first)'
```

<!-- diagram -->
```text
   ---- <the test> (<file>:<line>) ----          which test, and where the check is
   failed: … (and 1 more)                        what kind of failure, and how many more differ
     fills: expected length 2, got 3 items:      the value, what was expected, what came
     fills[2].price: expected <= 12.15, got 12.2     a path: the third fill, its price
   reproduce: cargo nextest run …                the command that runs this one test again
```

Both checks of the chain failed, and both are reported. A chain makes all its checks when it ends, at
the `;`, and then fails the test once.

## A check that does nothing fails

A test that checks nothing passes, and nobody notices. cleantest looks for that:

- a chain with no check (`expect(&fills);`) fails;
- a scenario that is built and never run fails;
- a YAML expectation that the test never compares fails;
- a fault that never fires fails.

The exception is `assert!`. cleantest cannot see it, so it does not count as one of its checks.

## Next

- [Checking values](02-checking-values.md): every check there is.
- [Scenarios](03-scenarios.md): the data of a test as YAML.
- [The world](06-the-world.md): tests for code that reads files, the time and the machine.
