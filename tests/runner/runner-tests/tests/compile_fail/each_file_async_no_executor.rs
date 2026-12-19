//! An async `#[each_file]` function with no executor attribute under it: its stamped tests would
//! never be awaited, so the attribute refuses it where the `async` is written.
#![allow(missing_docs, dead_code, reason = "a fixture: only the marked error matters, not its unused items")]
use cleantest::{Scenario, each_file};

#[each_file("tests/scenarios/guide/book")]
async fn each_book_scenario(_s: Scenario) {} //~ needs its executor's test attribute under #[each_file]

fn main() {}
