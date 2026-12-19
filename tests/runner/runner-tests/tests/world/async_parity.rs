//! Async tests look like sync ones, with `.await` where something is awaited.
//! `Gateway`'s verbs are `async fn`s (and one plain `fn`), so `T::scenario(..).run()` is a
//! future; the same scenario API is proven under tokio (both flavours) and pollster.
use core::time::Duration;

use cleantest::{Awaited, Run, Scripted, prelude::*, sut};
use programs::{
    book::OrderBook,
    gateway::{Gateway, GatewayConfig, Reject},
};
use serde::Deserialize;
use tokio::task::yield_now;

const CANCEL_BY_REF: &str = r"
steps:
  - place_sell: { price: 12.25, qty: 3 }
    as: first
  - clear_fills
  - cancel: { $ref: first.id }
expect: { asks: [], fills: [], .. }
";

/// The mode is a type: a SUT with an async verb is `Awaited`, so `run()` is a `Run` future.
#[test]
fn the_run_of_an_async_sut_is_a_future_and_of_a_sync_sut_is_unit() {
    fn awaited<T: Scripted<Mode = Awaited>>() {}
    awaited::<Gateway<SimWorld>>();
    let r: Run<()> = Gateway::scenario(CANCEL_BY_REF).run();
    pollster::block_on(r);
    let () = OrderBook::scenario("steps: [{ place_sell: { price: 12.0, qty: 1 } }]\nexpect: { asks: [[12.0, 1]], .. }").run();
}

#[tokio::test]
async fn as_and_ref_under_tokio() {
    Gateway::scenario(CANCEL_BY_REF).run().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scenario_is_held_across_awaits_on_a_multi_thread_runtime() {
    // `Scenario` and `Run` are not `Send`: the test body is driven by `block_on`, so it never
    // needs to be; only `tokio::spawn` would, and a scenario is never spawned.
    let s = Gateway::scenario(CANCEL_BY_REF);
    yield_now().await;
    s.run().await;
}

#[test]
fn as_and_ref_under_pollster() {
    pollster::block_on(async { Gateway::scenario(CANCEL_BY_REF).run().await });
}

#[tokio::test]
async fn run_into_and_with_sut_are_awaited_the_same_way() {
    let gw = Gateway::scenario("steps: [{ place_sell: { price: 12.25, qty: 3 }, out: { id: 1, .. } }]").run_into().await;
    expect(&gw.best_ask()).some(12.25);
    // A start the test builds is built in the scenario's own world.
    let s = Gateway::scenario(
        r"
        steps:
          - buy: { qty: 1, limit: 12.50 }
            out: [{ price: 12.25, qty: 1, .. }]
        expect: { asks: [{ qty: 2, .. }], .. }
        ",
    );
    let start = Gateway::in_world(s.world(), GatewayConfig::default());
    start.place_sell(12.25, 3).await;
    s.with_sut(start).run().await;
}

#[tokio::test]
async fn try_run_reports_like_run() {
    let f = Gateway::scenario("steps: [{ cancel: 9 }]").try_run().await.unwrap_err();
    let text = f.to_string();
    assert!(text.contains("at steps[0] `cancel`: refused with UnknownOrder { id: 9 }, and no `expect_error:` expected it"), "{text}");
}

#[test]
#[should_panic(expected = "the scenario's run was never awaited: its type has an `async fn` verb, so write `.run().await`")]
fn a_run_never_awaited_fails_at_drop() {
    #[expect(unused_must_use, reason = "the point: a forgotten .await")]
    {
        Gateway::scenario(CANCEL_BY_REF).run();
    }
}

#[tokio::test]
async fn free_form_steps_stay_sync_with_awaits_between() {
    let s = Scenario::from_yaml(
        r"
        types:
          spx_sell: { price: 12.25, qty: 3 }
        checks:
          fills: [{ price: 12.25, qty: 2, .. }]
        ",
    );
    let gw = Gateway::new(Duration::ZERO);
    let sell: Sell = s.build("spx_sell");
    gw.place_sell(sell.price, sell.qty).await;
    let fills = gw.buy(2, 12.50).await.unwrap();
    s.check("fills", &fills);
    s.expect(&gw.best_ask()).some(12.25);
}

#[derive(Deserialize)]
struct Sell {
    price: f64,
    qty: u32,
}

#[tokio::test]
async fn verb_checked_steps_take_async_closures() {
    let s = Scenario::from_yaml(
        r"
        steps:
          - place_sell: { price: 12.25, qty: 3 }
            as: first
          - buy: { qty: 5, limit: 12.00 }
            expect_error: { NoLiquidity: { limit: 12.00 } }
          - cancel: { $ref: first.id }
        ",
    );
    let gw = Gateway::new(Duration::ZERO);
    let first = s.step_async("place_sell", async |a: Sell| gw.clone().place_sell(a.price, a.qty).await).await;
    let refused: Option<Vec<_>> = s.attempt_async("buy", async |b: Buy| gw.clone().buy(b.qty, b.limit).await).await;
    expect(&refused).none();
    s.attempt_async("cancel", async |id: u64| gw.clone().cancel(id).await).await;
    expect(&first.id).eq(1);
    expect(&gw.best_ask()).none();
}

#[derive(Deserialize)]
struct Buy {
    qty: u32,
    limit: f64,
}

#[expect(dead_code, reason = "named in a refusal only")]
fn reject_is_reported(_: Reject) {}

#[each_file("tests/scenarios/gateway")]
#[tokio::test]
async fn every_gateway_scenario_file_runs(s: Scenario<Gateway<SimWorld>>) {
    s.run().await;
}

/// A composite with an async part is awaited; its steps run one at a time, in order, and
/// `relations:` hold after each.
#[sut]
#[derive(Debug)]
pub struct Venue {
    gw: Gateway<SimWorld>,
    book: OrderBook,
}

#[tokio::test]
async fn a_composite_with_an_async_part_is_awaited() {
    fn awaited<T: Scripted<Mode = Awaited>>() {}
    awaited::<Venue>();
    Venue::scenario(
        r"
        sut: { gw: {}, book: {} }
        relations:
          gw.fills: { $len: { $le: 1 } }
        steps:
          - book.place_sell: { price: 12.20, qty: 4 }
          - gw.place_sell: { price: 12.25, qty: 3 }
            as: ask
          - gw.buy: { qty: 1, limit: 12.50 }
            out: [{ price: { $ref: ask.price }, qty: 1, .. }]
        expect: { gw: { asks: [{ qty: 2, .. }], .. }, book: { asks: [[12.20, 4]], .. } }
        ",
    )
    .run()
    .await;
}
