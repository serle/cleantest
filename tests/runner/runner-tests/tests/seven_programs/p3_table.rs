//! P3: a table of SPX option payoffs. Enum values are written as their Rust names (`Call`).
use cleantest::prelude::*;
use serde::Deserialize;

#[derive(Deserialize)]
enum Right {
    Call,
    Put,
}

#[derive(Deserialize)]
struct Contract {
    right: Right,
    strike: u32,
    spot: u32,
}

/// Intrinsic value: what exercising now would pay, in index points, never below zero.
fn intrinsic(c: &Contract) -> u32 {
    match c.right {
        Right::Call => c.spot.saturating_sub(c.strike),
        Right::Put => c.strike.saturating_sub(c.spot),
    }
}

#[test]
fn intrinsic_value_of_spx_options() {
    table(
        |c: Contract| intrinsic(&c),
        r"
        - { given: { right: Call, strike: 5000, spot: 5100 }, expect: 100 }
        - { given: { right: Call, strike: 5200, spot: 5100 }, expect: 0 }
        - { given: { right: Put,  strike: 5200, spot: 5100 }, expect: 100 }
        - { given: { right: Put,  strike: 5100, spot: 5100 }, expect: 0 }
        ",
    );
}
