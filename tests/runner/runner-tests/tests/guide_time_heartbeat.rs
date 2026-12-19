//! Wait for something to happen. Each sample advances the simulated
//! clock by `every`, so five simulated seconds take no wall time.
use core::time::Duration;

use cleantest::prelude::*;
use programs::session::Session;
use worldports::prelude::*;

#[test]
fn the_session_drops_after_a_heartbeat_gap() {
    let w = SimWorld::new();
    let clock = w.clock();
    let mut session = Session::in_world(w, Duration::from_secs(3));
    clock.advance(Duration::from_secs(2));
    session.on_heartbeat();

    expect_consistently(&clock, || session.is_connected()).eq(true).during(Duration::from_secs(3));
    expect_eventually(&clock, || session.is_connected())
        .eq(false)
        .within(Duration::from_secs(2))
        .every(Duration::from_millis(100));
    expect(&clock.now().to_string()).eq("t+5.1s");
}
