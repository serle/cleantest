//! `#[verb]` on a method of an impl block with no `#[sut]`: an error at the method
//! (the contract binary checks the `//~` line against the `.stderr`).
#![allow(missing_docs, dead_code, reason = "a misuse fixture: only its compile error matters")]
use cleantest_contract::verb;

pub struct Quote {
    strike: u32,
}
impl Quote {
    #[verb]
    pub fn bump(&mut self) { //~ `#[verb]` belongs on a method of a `#[sut]` or `#[sut(state)]` impl block
        self.strike += 5;
    }
}

fn main() {}
