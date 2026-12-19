//! Test data from YAML, with awaits between the steps.
use core::time::Duration;

use cleantest::prelude::*;
use programs::gateway::Gateway;
use serde::Deserialize;

#[derive(Deserialize)]
struct Sell {
    price: f64,
    qty: u32,
}

#[tokio::test]
async fn a_sweep_takes_the_cheaper_sell_first() {
    let s = Scenario::from_yaml(
        r"
        types:
          sells: [{ price: 12.50, qty: 2 }, { price: 12.25, qty: 1 }]
        checks:
          fills: [{ price: 12.25, qty: 1, .. }, { price: 12.50, qty: 1, .. }]
        ",
    );
    let gw = Gateway::new(Duration::ZERO);
    let sells: Vec<Sell> = s.build("sells");
    for sell in sells {
        gw.place_sell(sell.price, sell.qty).await;
    }
    let fills = gw.buy(2, 12.50).await.expect("the buy fills");
    s.check("fills", &fills);
}
