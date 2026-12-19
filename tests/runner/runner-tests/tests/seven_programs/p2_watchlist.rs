//! P2: steps as data (mode 1). `#[sut]` on Watchlist's own impl made it scriptable.
use cleantest::prelude::*;
use programs::watchlist::Watchlist;

#[test]
fn a_full_watchlist_refuses_and_keeps_its_strikes() {
    Watchlist::scenario(
        r"
        sut: { capacity: 2 }
        steps:
          - add: 5000
          - add: 5050
          - add: 5100
            expect_error: Full
          - remove: 5000
        expect: { capacity: 2, strikes: [5050] }
        ",
    )
    .run();
}

// A verb's return value is the step's `out:`; a verb of no
// argument is a bare entry; two arguments take a map; a data refusal is matched by its fields.
#[test]
fn a_returned_value_is_the_steps_out() {
    Watchlist::scenario(
        r"
        sut: { capacity: 3, strikes: [5100, 5000] }
        steps:
          - take_lowest:
            out: 5000
          - roll: { from: 5100, to: 5200 }
          - note: spx weeklies
            out: 12
          - add: 5200
            expect_error: { Listed: { strike: 5200 } }
          - take_lowest:
            out: 5200
          - take_lowest:
            out: null
        expect: { capacity: 3, strikes: [] }
        ",
    )
    .run();
}

// A directory: one test per file, named `watchlist::<file stem>`.
#[each_file("tests/scenarios/watchlist")]
fn watchlist(s: Scenario<Watchlist>) {
    s.run();
}

/// A tag is a name segment: these tests are `shm::watchlist::<stem>`, and the nextest snippet's
/// `test(/(^|::)shm::/)` puts them in the serial `shm` group.
mod shm {
    use super::*;

    #[each_file("tests/scenarios/watchlist")]
    fn watchlist(s: Scenario<Watchlist>) {
        s.run();
    }
}
