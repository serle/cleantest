//! A scenario that declares simulated cards and a fault on one: the document holds the machine,
//! the steps run the program once per seed, and the checks are compared in every run.

use core::time::Duration;

use cleantest::prelude::*;
use tickcard::{Stamped, TickCard};
use worldports::prelude::*;

use crate::support::caught;

/// Four quotes on each of two cards; the second on one of them is lost.
const QUOTES: &str = r"
world:
  threads: { seeds: 50 }
  host:
    devices:
      - nic: { name: ticks0, driver: tickcard, latency: [1us, 5us] }
      - nic: { name: ticks1, driver: tickcard, latency: [1us, 5us] }
  faults: { ticks0.quote: { nth: 2, lost: true } }
  fs: { files: { /etc/desk.yaml: 'strike: 4500' } }
checks: { ticks0: [5900, 0, 5910, 5915], ticks1: [5900, 5905, 5910, 5915], desk: 'strike: 4500' }
";

fn stamp_quotes(s: Scenario) {
    let w = s.world();
    for (name, card) in w.cards::<TickCard>() {
        w.on_card(card, |c, out| [5900, 5905, 5910, 5915].map(|price| c.post(price, out)));
        let mut back = Vec::new();
        while back.len() < 4 {
            w.clock().sleep_by(w.clock().now() + Duration::from_micros(1));
            back.extend(w.on_card(card, |c, _| c.take()).into_iter().map(|q| match q {
                Stamped::Price(price) => price,
                Stamped::Lost => 0,
            }));
        }
        s.check(&name, &back);
    }
    s.check("desk", &w.fs().read_to_string("/etc/desk.yaml").expect("declared"));
}

#[test]
fn every_seed_has_the_cards_and_fires_the_fault() {
    Scenario::from_yaml(QUOTES).each_seed(stamp_quotes);
}

#[test]
fn a_check_that_differs_is_reported_from_a_run_with_cards() {
    let said = caught(|| Scenario::from_yaml(&QUOTES.replace("[5900, 0,", "[5900, 5905,")).each_seed(stamp_quotes));
    assert!(said.contains("ticks0"), "{said}");
}
