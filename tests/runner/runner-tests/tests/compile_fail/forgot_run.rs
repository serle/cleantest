//! A forgotten `.run()`: a scenario built and dropped unrun is a compile error under
//! `-D unused-must-use`.
#![deny(unused_must_use)]
use cleantest::SutExt;
use programs::watchlist::Watchlist;

fn main() {
    Watchlist::scenario("sut: { capacity: 1 }"); //~ unused `Scenario` that must be used
}
