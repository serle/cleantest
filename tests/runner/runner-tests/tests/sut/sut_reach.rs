//! What `#[sut]` sees and refuses at run time.
use std::convert::Infallible;

use cleantest::{prelude::*, sut};
use serde::Deserialize;

#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
enum Refused {
    Halted,
}

/// A `Result` reached through an alias whose last segment is not `Result`: marked, it is a
/// compile error at its type (the compile-fail case `verb_types`, `outcome`), so an `Err` is never
/// passed off as an output; unmarked, as here, the method is no step.
type Outcome<T> = Result<T, Refused>;

#[derive(Deserialize, Report)]
#[report(crate = ::cleantest)]
struct Venue {
    open: bool,
}

#[sut(crate = ::cleantest)]
impl Venue {
    pub fn halt(&mut self) -> Outcome<()> {
        self.open = false;
        Err(Refused::Halted)
    }
    #[verb]
    pub fn route(&mut self, symbol: String, qty: u32) {
        let _ = (symbol, qty);
    }
}

#[test]
fn a_result_through_an_alias_is_no_step_unless_marked() {
    let f = Venue::scenario("sut: { open: true }\nsteps: [ halt ]").try_run().err().map(|f| f.to_string()).unwrap_or_default();
    assert!(f.contains("`halt` is a method of `Venue` but not a step: mark it `#[verb]` to script it (Venue's steps: route)"), "{f}");
    assert!(f.contains("the scenario did not load"), "{f}");
    // Code calls it as written.
    let mut v = Venue { open: true };
    assert!(v.halt().is_err() && !v.open);
}

#[test]
fn an_unknown_argument_of_a_verb_is_a_load_error() {
    let f = Venue::scenario("sut: { open: true }\nsteps: [ { route: { symbol: SPX, qyt: 1 } } ]")
        .try_run()
        .err()
        .map(|f| f.to_string())
        .unwrap_or_default();
    assert!(f.contains("unknown field `qyt`, expected `symbol` or `qty`"), "{f}");
}

#[derive(Deserialize, Report)]
#[report(crate = ::cleantest)]
#[serde(rename_all = "snake_case")]
enum Right {
    Call,
    PutSpread,
}

#[derive(Deserialize, Report)]
#[report(crate = ::cleantest)]
#[serde(rename_all = "camelCase")]
struct Leg {
    strike_price: u32,
    right: Right,
}

#[test]
fn report_follows_serde_renames_so_yaml_reads_one_spelling() {
    let leg: Leg = serde_yaml_ng::from_str("{ strikePrice: 5000, right: put_spread }").expect("parses");
    expect(&leg).is("{ strikePrice: 5000, right: put_spread }");
    expect(&Right::Call).eq("call");
}

/// A hand `impl Sut` over a `Deserialize` type that writes no `from_sut`: `sut:` is
/// refused with the cause and both doors, by the type's own name.
#[derive(Deserialize, Report, Default)]
#[report(crate = ::cleantest)]
struct Tally {
    n: u32,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum TallyStep {
    Add(u32),
}
impl Sut for Tally {
    type Step = TallyStep;
    type Refusal = Infallible;
    fn apply(&mut self, step: &TallyStep) -> Result<(), Self::Refusal> {
        let TallyStep::Add(n) = step;
        self.n += n;
        Ok(())
    }
}

#[test]
fn a_hand_sut_without_from_sut_is_told_how_to_write_it() {
    let f = Tally::scenario("sut: { n: 0 }\nsteps: [ add: 2 ]").try_run().err().map(|f| f.to_string()).unwrap_or_default();
    assert!(
        f.contains("`Tally`'s `impl Sut` writes no `from_sut`, so `sut:` cannot build it: if `Tally` derives `Deserialize`, write `fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> { Self::deserialize(d) }`; otherwise build the start in code and pass it with `.with_sut(start)`"),
        "{f}"
    );
    Tally::scenario("steps: [ add: 2 ]\nexpect: { n: 2 }").with_sut(Tally::default()).run();
}
