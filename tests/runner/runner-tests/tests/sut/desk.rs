//! A multi-SUT scenario. `#[sut] struct Desk { feed, book }` is a composite: steps
//! are `part.verb`, `as:` names a step's output, `$ref` reads it, `relations:` hold after every
//! step, and the report is keyed by part.
use cleantest::{m, prelude::*};
use programs::book::{Desk, Feed, OrderBook};

use crate::support::caught;

#[test]
fn a_quote_flows_from_the_feed_to_the_book() {
    Desk::scenario(
        r"
        sut: { feed: {}, book: {} }
        relations:
          book.bid: { $le: { $ref: book.ask } }
        steps:
          - feed.publish: { bid: 12.10, ask: 12.30 }
            as: q1
            out: { bid: 12.10, ask: 12.30 }
          - book.take: { $ref: q1 }
          - expect: { book: { bid: { $ref: q1.bid }, .. }, .. }
          - feed.publish: { bid: 12.20, ask: 12.20 }
            expect_error: { Crossed: { bid: 12.20, ask: 12.20 } }
        expect:
          feed: { published: 1 }
          book: { bid: 12.10, ask: 12.30, .. }
        ",
    )
    .run();
}

fn failure(yaml: &str) -> String {
    Desk::scenario(yaml).try_run().err().map(|f| f.to_string()).unwrap_or_default()
}

#[test]
fn a_broken_relation_is_reported_at_the_step_with_both_values() {
    let r = failure(
        r"
        sut: { feed: {}, book: {} }
        relations:
          book.bid: { $le: { $ref: book.ask } }
        steps:
          - book.take: { bid: 12.40, ask: 12.30 }
        ",
    );
    assert!(r.contains("at steps[0] `book.take` (relation): book.bid: expected <= 12.3 (book.ask), got 12.4"), "{r}");
    assert!(r.contains("--- sut after steps[0]"), "{r}");
}

#[test]
fn a_reference_prints_its_name() {
    let r = failure(
        r"
        sut: { feed: {}, book: {} }
        steps:
          - feed.publish: { bid: 12.10, ask: 12.30 }
            as: q1
          - book.take: { bid: 12.00, ask: 12.30 }
          - expect: { book: { bid: { $ref: q1.bid }, .. }, .. }
        ",
    );
    assert!(r.contains("steps[2].expect.book.bid: expected 12.1 (q1.bid), got 12.0"), "{r}");
}

#[test]
fn a_forward_reference_is_a_load_error() {
    let msg = caught(|| {
        Desk::scenario(
            r"
            sut: { feed: {}, book: {} }
            steps:
              - book.take: { $ref: q1 }
              - feed.publish: { bid: 1, ask: 2 }
                as: q1
            ",
        )
        .run();
    });
    assert!(msg.contains("steps[0]: `$ref: q1` names `q1`, which steps[1] gives, at or after this step"), "{msg}");
}

#[test]
fn a_duplicate_name_is_a_load_error() {
    let msg = caught(|| {
        Desk::scenario(
            r"
            sut: { feed: {}, book: {} }
            steps:
              - feed.publish: { bid: 1, ask: 2 }
                as: q1
              - feed.publish: { bid: 1, ask: 3 }
                as: q1
            ",
        )
        .run();
    });
    assert!(msg.contains("steps[1].as: `q1` is already the name of steps[0]"), "{msg}");
}

#[test]
fn a_reference_to_a_refused_step_is_a_named_failure() {
    let r = failure(
        r"
        sut: { feed: {}, book: {} }
        steps:
          - feed.publish: { bid: 2, ask: 1 }
            as: q1
            expect_error: { Crossed: { .. } }
          - book.take: { $ref: q1 }
        ",
    );
    assert!(r.contains("at steps[1] `book.take`: `$ref: q1`: `q1` names steps[0], which was refused and produced nothing"), "{r}");
}

#[test]
fn mode_2_drives_the_same_types_in_code() {
    let s = Scenario::from_yaml(
        r"
        types:
          feed: {}
          book: { asks: [[12.20, 3], [12.30, 5]] }
          order: { qty: 4, limit: 12.30 }
        checks:
          fills: [{ price: 12.20, qty: 3, .. }, { price: 12.30, qty: 1, .. }]
        ",
    );
    let mut feed: Feed = s.build("feed");
    let mut book: OrderBook = s.build("book");
    let q = feed.publish(12.10, 12.20).expect("not crossed");
    book.take(q);
    s.expect(&book.bid).le(book.ask);
    let fills = book.buy(4, 12.30);
    s.check("fills", &fills);
    s.expect(&fills).each(m::is("{ price: { $le: 12.30 }, .. }")).len(2);
    s.expect(&fills[1].price).le(s.get("order.limit"));
}
