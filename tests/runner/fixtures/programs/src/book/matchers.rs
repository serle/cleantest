//! The order book's custom matchers: one definition, named in YAML as
//! `$satisfies` and used in Rust as `.satisfies(..)`.
use cleantest_contract::{Detail, Matcher, Tree};

/// Fills in price-time priority: prices never improve along the list, and among equal prices
/// the sequence numbers rise. YAML: `{ $satisfies: price_time_ordered }`; Rust:
/// `.satisfies(PriceTimeOrdered)`.
#[derive(Debug)]
pub struct PriceTimeOrdered;
impl Matcher for PriceTimeOrdered {
    fn check(&self, fills: &Tree, why: Detail<'_>) -> bool {
        let key = |f: &Tree| (f.get("price").and_then(Tree::as_f64).unwrap_or(f64::NAN), f.get("seq").and_then(Tree::as_f64).unwrap_or(f64::NAN));
        let items = fills.items();
        for (i, w) in items.windows(2).enumerate() {
            let (a, b) = (key(&w[0]), key(&w[1]));
            if a.0 > b.0 || (a.0 == b.0 && a.1 >= b.1) {
                write!(why, "[{}] at {} (seq {}) comes before [{}] at {} (seq {})", i, a.0, a.1, i + 1, b.0, b.1);
                return false;
            }
        }
        true
    }
}

/// A price on the tick grid; the argument is the tick: `{ $satisfies: { on_tick: 0.05 } }`.
#[derive(Debug)]
pub struct OnTick;
impl Matcher for OnTick {
    fn check_with(&self, price: &Tree, tick: &Tree, why: Detail<'_>) -> bool {
        let (Some(p), Some(t)) = (price.as_f64(), tick.as_f64()) else {
            write!(why, "needs a price and a tick");
            return false;
        };
        let steps = p / t;
        let ok = (steps - steps.round()).abs() < 1e-6;
        if !ok {
            write!(why, "{p} is {:.2} ticks of {t}", steps);
        }
        ok
    }
}
