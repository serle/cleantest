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
