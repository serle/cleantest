//! Tokio's clock, for a SUT on tokio. Its caveat, shown: under paused
//! time tokio moves the clock by itself when every task waits.
use core::time::Duration;

use cleantest::prelude::*;
use worldports::{Timestamp, prelude::*};
use worldports_host::TokioClock;

#[tokio::test(start_paused = true)]
async fn tokio_advances_by_itself_when_idle() {
    let clock = TokioClock::starting(Timestamp::ZERO);
    tokio::time::advance(Duration::from_millis(250)).await;
    expect(&clock.now().to_string()).eq("t+0.25s");

    // Nobody advanced the clock an hour; tokio did, because the test was idle.
    clock.sleep_by_async(clock.now() + Duration::from_secs(3600)).await;
    expect(&clock.now().to_string()).eq("t+3600.25s");
}
