# Your own types

To show a value, cleantest needs its `Report`. To run its methods as steps, it needs `#[sut]`. This
page says what each costs your library, and what to do with a type that you cannot change.

## What a library depends on

<!-- diagram -->
```text
   your library                                    your tests
   ┌─────────────────────────────┐                 ┌──────────────────────────────┐
   │ cleantest-contract          │                 │ cleantest                    │
   │   Report, #[sut], #[verb],  │ ◄───────────────│   expect, Scenario, SimWorld │
   │   invariants!               │                 │   YAML, the simulated world  │
   │ worldports                  │                 └──────────────────────────────┘
   │   World, Clock, sites!      │                   dev-dependency: not in a release
   └─────────────────────────────┘
     no_std, no YAML parser
```

<!-- file: tests/runner/runner-tests/tests/guide_manifest.toml -->
```toml
[dependencies]
cleantest-contract = { git = "https://github.com/serle/cleantest" }
serde = { version = "1", features = ["derive"] }
zerocopy = { version = "0.8", features = ["derive"] }

[dev-dependencies]
cleantest = { git = "https://github.com/serle/cleantest" }
```

`cleantest-contract` holds the traits and the macros, and no code that runs in production. A type
that a scenario builds from YAML also derives serde's `Deserialize`. If you rename the dependency,
write `extern crate ct as cleantest_contract;` once at the root of the crate.

## `Report` in tests only

`#[derive(Report)]` adds a little code to your library. To keep even that out of a release, put it
behind a *feature*, a switch in `Cargo.toml` that turns optional code on:

<!-- file: tests/runner/fixtures/programs/src/tape.rs -->
```rust
//! A trade print, a type only tests compare: the library derives its `Report` under its `testkit`
//! feature alone, so a release build compiles none.

/// One trade on the tape.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "testkit", derive(cleantest_contract::Report))]
pub struct Print {
    /// The price traded.
    pub price: f64,
    /// The contracts traded.
    pub qty: u32,
    /// When the venue stamped it, in nanoseconds since the epoch: in no comparison.
    #[cfg_attr(feature = "testkit", report(skip))]
    pub stamp_ns: u64,
}
```

The tests build the library with the feature on:

<!-- file: tests/runner/runner-tests/tests/guide_test_only_report.rs -->
```rust
//! The tests turn its library's
//! `testkit` feature on, and check it as any other.
use cleantest::prelude::*;
use programs::tape::Print;

#[test]
fn a_print_is_checked_through_its_test_only_report() {
    let print = Print {
        price: 12.15,
        qty: 2,
        stamp_ns: 1_733_000_000_000_000_000,
    };
    expect(&print).is("{ price: 12.15, qty: 2 }");
    expect(&print).at("qty").eq(2);
}
```

## A type you cannot change

It may belong to another crate. Wrap it in a type of your test crate, and write by hand what `#[sut]`
would have written: the steps as an enum that reads from YAML, a `Report`, and `apply`.

<!-- file: tests/runner/runner-tests/tests/sut/hand_door.rs lines 76-115 -->
```rust
/// The ladder, as a test drives it.
#[derive(Debug, Deserialize)]
#[serde(transparent)]
pub struct ByHand(Ladder);
/// Its steps.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LadderStep {
    /// `- add: 5800`.
    Add(u32),
    /// `- count`.
    Count,
}
impl Report for ByHand {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("strikes", &self.0.strikes);
            m.entry("cap", &self.0.cap);
        });
    }
}
impl Sut for ByHand {
    type Step = LadderStep;
    type Refusal = Full;
    fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::deserialize(d)
    }
    fn apply(&mut self, step: &LadderStep) -> Result<(), Full> {
        match step {
            LadderStep::Add(s) => self.0.add(*s),
            LadderStep::Count => Ok(()),
        }
    }
    fn perform(&mut self, step: &LadderStep, out: &mut Emit<'_>) -> Result<(), Full> {
        if let LadderStep::Count = step {
            out.output(&self.0.len());
        }
        self.apply(step)
    }
}
```

`Sink` is where a `Report` writes its value. `Emit::output` is what a step shows as its `out:`. Mark
the type when you can: the same thing is then three lines.

## A type that draws random numbers

Give it a *seed*, the number that all its draws come from, and the same seed repeats the run.
`#[sut(seed = rng_seed)]` names the field that holds it, and `seed: 7` in a scenario sets it:

<!-- file: tests/runner/runner-tests/tests/guide_seed.rs -->
```rust
//! `seed:` sets the SUT's own seed field, the one
//! `#[sut(seed = rng_seed)]` names, so every run draws the same numbers; a test whose steps
//! are code reads the same key with `s.seed()`.
use cleantest::prelude::*;
use serde::Deserialize;

/// Picks strikes to quote at random; all its randomness comes from `rng_seed`.
#[derive(Deserialize, Report)]
struct Picker {
    rng_seed: u64,
    #[serde(default)]
    picked: Vec<u32>,
}

#[sut(seed = rng_seed)]
impl Picker {
    /// Draws one strike on the 5-point grid from 4900 to 5100 (a xorshift step of the seed).
    #[verb]
    pub fn pick(&mut self) {
        let mut x = self.rng_seed;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_seed = x;
        self.picked.push(4900 + 5 * u32::try_from(x % 41).unwrap_or(0));
    }
}

#[test]
fn the_same_seed_draws_the_same_strikes() {
    Picker::scenario(
        r"
        seed: 7
        steps: [pick, pick, pick]
        expect: { picked: [4915, 4975, 4925], .. }
        ",
    )
    .run();
}

#[test]
fn a_test_in_code_reads_the_seed() {
    let s = Scenario::from_yaml("seed: 7\nchecks: { first: 4915 }");
    let mut picker = Picker {
        rng_seed: s.seed().expect("the scenario declares seed:"),
        picked: vec![],
    };
    picker.pick();
    s.check("first", &picker.picked[0]);
}
```

A test whose steps are code reads it with `s.seed()`. This is the type's own seed. The one that orders
threads is `world.threads.seed` ([Finding races](10-finding-races.md)).

## Next

[Testkits](17-testkits.md): give your users the helpers you wrote for yourself.
