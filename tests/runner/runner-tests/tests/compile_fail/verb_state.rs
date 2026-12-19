//! Each method marked `#[verb]` here is a shape that cannot be a step: marking it is a compile
//! error at the method, carrying the text after `//~` on its line (`compile_fail.rs` checks it).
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
    pub fn find(&self, name: Option<&str>) -> bool { //~ its argument `name` is `Option<&str>`, which holds a borrow
        name.is_some()
    }
    #[verb]
    pub fn on(&mut self, f: &dyn Fn(u32)) { //~ its argument `f` is `&dyn Fn(u32)`, a trait object
        f(self.pages);
    }
    #[verb]
    pub fn pinned(self: Pin<&mut Self>) {} //~ its receiver is `self: Pin<&mut Self>`
    #[verb]
    pub fn expect(&self) -> u32 { //~ `expect` is a word of the scenario language
        self.pages
    }
}

#[derive(Debug)]
pub enum Off {}
#[derive(Debug)]
pub enum On {}
/// A heater.
#[sut(states = [Off, On])]
#[derive(Debug, Deserialize, Report)]
pub struct Heater<S> {
    watts: u32,
    #[serde(skip)]
    #[report(skip)]
    _s: PhantomData<S>,
}
#[sut(state)]
impl Heater<Off> {
    #[verb]
    pub fn try_on(self) -> Option<Heater<On>> { //~ it returns `Option<Heater<On>>`, a state of `Heater` inside another type
        (self.watts > 0).then_some(Heater { watts: self.watts, _s: PhantomData })
    }
}

fn main() {}
