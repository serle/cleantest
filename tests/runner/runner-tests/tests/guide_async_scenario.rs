//! `Gateway`'s verbs are `async fn`s, so its scenario's `run()` is awaited.
use cleantest::prelude::*;
use programs::gateway::Gateway;

#[tokio::test]
async fn a_cancelled_sell_leaves_the_book() {
    Gateway::scenario(
        r"
        steps:
          - place_sell: { price: 12.25, qty: 3 }
            as: first
          - place_sell: { price: 12.50, qty: 2 }
            out: { id: 2, .. }
          - cancel: { $ref: first.id }
        expect: { asks: [{ price: 12.50, qty: 2, .. }], .. }
        ",
    )
    .run()
    .await;
}
