//! Two `#[sut]` blocks on one instance of a generic type: the instance is one type, so the
//! one-block rule names it by its whole type (`Ring<u64>` is `RingU64`), while two instances
//! (`Ring<u64>`, `Ring<u32>`) are two types and compile (`private_step_arg.rs`).
#![allow(missing_docs, dead_code, reason = "a misuse fixture: only its compile error matters")]
use cleantest_contract::{Report, sut, verb};
use serde::Deserialize;

#[derive(Debug, Default, Deserialize, Report)]
pub struct Ring<T> {
    items: Vec<T>,
}

#[sut]
impl Ring<u64> {
    #[verb]
    pub fn push(&mut self, v: u64) {
        self.items.push(v);
    }
}

#[sut] //~ the name `RingU64_has_one_sut_block__put_every_verb_in_it` is defined multiple times
impl Ring<u64> {
    #[verb]
    pub fn pop(&mut self) {
        self.items.pop();
    }
}

fn main() {}
