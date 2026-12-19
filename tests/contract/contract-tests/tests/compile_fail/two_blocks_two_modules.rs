//! Two `#[sut]` blocks on one ordinary type, in two modules: the rule is the same wherever the
//! blocks are, and the second block's error names it (the contract binary checks the `//~` line against the `.stderr`).
#![allow(missing_docs, dead_code, reason = "a misuse fixture: only its compile error matters")]
use cleantest_contract::{Report, sut, verb};
use serde::Deserialize;

#[derive(Debug, Default, Deserialize, Report)]
pub struct Tally {
    n: u32,
}

mod a {
    use super::{Tally, sut, verb};
    #[sut]
    impl Tally {
        #[verb]
        pub fn record(&mut self, k: u32) {
            self.n += k;
        }
    }
}

mod b {
    use super::{Tally, sut, verb};
    #[sut] //~ duplicate definitions with name `Tally_has_one_sut_block__put_every_verb_in_it`
    impl Tally {
        #[verb]
        pub fn double(&mut self) {
            self.n *= 2;
        }
    }
}

fn main() {}
