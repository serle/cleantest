//! The YAML lists the steps, their outputs and refusals; the test performs
//! each one in Rust, and the script checks it is the step it expects. `retain` takes a function,
//! so it cannot be data; the steps beside it are listed the same way, so the YAML holds the order.
use cleantest::prelude::*;
use programs::watchlist::Watchlist;

#[test]
fn the_test_performs_the_listed_steps() {
    let s = Scenario::from_yaml(
        r"
        sut: { capacity: 3 }
        steps:
          - add: 4950
          - add: 5000
          - add: 5000
            expect_error: { Listed: { strike: 5000 } }
          - add: 5050
          - expect: { capacity: 3, strikes: [4950, 5000, 5050] }
          - retain: 5000
            out: 1
        expect: { capacity: 3, strikes: [5000, 5050] }
        ",
    );
    let mut list: Watchlist = s.sut();
    s.attempt("add", |strike| list.add(strike));
    s.attempt("add", |strike| list.add(strike));
    s.attempt("add", |strike| list.add(strike));
    s.attempt("add", |strike| list.add(strike));
    s.checkpoint(&list);
    s.step("retain", |floor: u32| list.retain(|strike| strike >= floor));
    s.finish(&list);
}
