//! A typestate's script walked through its states before any step runs.

use cleantest_contract::{
    __private::typestate::{EXPECT_AT_END, WalkStep},
    Scripted,
};
use serde_yaml_ng::Value as Y;

use crate::{
    Scenario,
    scenario::{
        drive::{Halt, refuse},
        load::refs_in,
        script::CLOCK_ADVANCE,
        split_entry, step_of,
    },
};

/// One entry of the walk: where, its verb, its step, whether it expects a refusal, and the
/// `state:` it checks.
struct Entry<St> {
    at: usize,
    verb: String,
    step: Option<St>,
    refused: bool,
    expects: Option<String>,
}

impl<S: Scripted> Scenario<S> {
    /// Walks a typestate's script through its states: a verb the state reached does not have,
    /// or an argument that state cannot read, is refused naming the step and the state (a step
    /// whose argument is a `$ref` is checked by verb), and each checkpoint's `state:` is checked
    /// against the state the script reaches.
    ///
    /// # Errors
    ///
    /// Returns a load error for a step that does not read, or the walk's refusal.
    pub(super) fn walk(&self, sys: &S, steps: &[Y]) -> Result<(), Halt> {
        let mut parsed: Vec<Entry<S::Step>> = vec![];
        for (i, e) in steps.iter().enumerate() {
            let (map, verb, arg) = split_entry(e);
            if verb == "expect" {
                if let Some(want) = arg.get("state").and_then(Y::as_str) {
                    parsed.push(Entry {
                        at: i,
                        verb,
                        step: None,
                        refused: false,
                        expects: Some(want.to_owned()),
                    });
                }
                continue;
            }
            if ["await", CLOCK_ADVANCE].contains(&verb.as_str()) {
                continue;
            }
            let mut refs = vec![];
            refs_in(&arg, &mut refs);
            let step = if refs.is_empty() {
                match step_of::<S>(&verb, arg) {
                    Ok(st) => Some(st),
                    Err(e) => return Err(refuse(format!("at steps[{i}] `{verb}`: {e}"))),
                }
            } else {
                None
            };
            parsed.push(Entry {
                at: i,
                verb,
                step,
                refused: map.contains_key("expect_error"),
                expects: None,
            });
        }
        if let Some(want) = self.doc.get("expect").and_then(|w| w.get("state")).and_then(Y::as_str) {
            parsed.push(Entry {
                at: EXPECT_AT_END,
                verb: "expect".into(),
                step: None,
                refused: false,
                expects: Some(want.to_owned()),
            });
        }
        let walk: Vec<WalkStep<'_, S::Step>> = parsed
            .iter()
            .map(|e| WalkStep {
                at: e.at,
                verb: e.verb.as_str(),
                step: e.step.as_ref(),
                refused: e.refused,
                expects: e.expects.as_deref(),
            })
            .collect();
        sys.__walk(&walk)?;
        Ok(())
    }
}
