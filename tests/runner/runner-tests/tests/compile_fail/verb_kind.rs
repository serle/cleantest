//! A marked verb whose argument needs something of the kind (`K::Cfg: Deserialize`), in a
//! typestate that lists a kind lacking it (`Gpu`): a compile error for `P<Gpu, Idle>`, whose
//! unmet bound is introduced at the argument's type (`//~` on its line, checked by `compile_fail.rs`).
#![allow(missing_docs, unused_imports, dead_code, reason = "a fixture: only the marked error matters, not its unused items")]
use std::{marker::PhantomData, pin::Pin};

use cleantest::prelude::*;
use cleantest_contract::{GiveBack, Report, sut};
use serde::Deserialize;

/// What a kind of block is.
pub trait Kind: Report + Default + 'static {
    /// Its configuration.
    type Cfg;
}
/// A kind whose configuration reads from a step.
#[derive(Clone, Debug, Default, Deserialize, Report)]
pub struct Anon;
/// Anon's configuration.
#[derive(Debug, Deserialize)]
pub struct AnonCfg {
    pub pages: u32,
}
impl Kind for Anon {
    type Cfg = AnonCfg;
}
/// A kind whose configuration does not read from a step, and which does not report as a value
/// of a step.
#[derive(Clone, Debug, Default, Deserialize, Report)]
pub struct Gpu;
/// Gpu's configuration: no `Deserialize`.
#[derive(Debug)]
pub struct GpuCfg;
impl Kind for Gpu {
    type Cfg = GpuCfg;
}

#[derive(Debug)]
pub enum Idle {}
#[derive(Debug)]
pub enum Busy {}
#[derive(Debug)]
pub enum Done {}

/// A block of kind `K`: the struct is named `P`, as a user may name a type.
#[sut(states = [Idle, Busy, Done], kinds(K = [Anon, Gpu]))]
#[derive(Debug, Deserialize, Report)]
pub struct P<K: Kind, S> {
    #[serde(default)]
    kind: K,
    pages: u32,
    #[serde(skip)]
    #[report(skip)]
    _s: PhantomData<S>,
}

/// A refusal that hands the block back in the state its transition was called on.
#[derive(Debug)]
pub struct Back<K: Kind>(P<K, Idle>);
impl<K: Kind> GiveBack for Back<K> {
    type Value = P<K, Idle>;
    type Refusal = &'static str;
    fn give_back(self) -> (Option<P<K, Idle>>, &'static str) {
        (Some(self.0), "busy")
    }
}
/// A refusal that hands it back in another state.
#[derive(Debug)]
pub struct Ahead<K: Kind>(P<K, Done>);
impl<K: Kind> GiveBack for Ahead<K> {
    type Value = P<K, Done>;
    type Refusal = &'static str;
    fn give_back(self) -> (Option<P<K, Done>>, &'static str) {
        (Some(self.0), "ahead")
    }
}

#[sut(state)]
impl<K: Kind> P<K, Idle> {
    #[verb]
    pub fn grow(&mut self, by: u32) {
        self.pages += by;
    }
    #[verb]
    pub fn set(&mut self, c: K::Cfg) { //~ `GpuCfg: serde::Deserialize<'de>`
        let _ = c;
        self.pages += 1;
    }
}

fn main() {}
