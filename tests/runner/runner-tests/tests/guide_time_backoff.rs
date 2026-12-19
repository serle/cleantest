//! A synchronous worker on a simulated clock. The worker blocks its
//! thread on the clock, and `advance` runs it until it waits on the clock again.
use core::time::Duration;

use cleantest::prelude::*;
use programs::reconnect::Reconnect;
use worldports::prelude::*;

#[test]
fn the_second_dial_waits_the_whole_backoff() {
    let w = SimWorld::new();
    let clock = w.clock();
    let dialer = Reconnect::in_world(w, Duration::from_secs(2));
    let worker = {
        let dialer = dialer.clone();
        let mut up = 0;
        clock.spawn(move || {
            dialer.run(|| {
                up += 1;
                up == 3
            })
        })
    };

    clock.advance(Duration::from_millis(1999));
    expect(&dialer.tries()).eq(1);
    clock.advance(Duration::from_millis(1));
    expect(&dialer.tries()).eq(2);

    clock.advance(Duration::from_secs(4));
    expect(&worker.join()).eq(3);
}
