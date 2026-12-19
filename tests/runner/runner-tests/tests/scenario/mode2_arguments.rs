//! Mode 2's argument grammar, one rule: a verb of several arguments is a list in their order,
//! read by a tuple closure, or a map of their names, read by a closure over a struct whose
//! fields are those names. A shape the closure cannot read is a load error in the report's
//! form, naming both forms.
use cleantest::Scenario;
use serde::Deserialize;

use crate::support::caught;

/// A quote's two sides, by name.
#[derive(Deserialize)]
struct Quote {
    bid: f64,
    ask: f64,
}

#[test]
fn a_list_is_read_by_a_tuple_closure_and_a_map_by_a_struct_closure() {
    let s = Scenario::from_yaml("steps:\n  - quote: [4.1, 4.3]\n    out: 0.2\n  - quote: { bid: 4.0, ask: 4.5 }\n    out: 0.5\n");
    s.step("quote", |(bid, ask): (f64, f64)| ((ask - bid) * 10.0).round() / 10.0);
    s.step("quote", |q: Quote| ((q.ask - q.bid) * 10.0).round() / 10.0);
}

#[test]
fn a_map_to_a_tuple_closure_is_a_load_error_naming_both_forms() {
    let msg = caught(|| {
        let s = Scenario::from_yaml("steps:\n  - quote: { bid: 4.1, ask: 4.3 }\n    out: 0.2\n");
        s.step("quote", |(bid, ask): (f64, f64)| ask - bid);
    });
    assert!(msg.contains("failed: the scenario did not load"), "{msg}");
    assert!(msg.contains("steps[0] `quote`: the closure reads a tuple, which a list fills in order (`[4.1, 4.3]`); a map of names is read by a closure over a struct deriving `Deserialize` whose fields are those names"), "{msg}");
    let msg = caught(|| {
        let s = Scenario::from_yaml("steps:\n  - quote: [4.1, 4.3]\n    out: 0.2\n");
        s.step("quote", |q: Quote| q.ask - q.bid);
    });
    assert!(
        msg.contains("steps[0] `quote`: the closure reads a struct, which a map of its field names fills (`{ bid: 4.1, ask: 4.3 }`); a list in order is read by a closure over a tuple"),
        "{msg}"
    );
}
