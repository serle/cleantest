//! P2's file shape driven in code (mode 2): the verbs are performed by the test.
use cleantest::prelude::*;
use programs::watchlist::Watchlist;

#[each_file("tests/scenarios/watchlist_in_code")]
fn watchlist_in_code(s: Scenario) {
    let mut w: Watchlist = s.sut();
    s.attempt("add", |strike| w.add(strike));
    s.attempt("add", |strike| w.add(strike));
    s.attempt("add", |strike| w.add(strike));
    s.checkpoint(&w);
    s.step("take_lowest", || w.take_lowest());
    s.finish(&w);
}
