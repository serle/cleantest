//! A fallback the test exercises. The cache asks the pricing service for an
//! SPX mark on a helper thread and keeps its last mark when the call fails. The test's world
//! declares no pricing endpoint, so the world declines the call; the test expects that declined
//! call, and checks the fallback.
use std::{
    net::SocketAddr,
    thread::{self, JoinHandle},
};

use cleantest::prelude::*;
use serde::Deserialize;
use worldports::{CallError, Endpoint, LiveEndpoint, Port, World};
use worldports_host::Host;

/// The pricing service's port: a contract's name in, its mark out.
struct Pricing;
// `Live` and `connect` take the world for a client that makes its sockets or timers through
// it; this client needs neither, so it ignores the world.
impl Port for Pricing {
    const NAME: &'static str = "pricing";
    type Req = String;
    type Resp = f64;
    type Live<W: World> = PricingClient;
    fn connect<W: World>(_w: &W, addr: SocketAddr) -> PricingClient {
        PricingClient(addr)
    }
}

/// The production client (its network code is not shown).
struct PricingClient(SocketAddr);
impl LiveEndpoint<Pricing> for PricingClient {
    async fn call(&self, _contract: String) -> Result<f64, CallError> {
        Err(CallError::Unavailable(format!("{} not reached", self.0)))
    }
}

#[derive(Deserialize)]
struct MarkCacheConfig {
    pricer: SocketAddr,
    mark: f64,
}

#[derive(Debug, Report)]
struct MarkCache<W: World = Host> {
    w: W,
    pricer: SocketAddr,
    mark: f64,
}

#[sut]
impl<W: World> MarkCache<W> {
    fn in_world(w: W, cfg: MarkCacheConfig) -> Self {
        Self {
            w,
            pricer: cfg.pricer,
            mark: cfg.mark,
        }
    }
    /// Asks for a new mark; on any failure, keeps the last one.
    #[verb]
    pub fn refresh(&mut self) {
        let pricing = self.w.endpoint(Pricing, self.pricer);
        // Named, so a declined call says which thread made it.
        let pricer = thread::Builder::new().name("pricer".into());
        let asked = pricer.spawn(move || pollster::block_on(pricing.call("SPX 5800C".to_owned())));
        if let Ok(Ok(Ok(mark))) = asked.map(JoinHandle::join) {
            self.mark = mark;
        }
    }
}

#[test]
fn the_cache_keeps_its_last_mark_when_pricing_is_down() {
    MarkCache::scenario(
        r#"
        sut: { pricer: "10.0.0.7:9000", mark: 12.40 }
        steps: [ refresh ]
        expect: { mark: 12.40, .. }
        expect_declined: [ { part: pricing, call: 'call "SPX 5800C"', .. } ]
        "#,
    )
    .run();
}

#[test]
fn the_same_in_a_world_built_in_code() {
    let w = SimWorld::new();
    let mut cache = MarkCache::in_world(
        w.clone(),
        MarkCacheConfig {
            pricer: "10.0.0.7:9000".parse().expect("an address"),
            mark: 12.40,
        },
    );
    cache.refresh();
    expect(&cache.mark).eq(12.40);
    expect(&w.take_declined()).len(1).at("[0]").is("{ part: pricing, .. }");
}

#[test]
fn a_declined_call_nobody_expects_fails_the_test() {
    let f = MarkCache::scenario(
        r#"
        sut: { pricer: "10.0.0.7:9000", mark: 12.40 }
        steps: [ refresh ]
        expect: { mark: 12.40, .. }
        "#,
    )
    .try_run()
    .unwrap_err()
    .to_string();
    for line in [
        "failed: the test never checked part of its scenario",
        r#"the SUT's call `pricing.call "SPX 5800C"` (at tests/runner/runner-tests/tests/guide_world_declined.rs:65, thread pricer) was declined: cleantest simulates no endpoint, so a call to `pricing` has no answer: give the SUT a client that the test writes; nothing failed the test with it (a fallback, a spawned thread or task, a `catch_unwind` or a `Drop` caught its panic): a test that expects it takes it with `expect_declined:` in a scenario's YAML, `s.expect_declined()` in a scenario in code, or `w.take_declined()` on a world built in code"#,
        "pricing.connect 10.0.0.7:9000 @0s",
        r#"pricing.declined call "SPX 5800C" @0s"#,
    ] {
        expect(&f).contains_substring(line);
    }
}
