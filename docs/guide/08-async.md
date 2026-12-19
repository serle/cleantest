# Async

Async code is tested as other code is, with `.await` where something is awaited. cleantest needs no
runtime: these tests run on tokio, and they would run on another executor too.

## Checks

`.await` the call, then check the value:

<!-- file: tests/runner/runner-tests/tests/guide_async_fluent.rs -->
```rust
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
```

## Test data

The YAML holds the data and the expected fills, and the awaits stand between plain calls:

<!-- file: tests/runner/runner-tests/tests/guide_async_data.rs -->
```rust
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
```

## Steps in YAML

`#[sut]` takes `async fn` methods, also mixed with plain ones. A type that has one gets a `run()` that
returns a future:

<!-- file: tests/runner/runner-tests/tests/guide_async_scenario.rs -->
```rust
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
```

A run that is never awaited would check nothing, so it fails the test when it is dropped.

Steps start in the order they are written. One that waits on the clock may still be in flight when
the next one starts, as [Time](07-time.md#two-steps-at-once) explains.

`#[each_file("dir")]` above `#[tokio::test] async fn t(s: Scenario<T>)` makes one async test for each
file.

## Which clock

<!-- diagram -->
```text
   attribute                     the clock                        who moves it
   #[tokio::test]                tokio's, real time               nobody
   #[tokio::test(start_paused)]  tokio's, simulated               the test; tokio too, when all wait
   #[cleantest::sim_test]        the world's                      the test, with sim.advance(d)
   SimWorld::each_seed           the world's                      cleantest, when all threads wait
```

The type in these tests is `Gateway<W: World = Host<TokioClock>>`. In production it runs on tokio's
timers. A scenario builds it in the test's world, with the world's clock, whatever the attribute says.

## What you need in `Cargo.toml`

<!-- diagram -->
```text
   the program     worldports-host = { .., features = ["tokio"] }      for Host<TokioClock>
   its tests       tokio = { version = "1", features = ["macros", "rt", "time", "test-util"] }
                   cleantest = { .., features = ["tokio"] }            to name cleantest::TokioClock
```

A scenario's future is not `Send`. Every test attribute runs its test with `block_on`, so this only
means that you cannot pass a scenario to `tokio::spawn`.

## Next

[Faults](09-faults.md): calls that fail, and programs that die.
