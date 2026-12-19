//! `#[verb]` on a free function that does not take the child's world: an error at the function,
//! since a free `#[verb]` is a child's entry, `fn name(w: SimWorld) -> R` (the `//~` line is
//! checked against the `.stderr`).
#![allow(missing_docs, dead_code, reason = "a misuse fixture: only its compile error matters")]
use cleantest_contract::verb;

#[verb]
pub fn reprice(strike: u32) -> u32 { //~ a free `#[verb]` is a child's entry
    strike + 5
}

fn main() {}
