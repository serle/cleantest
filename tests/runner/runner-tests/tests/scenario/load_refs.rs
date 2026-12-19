//! A `$ref` in a step's argument reads an `as:` name, or else a path of the SUT's report;
//! one whose first key is neither fails to load, after the build and before `steps[0]` runs,
//! rather than at the step.
use cleantest::{Report, SutExt, sut, verb};
use serde::Deserialize;

/// A price level that is repriced to a mark.
#[derive(Debug, Deserialize, Report, Default)]
pub struct Level {
    price: f64,
}

#[sut]
impl Level {
    /// The current mark.
    #[verb]
    pub fn mark(&mut self) -> f64 {
        4.2
    }
    /// Sets the level's price.
    #[verb]
    pub fn reprice(&mut self, to: f64) {
        self.price = to;
    }
}

#[test]
fn a_ref_naming_no_step_fails_to_load() {
    let y = "sut: { price: 0 }\nsteps:\n  - mark: null\n    as: m1\n  - reprice: { $ref: m2 }\n  - reprice: { $ref: m1 }\nexpect: { price: 4.2 }\n";
    let f = Level::scenario(y).try_run().expect_err("a ref to nothing");
    let text = f.to_string();
    assert!(text.contains("failed: the scenario did not load\n  at steps[1]"), "{text}");
    assert!(
        text.contains("steps[1] `reprice`: `$ref: m2` names nothing: no step gives the name `m2` with `as:` (the names are: m1)"),
        "{text}"
    );
}

#[test]
fn a_ref_naming_an_earlier_step_runs() {
    let y = "sut: { price: 0 }\nsteps:\n  - mark: null\n    as: m1\n  - reprice: { $ref: m1 }\nexpect: { price: 4.2 }\n";
    Level::scenario(y).run();
}

#[test]
fn a_ref_of_a_path_of_the_report_reads_the_sut() {
    let y = "sut: { price: 1.5 }\nsteps:\n  - reprice: { $ref: price }\nexpect: { price: 1.5 }\n";
    Level::scenario(y).run();
}
