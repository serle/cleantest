//! A scenario's clock. `world: { clock: }` starts it, `clock.advance:` moves it, and a
//! checkpoint with `eventually:` samples the SUT while advancing it.
use cleantest::prelude::*;
use programs::blotter::Blotter;

#[test]
fn day_orders_stop_at_the_close() {
    Blotter::scenario(
        r"
        world: { clock: { at: 2026-12-04T20:59:00Z } }
        sut: { close: 2026-12-04T21:00:00Z }
        steps:
          - place: { price: 12.40, qty: 5, tif: day }
            out: 1
          - place: { price: 12.10, qty: 5, tif: gtc }
            out: 2
          - clock.advance: 59s
          - expect: { orders: [{ live: true, .. }, { live: true, .. }], .. }
          - expect: { orders: [{ live: false, .. }, { live: true, .. }], .. }
            eventually: { within: 5s, every: 1s }
        ",
    )
    .run();
}
