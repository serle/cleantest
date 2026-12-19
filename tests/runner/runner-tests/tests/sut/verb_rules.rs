//! Which methods of a `#[sut]` type are steps: plain `#[sut]` on a concrete instance is an
//! ordinary SUT; a method is a verb when it is marked and its types say so, and a script naming
//! any other is told why; a start built in code needs no `Deserialize`; a verb compiled out is no
//! step; an invariant written for one kind is checked for that kind; a typestate that stores a
//! resource generic over its world is scripted.

use std::marker::PhantomData;

use cleantest::prelude::*;
use cleantest_contract::{Detail, Report, invariants, sut};
use programs::probe::AnyProbe;
use serde::Deserialize;
use worldports::World;
use worldports_host::Host;

/// A ring of `u64`: an ordinary SUT whose impl block names a concrete instance.
#[derive(Debug, Deserialize, Report)]
pub struct Ring<T> {
    items: Vec<T>,
}
#[sut]
impl Ring<u64> {
    /// Pushes one item.
    #[verb]
    pub fn push(&mut self, x: u64) {
        self.items.push(x);
    }
}

#[test]
fn plain_sut_on_a_concrete_instance_is_an_ordinary_sut() {
    Ring::<u64>::scenario(
        "
        sut: { items: [] }
        steps: [{ push: 3 }, { push: 4 }]
        expect: { items: [3, 4] }
        ",
    )
    .run();
}

/// A leg of a chain: no `Report`, so a method returning it is no verb.
#[derive(Debug)]
pub struct Leg {
    /// The strike.
    pub strike: u32,
}

/// Why a refresh failed.
#[derive(Debug, Report)]
pub enum Stale {
    /// The quotes are older than the floor.
    Old,
}

/// An option chain with the accessors a Rust API has: none of them blocks `#[sut]`.
#[derive(Debug, Report)]
pub struct Chain {
    strikes: Vec<u32>,
    #[report(skip)]
    legs: Vec<Leg>,
}
#[sut]
impl Chain {
    /// A chain with no legs, built in code: `Chain` has no `Deserialize`.
    #[must_use]
    pub fn new() -> Self {
        Self { strikes: vec![], legs: vec![] }
    }
    /// Adds a leg.
    #[verb]
    pub fn add(&mut self, strike: u32) {
        self.strikes.push(strike);
        self.legs.push(Leg { strike });
    }
    /// The leg at `i`.
    #[must_use]
    pub fn leg(&self, i: usize) -> Option<&Leg> {
        self.legs.get(i)
    }
    /// The legs from a strike up.
    pub fn legs_from(&self, from: u32) -> impl Iterator<Item = &Leg> + '_ {
        self.legs.iter().filter(move |l| l.strike >= from)
    }
    /// Re-reads the quotes: a `&self` action whose output reports, so a verb.
    ///
    /// # Errors
    /// `Old` when there is no leg.
    #[verb]
    pub fn refresh(&self) -> Result<(), Stale> {
        if self.legs.is_empty() { Err(Stale::Old) } else { Ok(()) }
    }
    /// Ends the chain: takes `self`, so no step of an ordinary SUT.
    #[must_use]
    pub fn finish(self) -> u32 {
        self.strikes.iter().sum()
    }
    /// Clears every leg; skipped.
    pub fn clear(&mut self) {
        self.legs.clear();
    }
    /// A fault only a build with a cfg no build sets has: compiled out everywhere.
    #[cfg(any())]
    #[verb]
    pub fn fault(&mut self) {
        self.strikes.clear();
    }
}
impl Default for Chain {
    fn default() -> Self {
        Self::new()
    }
}

#[test]
fn a_start_built_in_code_needs_no_deserialize() {
    Chain::scenario(
        "
        steps: [{ add: 5000 }, { add: 5050 }, refresh]
        expect: { strikes: [5000, 5050] }
        ",
    )
    .with_sut(Chain::new())
    .run();
}

#[test]
fn sut_on_a_type_with_no_deserialize_is_a_load_error_naming_the_door_in_code() {
    let f = Chain::scenario("sut: { strikes: [] }\nsteps: [{ add: 1 }]").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("`.with_sut(");
    assert!(!f.contains("consider adding `#[derive"), "serde's advice is never shown");
}

#[test]
fn an_unmarked_method_is_no_step_and_a_script_naming_it_is_told_the_steps() {
    // `leg`, `legs_from`, `finish` and `clear` are unmarked: left as written, and no step.
    for m in ["leg", "legs_from", "finish", "clear"] {
        let f = Chain::scenario(&format!("steps: [{m}]")).with_sut(Chain::new()).try_run().unwrap_err().to_string();
        expect(&f).contains_substring(&format!("`{m}` is a method of `Chain` but not a step: mark it `#[verb]` to script it (Chain's steps: add, refresh)"));
    }
    // Each is still a method: code calls it.
    let mut c = Chain::new();
    c.add(5000);
    assert!(c.leg(0).is_some());
    assert_eq!(c.legs_from(5000).count(), 1);
    c.clear();
    assert_eq!(c.finish(), 5000);
}

#[test]
fn a_verb_compiled_out_is_no_step() {
    let f = Chain::scenario("steps: [fault]").with_sut(Chain::new()).try_run().unwrap_err().to_string();
    expect(&f).contains_substring("unknown step `fault`");
}

/// A kind of memory.
#[derive(Clone, Debug, Default, Deserialize, Report)]
pub struct Small;
/// Another kind.
#[derive(Clone, Debug, Default, Deserialize, Report)]
pub struct Large;
/// Filled.
#[derive(Debug)]
pub enum Filled {}

/// A cache of kind `K`, scripted at each listed kind.
#[sut(states = [Filled], kinds(K = [Small, Large]))]
#[derive(Debug, Report, Deserialize)]
pub struct Cache<K, S> {
    #[serde(default)]
    kind: K,
    n: u32,
    #[serde(skip)]
    #[report(skip)]
    _s: PhantomData<S>,
}
#[sut(state)]
impl<K> Cache<K, Filled> {
    /// Adds `k` entries.
    #[verb]
    pub fn grow(&mut self, k: u32) {
        self.n += k;
    }
}

/// An invariant written for one kind (`Cache<Small, Filled>`) is checked for that kind.
fn small_stays_small(c: &Cache<Small, Filled>, why: Detail<'_>) -> bool {
    write!(why, "n {}", c.n);
    c.n < 1000
}
invariants!(Cache<Small, Filled>: small_stays_small);

#[test]
fn an_invariant_written_for_one_kind_is_checked_for_it() {
    let f = AnyCache::<Small>::scenario("sut: { n: 1 }\nsteps: [{ grow: 5000 }]").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("invariant small_stays_small broke: n 5001");
    AnyCache::<Large>::scenario("sut: { n: 1 }\nsteps: [{ grow: 5000 }]\nexpect: { state: Filled, kind: Large, n: 5001 }").run();
}

/// Off.
#[derive(Debug)]
pub enum Off {}
/// On.
#[derive(Debug)]
pub enum On {}

/// A heater whose start may fail with no reason: `Option<Heater<On>>`.
#[sut(states = [Off, On])]
#[derive(Debug, Report, Deserialize)]
pub struct Heater<S> {
    watts: u32,
    #[serde(skip)]
    #[report(skip)]
    _s: PhantomData<S>,
}
impl Heater<Off> {
    /// Switches on, or gives `None` when there is no power.
    #[must_use]
    #[expect(dead_code, reason = "unmarked on purpose: the scenario never calls it")]
    pub fn try_on(self) -> Option<Heater<On>> {
        (self.watts > 0).then_some(Heater { watts: self.watts, _s: PhantomData })
    }
}

#[test]
fn an_unmarked_transition_is_no_step() {
    // `try_on` is unmarked; marked, it is an error at the method (`compile_fail/verb_state.rs`).
    let f = AnyHeater::scenario("sut: { watts: 5 }\nsteps: [try_on]").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("unknown step `try_on`");
    assert!(include_str!("../compile_fail/verb_state.rs").contains("pub fn try_on(self) -> Option<Heater<On>> { //~ it returns `Option<Heater<On>>`, a state of `Heater` inside another type"));
}

/// `run_into()` returns the machine; a test takes its value out by matching the state's variant
/// (the hidden `__Gone` variant makes a `match` end in `_`).
#[test]
fn run_into_returns_the_machine_and_a_match_takes_the_state_out() {
    let probe = AnyProbe::scenario("sut: { sensor: t1, offset: -0.5 }\nsteps: [{ calibrate: 0.75 }]").run_into();
    let AnyProbe::Calibrated(p) = probe else { panic!("not calibrated") };
    expect(&p.offset()).eq(0.25);
}

/// Off, for a valve.
#[derive(Debug)]
pub enum Shut {}

/// A valve whose fault verb is compiled out: a typestate block's `#[cfg]` is carried.
#[sut(states = [Shut])]
#[derive(Debug, Report, Deserialize)]
pub struct Valve<S> {
    turns: u32,
    #[serde(skip)]
    #[report(skip)]
    _s: PhantomData<S>,
}
#[sut(state)]
impl Valve<Shut> {
    /// Turns the handle once.
    #[verb]
    pub fn turn(&mut self) {
        self.turns += 1;
    }
    /// A fault only a build with a cfg no build sets has: compiled out everywhere.
    #[cfg(any())]
    #[verb]
    pub fn jam(&mut self) {
        self.turns = 0;
    }
}

#[test]
fn a_typestate_verb_compiled_out_is_no_step() {
    AnyValve::scenario("sut: { turns: 0 }\nsteps: [turn]\nexpect: { state: Shut, turns: 1 }").run();
    let f = AnyValve::scenario("sut: { turns: 0 }\nsteps: [jam]").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("unknown step `jam`; AnyValve's steps: turn");
}

/// A resource a part hands back, generic over the world for its type alone: it
/// holds no `W`.
#[derive(Debug, Report)]
pub struct Lease<W: World> {
    bytes: usize,
    #[report(skip)]
    _w: PhantomData<fn() -> W>,
}
/// Free.
#[derive(Debug)]
pub enum Free {}
/// Held.
#[derive(Debug)]
pub enum Held {}

/// A segment that stores its resource, never the world.
#[sut(states = [Free, Held])]
#[derive(Debug, Report)]
pub struct Segment<S, W: World = Host> {
    lease: Lease<W>,
    #[report(skip)]
    _s: PhantomData<S>,
}
#[sut(state)]
impl<W: World> Segment<Free, W> {
    /// A free segment of `bytes`, leased in world `w`.
    #[must_use]
    pub fn lease(_w: &W, bytes: usize) -> Self {
        Self {
            lease: Lease { bytes, _w: PhantomData },
            _s: PhantomData,
        }
    }
    /// Takes the segment.
    #[must_use]
    #[verb]
    pub fn hold(self) -> Segment<Held, W> {
        Segment { lease: self.lease, _s: PhantomData }
    }
}

#[test]
fn a_typestate_that_stores_a_resource_generic_over_its_world_is_scripted() {
    let s = AnySegment::scenario("steps: [hold]\nexpect: { state: Held, lease: { bytes: 4096 } }");
    let start = Segment::lease(&s.world(), 4096);
    s.with_sut(start).run();
}
