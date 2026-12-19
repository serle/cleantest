# Testkits

People who build on your library must test against it, and would write the fixtures you already have.
A *testkit* ships them with the library.

<!-- diagram -->
```text
   programs  (your library)
   ├── src/…            the public API
   ├── src/testkit.rs   feature "testkit": fixtures and matchers, written on the public API only
   └── src/harness.rs   feature "harness": the testkit, and doors into private code
                                            for this crate's own tests, not for users
         ▲
         │ dev-dependency, features = ["testkit"]
   programs-user        a user's crate: use programs::testkit::*;
```

The library declares both as modules:

<!-- file: tests/runner/fixtures/programs/src/lib.rs -->
```rust
//! The guide's sample systems under test, as production code would write them.
//!
//! The types the programs drive, with the test kit a library ships beside them.

// The kit names this crate as its users do (`::programs::…`), so the same file also compiles
// outside the crate. Inside it, privacy still lets the kit reach `pub(crate)` items; the
// kit-outside fixture compiles the file outside the crate, where they are errors.
extern crate self as programs;

pub mod bank;
pub mod block;
#[expect(clippy::too_long_first_doc_paragraph, reason = "the module's header is the guide's, shown there as written")]
pub mod blotter;
pub mod book;
pub mod feed;
#[expect(clippy::too_long_first_doc_paragraph, reason = "the module's header is the guide's, shown there as written")]
pub mod gateway;
pub mod gauge;
#[expect(clippy::too_long_first_doc_paragraph, reason = "the module's header is the guide's, shown there as written")]
pub mod limits;
pub mod probe;
pub mod quote;
#[expect(clippy::too_long_first_doc_paragraph, reason = "the module's header is the guide's, shown there as written")]
pub mod reconnect;
pub mod sensors;
pub mod session;
pub mod tape;
pub mod watchlist;

#[expect(clippy::too_long_first_doc_paragraph, reason = "the kit's header is the guide's, shown there as written")]
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;

// Compiled for this crate's unit tests and, behind the non-default `harness` feature, for the
// workspace's integration tests. Not public API.
#[cfg(any(test, feature = "harness"))]
pub mod harness;
```

The kit names the crate `::programs`, as a user would, so it cannot reach what is private:

<!-- file: tests/runner/fixtures/programs/src/testkit.rs -->
```rust
//! The public test kit: what a user of `programs` needs to test against it, written
//! against the public API (it names the crate as `::programs`, as a user would; the
//! testkit-surface lane holds it to that). Behind the non-default `testkit` feature; published
//! with the library.

// cleantest's whole prelude, so a user's test has one door for every name it writes (`Report`
// and its derive, `expect`, `m`, the trait that gives `OrderBook::scenario(..)`, …).
pub use ::cleantest::prelude::*;
use ::programs::book::OrderBook;
pub use ::programs::book::{OnTick, PriceTimeOrdered};

/// Returns an ask ladder: `levels` prices from `from`, one `tick` apart, `qty` contracts each.
#[must_use]
pub fn ask_ladder(from: f64, levels: u32, tick: f64, qty: u32) -> Vec<(f64, u32)> {
    (0..levels).map(|i| (from + f64::from(i) * tick, qty)).collect()
}

/// Creates a book resting an ask ladder.
#[must_use]
pub fn book_with_ladder(from: f64, levels: u32, tick: f64, qty: u32) -> OrderBook {
    OrderBook::with_asks(ask_ladder(from, levels, tick, qty))
}
```

<!-- file: tests/runner/fixtures/programs/src/harness.rs -->
```rust
//! The workspace's harness: the public kit, plus seams past the public API.

pub use crate::testkit::*;
use crate::watchlist::Watchlist;

/// Creates a watchlist holding these strikes, past the public constructor's checks (a seam).
#[must_use]
pub fn watchlist_holding(strikes: &[u32]) -> Watchlist {
    Watchlist::seeded(strikes.len(), strikes.to_vec())
}
```

<!-- file: tests/runner/runner-tests/tests/guide_kit_manifest.toml -->
```toml
[dependencies]
cleantest-contract = { git = "https://github.com/serle/cleantest" }
cleantest = { git = "https://github.com/serle/cleantest", optional = true }

[features]
# The public test kit, `programs::testkit`: a user turns it on in their dev-dependencies.
testkit = ["dep:cleantest"]
# The package's own harness: the kit plus internal seams, for its own tests only.
harness = ["testkit"]

[dev-dependencies]
cleantest = { git = "https://github.com/serle/cleantest" }
# This package's own integration tests see `programs::harness`.
programs = { path = ".", features = ["harness"] }
```

The kit passes on cleantest's prelude. So a user's test takes everything from one place:

<!-- file: tests/runner/fixtures/user/tests/sweeps.rs -->
```rust
//! A downstream crate tests against `programs` through its public kit.
use programs::book::OrderBook;
use programs::testkit::{PriceTimeOrdered, Report, Scenario, book_with_ladder, each_file, expect};

/// The user's own type, deriving `Report` (the kit's, cleantest's): the derive names the traits
/// through this crate's `cleantest` line.
#[derive(Report)]
struct Sweep {
    qty: u32,
    limit: f64,
}

#[test]
fn the_kit_builds_a_book_and_its_matchers_check_it() {
    let mut book = book_with_ladder(12.20, 3, 0.05, 2);
    let order = Sweep { qty: 5, limit: 12.30 };
    let fills = book.buy(order.qty, order.limit);
    expect(&fills).len(3).satisfies(PriceTimeOrdered);
    expect(&order).is("{ qty: 5, .. }");
}

// A directory of scenario files; each subdirectory is a nested module.
#[each_file("tests/scenarios/sweeps")]
fn sweeps(s: Scenario<OrderBook>) {
    s.run();
}
```

<!-- file: tests/runner/fixtures/user/tests/scenarios/sweeps/two_levels.yaml -->
```yaml
sut: { asks: [[12.20, 3], [12.30, 5]] }
steps:
  - buy: { qty: 4, limit: 12.30 }
    out: { $satisfies: price_time_ordered, $len: 2 }
expect: { asks: [[12.30, 4]], .. }
```

A user who derives `Report` on a type of their own adds `cleantest` to their dev-dependencies.

Start a helper in the harness. Move it to the kit once it can be written on the public API alone.

## Next

[Generated tests](18-generated-tests.md): let cleantest draw the steps.
