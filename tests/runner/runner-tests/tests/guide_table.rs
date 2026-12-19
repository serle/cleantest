//! Many rows of one function; a row's `build_error:` expects the input refused
//! by the type's own `Deserialize`.
use core::fmt::{self, Display, Formatter};

use cleantest::prelude::*;
use serde::Deserialize;

/// An SPX strike: a multiple of 5.
#[derive(Deserialize)]
#[serde(try_from = "u32")]
struct Strike(u32);

/// A strike off the 5-point grid.
#[derive(Debug)]
struct OffGrid(u32);

impl Display for OffGrid {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{} is not on the 5-point grid", self.0)
    }
}

impl TryFrom<u32> for Strike {
    type Error = OffGrid;
    fn try_from(k: u32) -> Result<Self, OffGrid> {
        if k.is_multiple_of(5) { Ok(Self(k)) } else { Err(OffGrid(k)) }
    }
}

/// The strikes of a call spread: the call bought at `strike`, the call sold `width` above it.
#[test]
fn a_call_spread_buys_one_strike_and_sells_a_higher_one() {
    table(
        |(strike, width): (Strike, u32)| [strike.0, strike.0 + width],
        r"
        - { case: fifty_wide, given: [5000, 50], expect: [5000, 5050] }
        - { case: five_wide, given: [5000, 5], expect: [5000, 5005] }
        - { case: off_grid, given: [5002, 50], build_error: not on the 5-point grid }
        ",
    );
}
