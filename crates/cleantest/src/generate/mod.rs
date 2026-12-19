//! `generate:`: a scenario whose steps are drawn from a distribution written as data, each
//! drawn case run as an ordinary scenario against the `.against` model, the first failure
//! shrunk to a minimal case, and that case saved as an ordinary scenario file in the
//! directory's `regressions/`, which the directory's `#[each_file]` function runs from then on.
//!
//! proptest draws and shrinks (`PROPTEST_CASES` sets the case count, `PROPTEST_RNG_SEED` the
//! seed); a shrunk candidate is kept only when its failure signature equals the first
//! failure's, so shrinking never trades the bug for a smaller, different one.
//!
//! A batch whose cases all pass is then judged: its `cover:` goals over the labels its cases
//! emitted, and its health; its label counts go to the run's ledger.

use core::any::TypeId;

use cleantest_contract::Awaited;
mod corpus;
mod draw;
mod grammar;
mod save;
mod shrink;

use cleantest_contract::Scripted;
use serde_yaml_ng::{Mapping, Value as Y};

use crate::{against::Model, cover::Cover, error::Error, scenario::Generated, support::short_type};

/// A generated scenario, as its test wrote it.
pub(crate) struct Batch {
    pub(crate) source: String,
    pub(crate) doc: Mapping,
    pub(crate) models: Vec<Model>,
}

/// Runs the batch: every case, then the health checks; or the first failure, shrunk and saved.
pub(crate) fn run<S: Scripted>(b: Batch) -> Result<(), Generated> {
    let ty = short_type::<S>();
    if TypeId::of::<S::Mode>() == TypeId::of::<Awaited>() {
        return Err(Generated::Load(Error::Generate(format!(
            "generate: `{ty}` has an `async fn` verb, and a drawn case cannot hold steps in flight: `generate:` refuses an async SUT"
        ))));
    }
    if S::SEED.is_some() {
        return Err(Generated::Load(Error::Generate(format!(
            "generate: `{ty}` reads a seed, and a seeded SUT draws its own faults, which the saver cannot write back as steps: write its steps by hand"
        ))));
    }
    if S::__TYPESTATE {
        return Err(Generated::Load(Error::Generate(format!(
            "generate: `{ty}` is a typestate machine, and `generate:` does not draw steps for one: each step's state decides which verbs it may take"
        ))));
    }
    if b.doc.contains_key("steps") {
        return Err(Generated::Load(Error::Generate(
            "generate: draws the steps, and `steps:` beside it would be a second script: keep one".into(),
        )));
    }
    let invariants = !S::LIFTED_INVARIANTS.is_empty() || !S::part_invariants().is_empty();
    let opted_out = b.doc.get("invariants").and_then(Y::as_str) == Some("none");
    if b.models.is_empty() && (!invariants || opted_out) {
        return Err(Generated::Load(Error::Generate(format!(
            "generate: each drawn case is checked against a model (`.against::<Model>()`) or the type's invariants, and `{ty}` has neither here: name a model, or declare invariants"
        ))));
    }
    let spec = grammar::parse::<S>(&b.doc).map_err(Generated::Load)?;
    let cover = Cover::read::<S>(&b.doc, true).map_err(|e| Generated::Load(Error::Generate(e.to_string())))?;
    shrink::search::<S>(&b, &spec, &cover)
}
