//! A step's `Err` is matched by `expect_error:`, by its fields,
//! or by its variant alone (`{ Crossed: { .. } }`); an error nothing expected fails the test.
use cleantest::{FailureKind, prelude::*};
use programs::book::Feed;

#[test]
fn a_crossed_quote_is_refused() {
    Feed::scenario(
        r"
        steps:
          - publish: { bid: 12.10, ask: 12.30 }
            out: { bid: 12.10, ask: 12.30 }
          - publish: { bid: 12.30, ask: 12.10 }
            expect_error: { Crossed: { bid: 12.30, ask: 12.10 } }
          - publish: { bid: 12.20, ask: 12.20 }
            expect_error: { Crossed: { .. } }
        expect: { published: 1 }
        ",
    )
    .run();
}

#[test]
fn an_unexpected_refusal_is_a_failure() {
    let failure = Feed::scenario("steps: [ { publish: { bid: 12.30, ask: 12.10 } } ]").try_run().unwrap_err();
    expect(&failure.kind()).eq(FailureKind::Refused);
    expect(&failure.to_string()).contains_substring("and no `expect_error:` expected it");
}
