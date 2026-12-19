//! A crate that renames its `cleantest-contract` dependency (`ct`): one `extern crate` line at
//! its root gives every macro the name its expansion uses, so the derives, `#[sut]` with its
//! `#[verb]`s, and `invariants!` build with no `crate =` key.

extern crate ct as cleantest_contract;

use ct::{Detail, Report, invariants, sut, verb};
use serde::Deserialize;

/// A tally of SPX contracts filled.
#[derive(Debug, Default, Deserialize, Report)]
pub struct Fills {
    /// Contracts filled so far.
    pub filled: u32,
}

#[sut]
impl Fills {
    /// Records `n` more contracts filled.
    #[verb]
    pub fn fill(&mut self, n: u32) {
        self.filled += n;
    }
}

/// A tally never goes past the day's limit of contracts.
fn within_limit(f: &Fills, _why: Detail<'_>) -> bool {
    f.filled <= 1_000
}
invariants!(Fills: within_limit);

#[cfg(test)]
mod tests {
    use ct::Invariants;

    use super::Fills;

    #[test]
    fn the_macros_resolve_through_the_renamed_dependency() {
        let mut f = Fills::default();
        f.fill(3);
        let mut why = String::new();
        let checks: Vec<(&str, bool)> = <Fills as Invariants>::INVARIANTS.iter().map(|(n, c)| (*n, c(&f, &mut why))).collect();
        assert_eq!(checks, [("within_limit", true)]);
    }
}
