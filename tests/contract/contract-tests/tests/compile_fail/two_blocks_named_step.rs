//! Two `#[sut]` blocks on one ordinary type in one module, the second naming its own step enum:
//! the rule is by type, so a second step enum does not make a second SUT
//! (the contract binary checks the `//~` line against the `.stderr`).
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

#[sut(step = MoreTallyStep)] //~ duplicate definitions with name `Tally_has_one_sut_block__put_every_verb_in_it`
impl Tally {
    #[verb]
    pub fn double(&mut self) {
        self.n *= 2;
    }
}

fn main() {}
