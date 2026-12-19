//! `T::scenario_file(path)`, relative to the package root; and
//! `#[verb]`: only a marked method is a step, so an unmarked `pub fn(&mut self)` is none.
use cleantest::prelude::*;
use programs::book::OrderBook;
use serde::Deserialize;

#[test]
fn one_file_of_steps() {
    OrderBook::scenario_file("tests/scenarios/guide/book/one_level.yaml").run();
}

#[derive(Deserialize, Report)]
struct Tally {
    trades: u32,
}

#[sut]
impl Tally {
    #[verb]
    pub fn record(&mut self) {
        self.trades += 1;
    }
    pub fn clear(&mut self) {
        self.trades = 0;
    }
}

#[test]
fn an_unmarked_method_is_not_a_step() {
    let failure = Tally::scenario("sut: { trades: 0 }\nsteps: [ record, clear ]").try_run().unwrap_err();
    expect(&failure.to_string()).contains_substring("`clear` is a method of `Tally` but not a step: mark it `#[verb]` to script it (Tally's steps: record)");
    let mut tally = Tally { trades: 2 };
    tally.clear();
    expect(&tally.trades).eq(0);
}
