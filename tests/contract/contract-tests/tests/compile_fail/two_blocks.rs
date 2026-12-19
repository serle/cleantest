//! Two `#[sut]` blocks on one ordinary type: an ordinary SUT's verbs are in one block, and the
//! second block's error names that rule (the contract binary checks the `//~` line against the `.stderr`).
#![allow(missing_docs, dead_code, reason = "a misuse fixture: only its compile error matters")]
use cleantest_contract::{Report, sut, verb};
use serde::Deserialize;

#[derive(Debug, Default, Deserialize, Report)]
pub struct Tally {
    n: u32,
}

#[sut]
impl Tally {
    #[verb]
    pub fn record(&mut self, k: u32) {
        self.n += k;
    }
}

#[sut] //~ the name `Tally_has_one_sut_block__put_every_verb_in_it` is defined multiple times
impl Tally {
    #[verb]
    pub fn double(&mut self) {
        self.n *= 2;
    }
}

fn main() {}
