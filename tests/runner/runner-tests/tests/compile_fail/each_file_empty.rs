//! An `#[each_file]` directory with no scenario file: it would stamp no test and pass, so the
//! attribute refuses it, naming the directory.
#![allow(missing_docs, dead_code, unused_imports, reason = "a fixture: only the marked error matters, not its unused items")]
use cleantest::{Scenario, each_file};

#[each_file(".")] //~ holds no `*.yaml` scenario: an empty directory would pass silently
fn each_scenario(s: Scenario) {
    drop(s);
}

fn main() {}
