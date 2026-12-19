//! Kind dispatch without a runner feature: one directory, several types, chosen per file by a
//! `kind:` inside `system:` through serde's internally tagged enum.

use cleantest::{Capability, Detail, Emit, Matcher, prelude::*};
use programs::watchlist::{Refused, Watchlist, WatchlistStep};
use serde::{Deserialize, Deserializer};
use serde_yaml_ng::with::singleton_map_recursive;

/// The kinds this directory holds.
#[derive(Deserialize, Report)]
#[serde(tag = "kind")]
enum AnyWatchlist {
    Weekly(Watchlist),
    Monthly(Watchlist),
}

impl Sut for AnyWatchlist {
    type Step = WatchlistStep;
    type Refusal = Refused;
    fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::deserialize(d)
    }
    fn apply(&mut self, step: &WatchlistStep) -> Result<(), Refused> {
        match self {
            Self::Weekly(w) | Self::Monthly(w) => w.apply(step),
        }
    }
    fn perform(&mut self, step: &WatchlistStep, out: &mut Emit<'_>) -> Result<(), Refused> {
        match self {
            Self::Weekly(w) | Self::Monthly(w) => w.perform(step, out),
        }
    }
    // Everything else `#[sut]` wrote for `Watchlist`, forwarded, so the adapter loses nothing:
    // list-form arguments, the verbs an unknown step's message names, the consts and the hooks.
    // Invariants are typed by their SUT (`Invariant<Watchlist>`), so an adapter over a type that
    // has some writes its own `LIFTED_INVARIANTS`, each calling the kind's check.
    fn verb_params(verb: &str) -> Option<&'static [&'static str]> {
        <Watchlist as Sut>::verb_params(verb)
    }
    fn verb_names() -> Vec<String> {
        <Watchlist as Sut>::verb_names()
    }
    const CAPABILITIES: &'static [Capability] = <Watchlist as Sut>::CAPABILITIES;
    const SEED: Option<&'static str> = <Watchlist as Sut>::SEED;
    const MATCHERS: &'static [&'static dyn Matcher] = <Watchlist as Sut>::MATCHERS;
    fn emitted(&mut self, out: &mut Emit<'_>) {
        match self {
            Self::Weekly(w) | Self::Monthly(w) => w.emitted(out),
        }
    }
    fn skip(&self, why: Detail<'_>) -> bool {
        match self {
            Self::Weekly(w) | Self::Monthly(w) => w.skip(why),
        }
    }
    fn describe(&self, out: Detail<'_>) {
        match self {
            Self::Weekly(w) | Self::Monthly(w) => w.describe(out),
        }
    }
}

#[each_file("tests/scenarios/any_watchlist")]
fn any_watchlist(s: Scenario<AnyWatchlist>) {
    s.run();
}

#[test]
#[should_panic(expected = "unknown field `capasity`")]
fn a_misspelt_key_inside_a_kind_is_a_load_error() {
    AnyWatchlist::scenario("sut: { kind: Weekly, capacity: 2, capasity: 3 }\nsteps: [ { add: 5000 } ]").run();
}

#[test]
fn serde_refuses_it_with_and_without_the_singleton_map_reader() {
    let r: Result<AnyWatchlist, _> = serde_yaml_ng::from_str("{ kind: Weekly, capacity: 2, capasity: 3 }");
    assert!(r.is_err(), "plain serde_yaml_ng accepted it");
    let y: serde_yaml_ng::Value = serde_yaml_ng::from_str("{ kind: Weekly, capacity: 2, capasity: 3 }").unwrap();
    let r: Result<AnyWatchlist, _> = singleton_map_recursive::deserialize(y);
    assert!(r.is_err(), "singleton_map_recursive accepted it");
}

#[test]
fn the_adapter_forwards_list_arguments_and_the_verb_names() {
    AnyWatchlist::scenario("sut: { kind: Weekly, capacity: 2 }\nsteps:\n  - add: 5000\n  - roll: [5000, 5050]\nexpect: { Weekly: { capacity: 2, strikes: [5050] } }").run();
    let f = AnyWatchlist::scenario("sut: { kind: Weekly, capacity: 2 }\nsteps: [ { ad: 5000 } ]").try_run().unwrap_err();
    assert!(f.to_string().contains("unknown step `ad`; AnyWatchlist's steps: add, remove, take_lowest, roll, note"), "{f}");
}
