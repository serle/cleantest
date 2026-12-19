//! The workspace's integration tests reach `programs::harness` through the
//! non-default `harness` feature, which the package's own dev-dependency turns on; the harness
//! re-exports the public kit, so the kit's names are there too.
use cleantest::expect;
use programs::harness::{book_with_ladder, watchlist_holding};

#[test]
fn the_harness_seam_builds_a_full_watchlist() {
    let w = watchlist_holding(&[5000, 5050]);
    expect(&w).is("{ capacity: 2, strikes: [5000, 5050] }");
}

#[test]
fn the_harness_holds_the_kit() {
    let mut book = book_with_ladder(12.20, 3, 0.05, 2);
    expect(&book.buy(5, 12.30)).len(3);
}
