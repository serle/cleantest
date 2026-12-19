//! `#[sut(state)]` on a typestate block that marks no `#[verb]` and holds no `in_world`: the
//! block adds nothing to the machine, so the attribute is an error at its self type
//! (`compile_fail.rs` checks the `//~` line). The same block with no attribute compiles.
#![allow(missing_docs, dead_code, reason = "a fixture: only the marked error matters, not its unused items")]
use core::marker::PhantomData;

use cleantest_contract::{Report, sut, verb};
use serde::Deserialize;

pub enum Raw {}
pub enum Cal {}

#[sut(states = [Raw, Cal])]
#[derive(Debug, Report, Deserialize)]
pub struct Probe<S> {
    offset: i32,
    #[serde(skip)]
    #[report(skip)]
    _s: PhantomData<S>,
}

#[sut(state)]
impl Probe<Raw> {
    #[verb]
    pub fn calibrate(self) -> Probe<Cal> {
        Probe { offset: self.offset, _s: PhantomData }
    }
}

#[sut(state)]
impl Probe<Cal> { //~ this `#[sut(state)]` block marks no method `#[verb]` and holds no `in_world`
    pub fn offset(&self) -> i32 {
        self.offset
    }
}

fn main() {}
