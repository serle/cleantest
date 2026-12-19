//! `Option` and `Result`, with a matcher for what is inside.
use cleantest::prelude::*;

#[test]
fn a_best_bid_and_an_order_reply() {
    let best_bid: Option<f64> = Some(12.10);
    let best_ask: Option<f64> = None;
    expect(&best_bid).some(m::gt(12));
    expect(&best_ask).none();
    let placed: Result<u32, &str> = Ok(7);
    let rejected: Result<u32, &str> = Err("crossed: bid 12.30 >= ask 12.20");
    expect(&placed).ok(7);
    expect(&rejected).err(m::starts_with("crossed"));
}
