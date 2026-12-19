//! A feed and a desk on two ports of one machine, with a cable between them.

use std::time::Duration;

use cleantest::prelude::*;
use desk::{Receiver, Sender};

const CABLE: &str = "
world:
  threads: { seeds: 200 }
  host:
    own_addresses: over_links
    devices:
      - nic: { ports: [ { name: feed0, address: 10.0.0.1/24 }, { name: desk0, address: 10.0.0.2/24 } ] }
  links:
    - cable: [feed0, desk0]
      latency: [5us, 20us]
";

const A_WHILE: Duration = Duration::from_millis(1);

fn ends(w: &SimWorld) -> (Sender<SimWorld>, Receiver<SimWorld>) {
    let [feed, desk] = ["10.0.0.1:7000", "10.0.0.2:7000"].map(|at| at.parse().expect("an address"));
    (Sender::new(w, feed, desk).expect("bound"), Receiver::new(w, desk).expect("bound"))
}

#[test]
fn quotes_sent_while_the_cable_is_cut_are_missed_and_counted() {
    Scenario::from_yaml(CABLE).each_seed(|s| {
        let w = s.world();
        let (mut feed, desk) = ends(&w);
        feed.send(1240).expect("sent");
        expect(&desk.listen_for(A_WHILE).expect("heard").price).eq(1240);

        w.links().cut("feed0", "desk0").expect("both are ends");
        feed.send(1245).expect("sent");
        expect(&desk.listen_for(A_WHILE).expect("heard").came).eq(0);

        w.links().heal("feed0", "desk0").expect("both are ends");
        feed.send(1250).expect("sent");
        expect(&desk.listen_for(A_WHILE).expect("heard").price).eq(1250);
        expect(&w.links().traffic("feed0").expect("an end").sent).eq(3);
    });
}

#[test]
fn a_lossy_cable_never_makes_the_counts_disagree() {
    let lossy = CABLE.replace("latency: [5us, 20us]", "latency: [5us, 20us]\n      datagram: { loss: 10%, reorder: 2 }");
    Scenario::from_yaml(&lossy).each_seed(|s| {
        let w = s.world();
        let (mut feed, desk) = ends(&w);
        for price in 1240..1260 {
            feed.send(price).expect("sent");
        }
        let heard = desk.listen_for(A_WHILE).expect("heard");
        // The last quotes may be lost too, and no later number tells of them.
        expect(&(heard.came + heard.missed)).le(20);
        expect(&heard.price).eq(1240 + heard.came + heard.missed - 1);
    });
}
