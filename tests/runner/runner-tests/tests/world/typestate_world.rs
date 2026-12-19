//! A typestate generic over its world: `sut:` builds the start through `in_world` in the
//! scenario's world; the world parameter is never part of the state.
use cleantest::prelude::*;
use programs::feed::AnyFeed;

#[test]
fn a_feed_opens_in_its_world_and_watches_allowed_strikes() {
    AnyFeed::scenario(
        r#"
        world:
          env: { FEED_HOST: quotes.example }
          fs: { files: { /etc/desk/strikes.txt: "5000\n5050\n" } }
        sut: { strikes: /etc/desk/strikes.txt }
        steps:
          - open:
          - watch: 5050
          - watch: 5100
            expect_error: { strike: 5100 }
        expect: { state: Open, host: quotes.example, allowed: [5000, 5050], watching: [5050] }
        "#,
    )
    .run();
}

#[test]
fn a_feed_without_a_host_is_refused_and_stays_idle() {
    AnyFeed::scenario(
        r#"
        world:
          fs: { files: { /etc/desk/strikes.txt: "5000\n" } }
        sut: { strikes: /etc/desk/strikes.txt }
        steps:
          - open:
            expect_error: NoHost
        expect: { state: Idle, host: null, allowed: [], watching: [] }
        "#,
    )
    .run();
}

#[test]
fn a_closed_feed_forgets_its_strikes() {
    AnyFeed::scenario(
        r#"
        world:
          env: { FEED_HOST: quotes.example }
          fs: { files: { /etc/desk/strikes.txt: "5000\n" } }
        sut: { strikes: /etc/desk/strikes.txt }
        steps: [open, watch: 5000, close]
        expect: { state: Idle, watching: [], .. }
        "#,
    )
    .run();
}
