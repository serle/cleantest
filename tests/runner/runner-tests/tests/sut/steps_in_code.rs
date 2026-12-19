//! Steps that cannot be data. A plain test with fluent checks; steps in code
//! with the data in YAML (`types:`, named `checks:`, `s.expect`, `s.get`); and crossing between
//! steps as data and steps in code (`run_into`, `with_sut`).
use cleantest::{m, prelude::*};
use programs::book::{Fill, OrderBook};
use worldports::prelude::*;

use crate::support::report;

#[test]
fn a_plain_test_with_fluent_checks() {
    let mut book = OrderBook::with_asks(vec![(12.20, 3), (12.30, 5)]);
    let fills = book.buy(4, 12.30);
    expect(&fills).len(2).at("[1].price").le(12.30);
    expect(&book.asks).is("[[12.30, 4]]");
}

#[test]
fn free_form_named_checks() {
    let s = Scenario::from_yaml(
        r"
        types:
          book: { asks: [[12.20, 3], [12.30, 5]] }
          order: { qty: 4, limit: 12.30 }
        checks:
          fills: [{ price: 12.20, qty: 3, .. }, { price: 12.30, qty: 1, .. }]
          resting: [[12.30, 4]]
        ",
    );
    let mut book: OrderBook = s.build("book");
    let fills = book.buy(4, 12.30);
    s.check("fills", &fills);
    s.check("resting", &book.asks);
    s.expect(&fills).each(m::is("{ price: { $le: 12.30 }, .. }"));
    s.expect(&fills[1].price).le(s.get("order.limit"));
}

#[test]
fn a_check_made_through_the_scenario_joins_its_one_report() {
    let r = report(|| {
        let s = Scenario::from_yaml("types: { order: { qty: 4, limit: 12.15 } }\nchecks: { qty: 4 }");
        let fill = Fill { price: 12.20, qty: 4, seq: 1 };
        s.expect(&fill.price).le(s.get("order.limit"));
        s.check("qty", &fill.qty);
        s.expect(&fill.qty).eq(5);
    });
    assert!(r.contains("failed: a value differs from its expectation (and 1 more)"), "{r}");
    assert!(r.contains("  fill.price: expected <= 12.15 (order.limit), got 12.2"), "{r}");
    assert!(r.contains("  fill.qty: expected == 5, got 4"), "{r}");
}

#[test]
fn an_unknown_check_names_the_declared_ones() {
    let r = report(|| {
        let s = Scenario::from_yaml("checks: { fills: [], resting: [] }");
        s.check("fill", &Vec::<u32>::new());
        s.check("fills", &Vec::<u32>::new());
        s.check("resting", &Vec::<u32>::new());
    });
    assert!(r.contains("checks.fill: not declared; the declared checks are: fills, resting"), "{r}");
}

#[test]
fn a_check_made_twice_fails() {
    let r = report(|| {
        let s = Scenario::from_yaml("checks: { fills: [] }");
        s.check("fills", &Vec::<u32>::new());
        s.check("fills", &Vec::<u32>::new());
    });
    assert!(r.contains("checks.fills: made twice"), "{r}");
}

#[test]
fn a_declared_check_never_made_fails_at_the_end() {
    let r = report(|| {
        let s = Scenario::from_yaml("checks: { fills: [], resting: [] }");
        s.check("fills", &Vec::<u32>::new());
    });
    assert!(r.contains("failed: the test never checked part of its scenario"), "{r}");
    assert!(r.contains("checks.resting: declared, but never made: call `s.check(\"resting\", &value)`"), "{r}");
}

#[test]
fn mode_1_refuses_checks() {
    let r = report(|| OrderBook::scenario("checks: { fills: [] }").run());
    assert!(
        r.contains("`checks:` is not a key of a scenario of steps as data (`T::scenario`): `checks:` names the checks a test makes in code"),
        "{r}"
    );
}

#[test]
fn run_into_hands_the_sut_to_code() {
    let mut book = OrderBook::scenario(
        r"
        sut: { asks: [[12.20, 3], [12.30, 5]] }
        steps:
          - buy: { qty: 4, limit: 12.30 }
            out: { $len: 2 }
        ",
    )
    .run_into();
    // Code the YAML cannot say: a property over many sweeps.
    let mut total = 0;
    for _ in 0..4 {
        for fill in book.buy(1, 12.30) {
            total += fill.qty;
        }
    }
    expect(&total).eq(4);
    expect(&book.asks).is_empty();
}

#[test]
fn with_sut_runs_the_script_on_a_value_built_in_code() {
    let asks: Vec<(f64, u32)> = (0..5).map(|i| (12.20 + f64::from(i) * 0.05, 2)).collect();
    OrderBook::scenario(
        r"
        steps:
          - buy: { qty: 3, limit: 12.25 }
            out: [{ price: 12.20, qty: 2, .. }, { price: 12.25, qty: 1, .. }]
        expect: { fills: { $len: 2 }, .. }
        ",
    )
    .with_sut(OrderBook::with_asks(asks))
    .run();
}

#[test]
fn with_sut_and_a_sut_key_is_a_load_error() {
    let r = OrderBook::scenario("sut: {}\nsteps: []")
        .with_sut(OrderBook::default())
        .try_run()
        .err()
        .map(|f| f.to_string())
        .unwrap_or_default();
    assert!(r.contains("`sut:` and `.with_sut(..)` both give the start; keep one"), "{r}");
}

#[test]
fn a_misspelt_set_path_fails() {
    let r = report(|| {
        let _ = OrderBook::scenario("sut: { asks: [] }\nsteps: []").set("sut.aks", 1);
    });
    assert!(r.contains("set sut.aks: `sut` has no `aks`; it has: asks"), "{r}");
    OrderBook::scenario("sut: { asks: [[12.20, 3]] }\nsteps: [ { buy: { qty: 1, limit: 5001 }, out: [{ qty: 1, .. }] } ]")
        .set("sut.asks[0][1]", 1)
        .run();
}

/// Nothing is in flight when the test performs each step, so an `await:` entry is a load error.
#[test]
fn an_await_among_listed_steps_is_a_load_error() {
    let f = report(|| {
        let _s = Scenario::from_yaml("steps:\n  - tick: 1\n    as: a\n  - await: a\n");
    });
    expect(&f).contains_substring("steps[1] `await:`: a test that performs its steps in code completes each step before the next");
}

/// A checkpoint the test hands over once cannot poll: `eventually:` among listed steps is a
/// load error naming the code twin.
#[test]
fn a_polled_checkpoint_among_listed_steps_is_a_load_error() {
    let f = report(|| {
        let _s = Scenario::from_yaml("world: { clock: { at: 0 } }\nsteps:\n  - tick: 1\n  - expect: 1\n    eventually: { within: 1s, every: 100ms }\n");
    });
    expect(&f).contains_substring("poll in code with `s.expect_eventually(..)`");
}

/// Listed steps: the scenario performs its own `clock.advance:` entries, each as soon as the
/// step before it returns, so the test performs only its verbs and what it reads after a step
/// is the state after the advances that follow it (mode 1's order).
#[test]
fn listed_steps_perform_their_clock_advances() {
    let s = Scenario::from_yaml("world: { clock: { at: 0 } }\nsteps:\n  - tick: 1\n  - clock.advance: 2s\n  - tick: 2\n  - clock.advance: 1s\nexpect: 3\n");
    expect(&s.world().clock().now().to_string()).eq("t+0s");
    s.step("tick", |x: u32| x);
    expect(&s.world().clock().now().to_string()).eq("t+2s");
    s.step("tick", |x: u32| x);
    expect(&s.world().clock().now().to_string()).eq("t+3s");
    s.finish(&3);
}
