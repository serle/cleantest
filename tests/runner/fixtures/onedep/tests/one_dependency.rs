//! One dev-dependency: a test derives `Report`, scripts a test-side type with `#[sut]`, and reads
//! a duration in the one grammar, with `cleantest` alone (and serde for `Deserialize`).
use core::time::Duration;

use cleantest::prelude::*;
use serde::Deserialize;

#[derive(Debug, Report)]
struct Fill {
    price: f64,
    qty: u32,
}

/// A test-side type a scenario builds and drives.
#[derive(Default, Deserialize, Report)]
#[serde(default)]
struct Tape {
    n: u32,
}

#[sut]
impl Tape {
    #[verb]
    pub fn print(&mut self) {
        self.n += 1;
    }
}

/// A test-side type whose config holds a duration, read in the one grammar.
#[derive(Deserialize, Report)]
struct Timer {
    #[serde(with = "cleantest::duration")]
    timeout: Duration,
    #[serde(default)]
    fired: bool,
}

#[sut]
impl Timer {
    #[verb]
    pub fn fire(&mut self) {
        self.fired = true;
    }
}

#[test]
fn a_derive_and_a_sut_with_one_dev_dependency() {
    expect(&Fill { price: 12.1, qty: 2 }).is("{ price: 12.1, qty: 2 }");
    Tape::scenario("steps: [ print ]\nexpect: { n: 1 }").run();
}

#[test]
fn a_duration_in_sut_reads_the_one_grammar() {
    Timer::scenario("sut: { timeout: 2min }\nsteps: [ fire ]\nexpect: { timeout: 120s, fired: true }").run();
    let f = Timer::scenario("sut: { timeout: 2m }\nsteps: [ fire ]\nexpect: { fired: true }")
        .try_run()
        .expect_err("a `2m` timeout is refused at load");
    expect(&f.to_string()).contains_substring("`2m` is not a duration: minutes are `min` (`m` is mebibytes)");
}
