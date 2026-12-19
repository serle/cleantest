//! A desk of a feed and a book. Steps are `part.verb`; `as:` names a step's
//! output and `$ref` reads it; `relations:` hold after every step.
use cleantest::prelude::*;
use programs::book::Desk;

#[test]
fn a_quote_flows_from_the_feed_to_the_book() {
    Desk::scenario(
        r"
        relations:
          book.bid: { $le: { $ref: book.ask } }
        steps:
          - feed.publish: { bid: 12.10, ask: 12.30 }
            as: q1
          - book.take: { $ref: q1 }
          - expect: { book: { bid: { $ref: q1.bid }, .. }, .. }
          - feed.publish: { bid: 12.20, ask: 12.20 }
            expect_error: { Crossed: { .. } }
        expect: { feed: { published: 1 }, book: { ask: 12.30, .. } }
        ",
    )
    .run();
}
