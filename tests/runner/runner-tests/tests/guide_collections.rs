//! Lists, as a whole and item by item.
use cleantest::prelude::*;

#[test]
fn a_strike_ladder_is_sorted_unique_and_in_range() {
    let strikes = vec![4950, 5000, 5050];
    expect(&strikes).len(3).is_sorted().all_unique().each(m::gt(4900));
    expect(&strikes).contains(5000).superset_of([5000, 4950]).subset_of([4900, 4950, 5000, 5050]);
    expect(&strikes).unordered_elements_are([5050, 4950, 5000]).not(m::is_empty());
}
