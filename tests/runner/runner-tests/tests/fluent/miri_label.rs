//! Under Miri's isolation (no file reads) a failure is labelled by the caller's
//! location, not by reading the test's source; elsewhere by the source text.
use cleantest::expect;

use crate::support::caught;

#[test]
fn the_label_falls_back_to_the_location_under_miri() {
    let ask = 12.30;
    let msg = caught(|| {
        expect(&ask).lt(12.20);
    });
    let want = if cfg!(miri) {
        "tests/runner/runner-tests/tests/fluent/miri_label.rs:9:9: expected < 12.2, got 12.3"
    } else {
        "ask: expected < 12.2, got 12.3"
    };
    assert!(msg.contains(want), "{msg}");
}
