//! The `#[verb]` mark as an author writes it: imported like `sut`, so a `-D warnings`
//! build passes; written by path or under `cfg_attr`; a raw name and a deprecated method are
//! steps. A forgotten mark is named in the load error. A world SUT with another parameter is
//! scripted at the instance the test names, with no world named.

use std::marker::PhantomData;

use cleantest::prelude::*;
use cleantest_contract::{Report, sut, verb};
use serde::Deserialize;
use worldports::World;
use worldports_host::Host;

/// A counter whose marks are spelled every way the attribute allows.
#[derive(Debug, Default, Deserialize, Report)]
#[serde(default)]
pub struct Tally {
    n: u32,
}

#[sut]
impl Tally {
    #[verb]
    pub fn record(&mut self, k: u32) {
        self.n += k;
    }
    #[verb]
    pub fn double(&mut self) {
        self.n *= 2;
    }
    #[cfg_attr(all(), verb)]
    pub fn halve(&mut self) {
        self.n /= 2;
    }
    #[cfg_attr(any(), verb)]
    #[expect(dead_code, reason = "unmarked on purpose: the scenario never calls it")]
    pub fn never(&mut self) {
        self.n = 0;
    }
    #[verb]
    pub fn r#move(&mut self, by: u32) {
        self.n += by;
    }
    #[deprecated = "a verb may be deprecated"]
    #[verb]
    pub fn old(&mut self) {
        self.n += 100;
    }
    #[expect(dead_code, reason = "unmarked on purpose: the scenario never calls it")]
    pub fn clear(&mut self) {
        self.n = 0;
    }
}

/// A block that marks nothing.
#[derive(Debug, Default, Deserialize, Report)]
#[serde(default)]
pub struct Empty {
    n: u32,
}

#[sut]
impl Empty {
    #[expect(dead_code, reason = "unmarked on purpose: the scenario never calls it")]
    pub fn add(&mut self) {
        self.n += 1;
    }
}

#[test]
fn every_spelling_of_the_mark_is_a_step() {
    Tally::scenario("steps: [{ record: 3 }, double, halve, { move: 4 }, old]\nexpect: { n: 107 }").run();
}

#[test]
fn a_mark_under_a_false_cfg_attr_is_no_step() {
    let e = Tally::scenario("steps: [never]").try_run().expect_err("not a step").to_string();
    expect(&e).contains_substring("unknown step `never`; Tally's steps: record, double, halve, move, old");
}

#[test]
fn a_forgotten_mark_is_named() {
    let e = Tally::scenario("steps: [clear]").try_run().expect_err("not a step").to_string();
    expect(&e).contains_substring("`clear` is a method of `Tally` but not a step: mark it `#[verb]` to script it (Tally's steps: record, double, halve, move, old)");
    let e = Empty::scenario("steps: [add]").try_run().expect_err("not a step").to_string();
    expect(&e).contains_substring("`add` is a method of `Empty` but not a step: `Empty`'s `#[sut]` block marks no method `#[verb]`");
}

/// A raw state.
#[derive(Debug)]
pub enum Raw {}
/// A calibrated state.
#[derive(Debug)]
pub enum Cal {}

/// A probe whose transition names its state through an alias.
#[sut(states = [Raw, Cal])]
#[derive(Debug, Report, Deserialize)]
pub struct Q<S> {
    offset: i32,
    #[serde(skip)]
    #[report(skip)]
    _s: PhantomData<S>,
}
/// The calibrated probe, under another name.
pub type CalQ = Q<Cal>;

#[sut(state)]
impl Q<Raw> {
    #[verb]
    pub fn cal(self) -> CalQ {
        Q { offset: self.offset, _s: PhantomData }
    }
}

#[test]
fn a_state_through_an_alias_is_refused_at_load() {
    let e = AnyQ::scenario("sut: { offset: 1 }\nsteps: [cal]").try_run().expect_err("refused at load").to_string();
    expect(&e).contains_substring("through a name #[sut] cannot see: write the state's type in full (`-> Q<Cal>`), so the step is a transition");
}

/// A ring generic over its item and its world.
#[derive(Debug, Report)]
pub struct GRing<T: Report, W: World = Host> {
    w: W,
    items: Vec<T>,
}
#[sut]
impl<T: Report + Clone + for<'de> Deserialize<'de> + 'static, W: World> GRing<T, W> {
    /// An empty ring in world `w`.
    pub fn in_world(w: W) -> Self {
        Self { w, items: vec![] }
    }
    /// Returns how many items the ring holds.
    #[verb]
    pub fn len(&self) -> usize {
        self.items.len()
    }
}

#[test]
fn a_generic_world_sut_names_no_world() {
    GRing::<u32>::scenario("steps: [{ len: ~, out: 0 }]").run();
}
