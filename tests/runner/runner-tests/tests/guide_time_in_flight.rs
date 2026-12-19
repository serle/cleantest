//! Steps in flight. Each gateway verb waits 250ms on the scenario's clock
//! for the venue, so it goes in flight, and the steps after it run while it waits. A step is
//! named (`as:`) only where a later step reads it: `ask`, for its id. The buy and the cancel
//! race; the buy was sent first, so it wins. The `await: ask` follows the `clock.advance:` that
//! completes the sell, so it states the order for the reader and checks nothing; a closing
//! `await:` is optional too: the scenario's end waits for a step still in flight.
use cleantest::prelude::*;
use programs::gateway::Gateway;

#[tokio::test]
async fn a_cancel_that_races_a_fill_is_refused() {
    Gateway::scenario(
        r"
        world: { clock: { at: 2026-12-04T14:30:00Z } }
        sut: { latency: 250ms }
        steps:
          - place_sell: { price: 4.10, qty: 3 }
            as: ask
          - clock.advance: 250ms
          - await: ask
          - buy: { qty: 3, limit: 4.10 }
            out: [{ price: 4.10, qty: 3, .. }]
          - cancel: { $ref: ask.id }
            expect_error: { UnknownOrder: { id: 1 } }
          - expect: { asks: [{ id: 1, .. }], fills: [] }
          - clock.advance: 250ms
        expect: { asks: [], fills: [{ qty: 3, .. }] }
        ",
    )
    .run()
    .await;
}
