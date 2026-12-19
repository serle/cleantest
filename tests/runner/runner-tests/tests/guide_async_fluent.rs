//! The same checks, with `.await` where the gateway is awaited.
use core::time::Duration;

use cleantest::prelude::*;
use programs::gateway::Gateway;

#[tokio::test]
async fn a_buy_fills_at_the_resting_ask() {
    let gw = Gateway::new(Duration::ZERO);
    gw.place_sell(12.25, 3).await;
    expect(&gw.buy(2, 12.50).await).ok(m::is("[{ price: 12.25, qty: 2, .. }]"));
    expect(&gw.best_ask()).some(12.25);
}
