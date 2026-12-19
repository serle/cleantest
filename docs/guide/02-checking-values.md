# Checking values

A check compares a value your program made, the *actual* value, with what you expect. This page has
every check, how the two sides are compared, and how to write a check of your own.

<!-- diagram -->
```text
   expect(&fills)  .len(2)  .each(m::is("{ price: { $le: 12.15 }, .. }"))
   ───────┬──────  ───┬───  ─────────────────────┬──────────────────────
          │           │                          │
     the value    one check        one check, which holds another:
     (borrowed)                    a matcher, built with m::..

   the value ──Report──► a tree ──┐
                                  ├──► compare ──► nothing, or a line for each difference,
   the operand ─────────► a tree ──┘                with the path to it: fills[2].price
```

A value becomes a *tree*: maps, lists and scalars (numbers, strings, booleans). `Report` is the
trait that writes a value as a tree. What you expect becomes a tree too, whether you wrote it in
Rust or in YAML, so a check means the same from either side. A difference is named by its *path* in
the tree.

## The table of checks

Each check is a Rust method with a *twin*, the same check written in YAML. A test writes one of the
two. Use the method for a single check, `.near(12.20, 0.001)`. Use `.is(yaml)` when the expected
value is nested and reads better as data. In the table, `m` is a matcher: a check written as a
value.

| Rust method | YAML twin | Passes when the value… |
|---|---|---|
| `.eq(v)`, `.ne(v)` | `v`, `{ $eq: v }`, `{ $ne: v }` | equals `v`, or does not |
| `.lt(v)`, `.le(v)`, `.gt(v)`, `.ge(v)` | `$lt`, `$le`, `$gt`, `$ge` | compares so with `v` |
| `.near(v, max_abs_error)` | `{ $near: [v, max_abs_error] }` | is within `max_abs_error` of `v` |
| `.one_of([..])`, `.none_of([..])` | `$one_of`, `$none_of` | is one of the items, or none of them |
| `.matches_regex(re)` | `$matches_regex` | is a string that `re` matches in full |
| `.contains_substring(s)`, `.starts_with(s)`, `.ends_with(s)` | `$contains_substring`, `$starts_with`, `$ends_with` | is a string holding `s` there |
| `.contains(m)` | `$contains` | is a list (or a map, by its values) with some item that matches `m` |
| `.each(m)` | `$each` | is a list (or a map, by its values) whose every item matches `m` |
| `.superset_of([..])`, `.subset_of([..])` | `$superset_of`, `$subset_of` | holds every item given, or only items given |
| `.unordered_elements_are([..])` | `$unordered_elements_are` | holds exactly these items, in any order |
| `.len(m)`, `.is_empty()` | `$len`, `$is_empty` | has a length matching `m` (a string's length is its bytes, as `str::len`), or none |
| `.char_count(m)` | `$char_count` | is a string whose number of characters matches `m` |
| `.is_sorted()`, `.all_unique()` | `$is_sorted`, `$all_unique` | is in ascending order, or has no repeats |
| `.some(m)`, `.none()`, `.is_some()` | `$some`, `null`, `{ $some: { $anything: true } }` | is `Some` of a match for `m`, or `None`, or `Some` of anything |
| `.ok(m)`, `.err(m)`, `.is_ok()`, `.is_err()` | `{ Ok: m }`, `{ Err: m }`, `{ Ok: { $anything: true } }`, `{ Err: { $anything: true } }` | is `Ok` or `Err` of a match for `m`, or of anything |
| `.variant(name)` | `$variant` | is the enum variant `name` |
| `.has_type(t)` | `$type` | has the type named `t` |
| `.is_nan()`, `.is_finite()` | `$is_nan`, `$is_finite` | is a NaN, or a finite number |
| `.hex(h)` | `$hex` | is bytes equal to the hex string `h` |
| `.absent(key)` | `{ key: { $absent: true }, .. }` | is a map without `key` |
| `.anything()` | `{ $anything: true }` | is anything (says "not checked, on purpose") |
| `.not(m)`, `.any_of([..])`, `.all_of([..])` | `$not`, `$any_of`, `$all_of` | fails `m`, or matches one, or every one |
| `.is(yaml)` | the YAML itself | matches a YAML literal; `..` makes a map or list partial |
| `.at(path)` | a nested map | (moves the chain to the part at `path`) |
| `.satisfies(M)`, `.satisfies_with(M, arg)` | `{ $satisfies: name }`, `{ $satisfies: { name: arg } }` | passes the custom matcher `M` ([Write your own matcher](#write-your-own-matcher)) |
| `.that(m)` | none | passes the googletest matcher `m` (feature `googletest`) |

Some of these need a word more:

- **A matcher as an argument** comes from `cleantest::m`, under the method's name:
  `.each(m::gt(4900))`. A plain value means "equals this": `.some(12.20)` is `.some(m::eq(12.20))`.
  Your own types work there too, once they have a `Report`.
- **A map** is checked by its values: `.contains` and `.each` do not see its keys. For the value of
  one key, go to it first with `.at("key")`.
- **`Some` and `Ok`** look different in YAML, because the values do. An `Option` is reported as its
  value or as `null`, so `Some` needs the operator `$some`. A `Result` is reported as a map with one
  key, `{ Ok: 7 }`, and its twin is that map.
- **`$variant`** names an enum's variant and nothing else, so it fits inside `$each` or `$any_of`.
  To check the fields as well, write the map: `{ Filled: { qty: 2, .. } }`.
- **`.is_sorted()`** orders numbers, durations and strings. Structs have no order of their own, so
  the check fails and says so. Check the list of one field.

### Compare numbers

The two sides may have different types: an integer and a float compare by their values, exactly. For
a computed float, write `.near`, with the largest error you accept.

<!-- file: tests/runner/runner-tests/tests/guide_compare.rs -->
```rust
//! Comparisons, and `near` for floats.
use cleantest::prelude::*;

#[test]
fn a_quote_is_two_sided_and_near_its_mark() {
    let (bid, ask) = (12.10, 12.30);
    let mark = (bid + ask) / 2.0;
    expect(&bid).gt(0).lt(ask);
    expect(&ask).ge(bid).eq(12.30);
    expect(&mark).near(12.20, 0.001);
}
```

### Check strings

`.matches_regex` must match the whole string. The other three look for a part of it.

<!-- file: tests/runner/runner-tests/tests/guide_strings.rs -->
```rust
//! Strings, and a regex that must match the whole string.
use cleantest::prelude::*;

#[test]
fn an_spx_weekly_symbol_reads_as_one() {
    // OCC form: the root padded to six characters, the expiry YYMMDD, C or P, the strike x1000.
    let symbol = "SPXW  250117C05000000";
    expect(&symbol).starts_with("SPXW  ").ends_with("000").contains_substring("C0500");
    expect(&symbol).matches_regex(r"SPXW  \d{6}[CP]\d{8}");
}
```

### Check a collection

<!-- file: tests/runner/runner-tests/tests/guide_collections.rs -->
```rust
//! Lists, as a whole and item by item.
use cleantest::prelude::*;

#[test]
fn a_strike_ladder_is_sorted_unique_and_in_range() {
    let strikes = vec![4950, 5000, 5050];
    expect(&strikes).len(3).is_sorted().all_unique().each(m::gt(4900));
    expect(&strikes).contains(5000).superset_of([5000, 4950]).subset_of([4900, 4950, 5000, 5050]);
    expect(&strikes).unordered_elements_are([5050, 4950, 5000]).not(m::is_empty());
}
```

When `.each` fails, the report has a line for each item that failed, with its place in the list.

### Check an Option or a Result

`.some`, `.ok` and `.err` take a check on what is inside.

<!-- file: tests/runner/runner-tests/tests/guide_option_result.rs -->
```rust
//! `Option` and `Result`, with a matcher for what is inside.
use cleantest::prelude::*;

#[test]
fn a_best_bid_and_an_order_reply() {
    let best_bid: Option<f64> = Some(12.10);
    let best_ask: Option<f64> = None;
    expect(&best_bid).some(m::gt(12));
    expect(&best_ask).none();
    let placed: Result<u32, &str> = Ok(7);
    let rejected: Result<u32, &str> = Err("crossed: bid 12.30 >= ask 12.20");
    expect(&placed).ok(7);
    expect(&rejected).err(m::starts_with("crossed"));
}
```

### Match part of a value

`.is` takes a value written in YAML. A map must have exactly the fields you write. Add `..`, and the
fields you did not write are not checked. At the end of a list, `..` means that more items may
follow.

<!-- file: tests/runner/runner-tests/tests/guide_partial.rs -->
```rust
//! A YAML literal, exact without `..`, partial with it.
use cleantest::prelude::*;

#[derive(Report)]
struct Fill {
    price: f64,
    qty: u32,
    venue: &'static str,
}

#[test]
fn a_fill_is_matched_on_the_fields_that_matter() {
    let fills = [Fill { price: 12.15, qty: 2, venue: "CBOE" }, Fill { price: 12.20, qty: 1, venue: "CBOE" }];
    expect(&fills[0]).is("{ price: 12.15, qty: 2, venue: CBOE }");
    expect(&fills[0]).is("{ qty: { $ge: 1 }, .. }");
    expect(&fills).is("[{ price: 12.15, .. }, ..]");
}
```

`#[derive(Report)]` is what shows cleantest the fields of `Fill`. The types of `std` have a `Report`
already. Yours derive it, and [Make a type testable](16-your-own-types.md) shows how to do that
without adding anything to a release build. A check on a type that has none does not compile, and
the error says what to do:

<!-- output: the first lines of the first error, for `expect(&q).is("{ bid: 12.40 }")` where `struct Quote { bid: f64 }` derives nothing, captured in `tests/runner/runner-tests/tests/compile_fail/quote_no_report.stderr` -->
```text
error[E0277]: `Quote` has no `Report`, so cleantest cannot check it
  --> tests/compile_fail/quote_no_report.rs:10:12
   |
10 |     expect(&q).is("{ bid: 12.40 }");
   |     ------ ^^ needs `Report`
   |     |
   |     required by a bound introduced by this call
   |
help: the trait `cleantest::Report` is not implemented for `Quote`
  --> tests/compile_fail/quote_no_report.rs:4:1
   |
 4 | struct Quote {
   | ^^^^^^^^^^^^
   = note: derive it: `#[derive(Report)]` (a type that derives `Serialize` adds `#[report(serde)]`), or implement `Report` by hand
   = note: a type of another crate cannot be given `Report` in yours: check what it shows (`expect(&x.to_string())`), or compare it with `assert_eq!`
   = note: a type that derives `Report` and still has none derives another version's: the build holds two versions of `cleantest-contract` (`cargo tree -d` lists them), and every crate must depend on one
```

### Check one part, or an enum's variant

A *path* names a part of a value: keys joined by dots, and `[i]` for an item of a list, as in
`fills[1].price`. Put a key that has a dot or a space in quotes: `"best bid"`. `.at(path)` moves the
chain to that part. For an enum, the first key is the variant: `Crossed.bid`.

<!-- file: tests/runner/runner-tests/tests/guide_at_variant.rs -->
```rust
//! A part of a value by path, and an enum's variant.
use cleantest::prelude::*;

#[derive(Report)]
struct Fill {
    price: f64,
    qty: u32,
}

#[derive(Report)]
enum Refused {
    Crossed { bid: f64, ask: f64 },
}

#[test]
fn the_second_fill_and_a_refusal() {
    let fills = vec![Fill { price: 12.15, qty: 2 }, Fill { price: 12.20, qty: 1 }];
    expect(&fills).at("[1].price").ge(12.20).le(12.25);
    let refusal = Refused::Crossed { bid: 12.30, ask: 12.20 };
    expect(&refusal).variant("Crossed");
    expect(&refusal).at("Crossed.bid").gt(12.20);
}
```

### Write your own matcher

Sometimes what you expect is a rule and not a value: these fills are in *price-time order*, best
price first, and the earliest first among equal prices. Write the rule once, as a type that
implements `cleantest::Matcher`, and every test can use it, in Rust and in YAML. Here are two:

<!-- file: tests/runner/fixtures/programs/src/book/matchers.rs -->
```rust
//! The order book's custom matchers: one definition, named in YAML as
//! `$satisfies` and used in Rust as `.satisfies(..)`.
use cleantest_contract::{Detail, Matcher, Tree};

/// Fills in price-time priority: prices never improve along the list, and among equal prices
/// the sequence numbers rise. YAML: `{ $satisfies: price_time_ordered }`; Rust:
/// `.satisfies(PriceTimeOrdered)`.
#[derive(Debug)]
pub struct PriceTimeOrdered;
impl Matcher for PriceTimeOrdered {
    fn check(&self, fills: &Tree, why: Detail<'_>) -> bool {
        let key = |f: &Tree| (f.get("price").and_then(Tree::as_f64).unwrap_or(f64::NAN), f.get("seq").and_then(Tree::as_f64).unwrap_or(f64::NAN));
        let items = fills.items();
        for (i, w) in items.windows(2).enumerate() {
            let (a, b) = (key(&w[0]), key(&w[1]));
            if a.0 > b.0 || (a.0 == b.0 && a.1 >= b.1) {
                write!(why, "[{}] at {} (seq {}) comes before [{}] at {} (seq {})", i, a.0, a.1, i + 1, b.0, b.1);
                return false;
            }
        }
        true
    }
}

/// A price on the tick grid; the argument is the tick: `{ $satisfies: { on_tick: 0.05 } }`.
#[derive(Debug)]
pub struct OnTick;
impl Matcher for OnTick {
    fn check_with(&self, price: &Tree, tick: &Tree, why: Detail<'_>) -> bool {
        let (Some(p), Some(t)) = (price.as_f64(), tick.as_f64()) else {
            write!(why, "needs a price and a tick");
            return false;
        };
        let steps = p / t;
        let ok = (steps - steps.round()).abs() < 1e-6;
        if !ok {
            write!(why, "{p} is {:.2} ticks of {t}", steps);
        }
        ok
    }
}
```

- `check` gets the value as a `Tree` and reads it with `.get(key)`, `.items()` and `.as_f64()`.
- When the rule does not hold, it writes the reason into `why` with `write!`, and returns `false`.
- A matcher with an argument implements `check_with` instead. `OnTick` is one. A *tick* is the step
  in which prices move: for an SPX option 0.05 below a price of 3.00, and 0.10 from there up.

In Rust, pass the matcher: `.satisfies(PriceTimeOrdered)`. In YAML, use its name in snake case:
`$satisfies: price_time_ordered`. YAML can name only the matchers it has been told of. A type lists
them for its scenarios in `#[sut(matchers = [..])]`. A test whose steps are code takes them from
such a type, with `Scenario::from_yaml(yaml).matchers_of::<OrderBook>()`.

The first test below is a *scenario*, a test written as data: `sut:` is the starting value, `steps:`
calls the type's methods in order, and `expect:` checks the value at the end.
[Scripts](04-scripts.md) explains them.

<!-- file: tests/runner/runner-tests/tests/guide_satisfies.rs -->
```rust
//! A custom matcher, registered by the type, used from YAML and Rust.
use cleantest::prelude::*;
use programs::book::{OnTick, PriceTimeOrdered};
use serde::Deserialize;

#[derive(Deserialize, Report)]
struct Fill {
    price: f64,
    qty: u32,
    seq: u32,
}

/// A tape of fills; its scenarios may name the two matchers.
#[derive(Deserialize, Report)]
struct Tape {
    fills: Vec<Fill>,
}

#[sut(matchers = [PriceTimeOrdered, OnTick])]
impl Tape {
    #[verb]
    pub fn print(&mut self, price: f64, qty: u32) {
        let seq = self.fills.len() as u32 + 1;
        self.fills.push(Fill { price, qty, seq });
    }
}

#[test]
fn fills_print_in_price_time_order_on_the_tick_grid() {
    Tape::scenario(
        r"
        sut: { fills: [] }
        steps:
          - print: { price: 2.85, qty: 2 }
          - print: { price: 2.90, qty: 1 }
        expect:
          fills: { $satisfies: price_time_ordered, $each: { price: { $satisfies: { on_tick: 0.05 } }, .. } }
        ",
    )
    .run();
}

#[test]
fn the_same_matchers_from_rust() {
    let mut tape = Tape { fills: vec![] };
    tape.print(2.85, 2);
    tape.print(2.90, 1);
    expect(&tape.fills).satisfies(PriceTimeOrdered);
    expect(&tape.fills[1].price).satisfies_with(OnTick, 0.05);
}
```

Two operators in one map must both hold: `fills:` is in order, and each fill is on the tick.

### Use a googletest matcher

If your tests have matchers from googletest already, `.that(m)` takes them. Turn on the feature, and
add googletest itself:

<!-- file: tests/runner/runner-tests/tests/guide_googletest_manifest.toml -->
```toml
[dev-dependencies]
cleantest = { git = "https://github.com/serle/cleantest", features = ["googletest"] }
googletest = ">=0.14, <0.15"
```

<!-- file: tests/runner/runner-tests/tests/guide_googletest.rs -->
```rust
//! A googletest matcher over a borrowed value through `.that` (feature
//! `googletest`).
use cleantest::prelude::*;
use googletest::prelude::*;

#[derive(Debug, Report)]
struct Fill {
    price: f64,
    qty: u32,
}

#[test]
fn a_fill_matches_a_typed_pattern() {
    let fill = Fill { price: 12.20, qty: 3 };
    expect(&fill).that(matches_pattern!(Fill {
        price: near(12.2, 0.001),
        qty: eq(&3),
        ..
    }));
}
```

googletest prints a value with `Debug`, so the type needs that too. Its macros for collections,
`elements_are!` and `unordered_elements_are!`, do not compile here: rustc says
`one type is more general than the other`. Use cleantest's own checks for a list.

### What is not built in

Three checks are left to tools that do them well: the parts of a condition (assert2's `check!`), a
panic (`#[should_panic]`), and the message of a panic (`std::panic::catch_unwind`). The example has
`assert2 = "0.3"` as a dev-dependency.

<!-- file: tests/runner/runner-tests/tests/guide_not_built_in.rs -->
```rust
//! What cleantest leaves to other tools. A condition decomposed into its operands is
//! assert2's `check!` (or std `assert!` with a message); a panic is `#[should_panic]`, or
//! `catch_unwind` when its message needs a matcher.
use std::panic;

use cleantest::prelude::*;

fn take(bid: f64, ask: f64) -> f64 {
    assert!(bid < ask, "crossed: bid {bid} >= ask {ask}");
    (bid + ask) / 2.0
}

#[test]
fn decomposed_conditions_and_panics() {
    let (bid, ask) = (12.10, 12.30);
    assert2::check!(ask - bid < 0.5);
    let mid = take(bid, ask);
    assert!(mid > bid, "mid {mid} not above bid {bid}");
    let panic = panic::catch_unwind(|| take(ask, bid)).unwrap_err();
    let message = panic.downcast_ref::<String>().cloned().unwrap_or_default();
    expect(&message).starts_with("crossed");
}

#[test]
#[should_panic(expected = "crossed: bid 12.3 >= ask 12.1")]
fn a_crossed_quote_panics() {
    take(12.30, 12.10);
}
```

## Next

[Scenarios](03-scenarios.md) puts the data of a test, and what it expects, in YAML.
