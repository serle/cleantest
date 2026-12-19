//! Async tasks on a simulated clock. `sim.advance(d).await` fires every
//! timer due by then and runs every task it wakes before it returns.
use core::time::Duration;

use cleantest::prelude::*;
use programs::gateway::{Gateway, GatewayConfig};

#[cleantest::sim_test]
async fn the_ack_arrives_after_the_venue_latency(sim: Sim) {
    let gw = Gateway::in_world(sim.world(), GatewayConfig { latency: Duration::from_millis(250) });
    let seller = gw.clone();
    let sell = sim.spawn(async move { seller.place_sell(4.10, 3).await });

    sim.advance(Duration::from_millis(249)).await;
    expect(&gw.best_ask()).none();
    sim.advance(Duration::from_millis(1)).await;
    expect(&gw.best_ask()).some(4.10);
    expect(&sell.await.qty).eq(3); // the task's output: the ask it placed
}
