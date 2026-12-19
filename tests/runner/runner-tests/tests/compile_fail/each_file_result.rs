//! An `#[each_file]` function that returns a `Result`: each stamped test would drop it and pass,
//! so the attribute refuses it where the return type is written.
#![allow(missing_docs, dead_code, unused_imports, reason = "a fixture: only the marked error matters, not its unused items")]
use cleantest::{Scenario, each_file};

#[each_file("tests/scenarios/guide/book")]
fn each_book_scenario(s: Scenario) -> Result<(), String> { //~ an #[each_file] function returns nothing
    drop(s);
    Ok(())
}

fn main() {}
