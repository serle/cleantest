//! The batch: proptest draws each case, runs it, and on a failure shrinks it, keeping a
//! candidate only when its signature (taken from the replay of its saved form) is the first
//! failure's; then the minimal case is saved, and a passing batch is judged: its `cover:` goals
//! over the labels its cases emitted, and its health.

use core::cell::RefCell;
use std::{
    collections::BTreeMap,
    env, fs,
    hash::{BuildHasher as _, RandomState},
    path::Path,
    time::SystemTime,
};

use cleantest_contract::Scripted;
use proptest::test_runner::{Config, RngSeed, TestCaseError, TestError, TestRunner};
use serde_yaml_ng::{Mapping, Value as Y};

use super::{
    Batch, corpus,
    draw::{self, Drawn},
    grammar::Spec,
    save,
};
use crate::{
    Failure, FailureKind,
    against::take_tally,
    cover::{self, Cover},
    error::Error,
    ledger::{record_line, record_skip},
    scenario::{Generated, run_doc},
    support::{manifest_dir, short_type},
};

/// What a passing batch drew: its health, and the cases each label was emitted in.
struct Health {
    cases: usize,
    steps: usize,
    refused: usize,
    reached: Vec<usize>,
    labels: BTreeMap<&'static str, u64>,
}

/// A failing case, signed: its signature, its saved form, and the replay's failure.
struct Signed {
    sig: String,
    saved: Mapping,
    replay: Option<Failure>,
}

const DID_NOT_REPLAY: &str = "did not replay";

pub(super) fn search<S: Scripted>(b: &Batch, spec: &Spec, cover: &Cover) -> Result<(), Generated> {
    let seed = seed();
    let config = Config {
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(seed),
        ..Config::default()
    };
    let mut runner = TestRunner::new(config);
    let target: RefCell<Option<String>> = RefCell::new(None);
    let health = RefCell::new(Health {
        cases: 0,
        steps: 0,
        refused: 0,
        reached: vec![0; spec.entries.len()],
        labels: BTreeMap::new(),
    });
    let result = runner.run(&draw::strategy(spec), |raw| {
        let drawn = draw::materialise(spec, &raw);
        let shrinking = target.borrow().is_some();
        let _ = take_tally();
        cover::collect();
        let r = case::<S>(b, &drawn);
        let labels = cover::collected();
        let (steps, refused) = take_tally();
        let f = match r {
            Ok(()) => {
                if !shrinking {
                    let mut h = health.borrow_mut();
                    h.cases += 1;
                    h.steps += steps;
                    h.refused += refused;
                    for k in &drawn.entries {
                        h.reached[*k] += 1;
                    }
                    for l in labels {
                        *h.labels.entry(l).or_default() += 1;
                    }
                }
                return Ok(());
            }
            Err(f) => f,
        };
        let sig = sign::<S>(b, &drawn, &f, seed).sig;
        let mut t = target.borrow_mut();
        match &*t {
            // The first failure: its signature is the one every shrunk candidate must keep.
            None => {
                *t = Some(sig);
                Err(TestCaseError::fail("the first failure"))
            }
            Some(first) if *first == sig => Err(TestCaseError::fail("the same failure")),
            // Another failure, or a candidate the walk refuses at load: not failing.
            Some(_) => Ok(()),
        }
    });
    match result {
        Ok(()) => judged::<S>(b, spec, cover, &health.into_inner()),
        Err(TestError::Fail(_, raw)) => Err(Generated::Failed(found::<S>(b, &draw::materialise(spec, &raw), seed))),
        Err(TestError::Abort(why)) => Err(Generated::Load(Error::Generate(format!("generate: proptest stopped the batch: {why}")))),
    }
}

/// Runs one case: an ordinary scenario of the drawn steps, beside the models.
fn case<S: Scripted>(b: &Batch, drawn: &Drawn) -> Result<(), Failure> {
    run_doc::<S>(
        format!("{} (generated case, {} steps)", b.source, drawn.steps.len()),
        &case_doc(&b.doc, &drawn.steps, b.models.is_empty()),
        &b.models,
    )
}

/// The generated file as a case: `generate:` gone, the drawn steps in. With no model, each
/// step's output is waived: the type's invariants are the checks.
fn case_doc(doc: &Mapping, steps: &[Y], no_model: bool) -> Mapping {
    let mut d = doc.clone();
    d.remove("generate");
    d.remove("meta");
    // A goal judged per case would fail almost every case; `never:` must stay to fail the step.
    d.remove("cover");
    if let Some(c) = cover::never_only(doc) {
        d.insert(Y::from("cover"), c);
    }
    let steps = if no_model { save::case_steps(steps, None, None) } else { steps.to_vec() };
    d.insert(Y::from("steps"), Y::Sequence(steps));
    d
}

/// A failing case's signature, from the replay of its saved form with no model: the
/// replay's first failure, or "did not replay" when the saved form passes.
fn sign<S: Scripted>(b: &Batch, drawn: &Drawn, f: &Failure, seed: u64) -> Signed {
    let first = f.lines.first().cloned().unwrap_or((FailureKind::Mismatch, String::new()));
    if first.0 == FailureKind::Load {
        return Signed {
            sig: corpus::signature(&first, &drawn.steps),
            saved: Mapping::new(),
            replay: None,
        };
    }
    let failing = first.1.strip_prefix("at steps[").and_then(|r| r.split(']').next()).and_then(|n| n.parse().ok());
    let trace = save::trace(&b.models, &b.doc, &drawn.steps);
    let mut saved = save::saved_doc::<S>(&b.doc, &drawn.steps, trace.as_ref(), failing, seed);
    let steps = saved.get("steps").and_then(Y::as_sequence).cloned().unwrap_or_default();
    let (sig, replay) = match run_doc::<S>(format!("{} (saved case, replayed)", b.source), &saved, &[]) {
        Err(r) => (corpus::signature(r.lines.first().unwrap_or(&first), &steps), Some(r)),
        Ok(()) => (DID_NOT_REPLAY.to_owned(), None),
    };
    if let Some(Y::Mapping(meta)) = saved.get_mut("meta") {
        meta.insert(Y::from("signature"), Y::from(sig.as_str()));
    }
    Signed { sig, saved, replay }
}

/// The minimal case: run once more for its report, signed, and saved unless the directory
/// already holds its signature.
fn found<S: Scripted>(b: &Batch, drawn: &Drawn, seed: u64) -> Failure {
    let f = match case::<S>(b, drawn) {
        Err(f) => f,
        Ok(()) => unreachable!("proptest's minimal case failed when it was drawn, and a case is deterministic"),
    };
    let signed = sign::<S>(b, drawn, &f, seed);
    let mut report = f.report_text().to_owned();
    let steps = drawn.steps.len();
    if f.kind() == FailureKind::Load {
        report.push_str("saved:     nothing: a drawn case that does not load is the distribution's error, not a regression\n");
    } else if signed.sig == DID_NOT_REPLAY {
        report.push_str("saved:     nothing: the saved case passed when replayed without the model, so it did not replay (a case that does not replay is not saved)\n");
    } else {
        report.push_str(&format!("saved:     {}\n", save_file(&b.source, &signed, steps)));
    }
    report.push_str(&format!("seed:      PROPTEST_RNG_SEED={seed} draws this batch again\n"));
    f.retold(report, signed.replay)
}

/// Writes the saved case to `<dir>/regressions/<stem>.<signature>.yaml`, unless a file there
/// holds its signature; what the report says of it.
fn save_file(source: &str, signed: &Signed, steps: usize) -> String {
    let text = format!(
        "# Found by `generate:` in {source}: shrunk to {steps} steps, the model's outcomes written as checks.\n{}",
        serde_yaml_ng::to_string(&signed.saved).unwrap_or_default()
    );
    if source.ends_with("(inline)") {
        return format!("nothing: an inline scenario has no directory; the case, as a scenario file:\n{text}");
    }
    let src = Path::new(source);
    let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("generated");
    let rel_dir = src.parent().unwrap_or_else(|| Path::new("")).join("regressions");
    let dir = manifest_dir().join(&rel_dir);
    if let Some(held) = corpus::holding(&dir, &signed.sig) {
        let name = held.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return format!("nothing new: {} has this failure", rel_dir.join(name).display());
    }
    let path = corpus::free_name(&dir, &corpus::file_name(stem, &signed.sig));
    let shown = rel_dir.join(path.file_name().unwrap_or_default());
    match fs::create_dir_all(&dir).and_then(|()| fs::write(&path, text)) {
        Ok(()) => format!("{}  ({steps} steps, signature \"{}\")", shown.display(), signed.sig),
        Err(e) => format!("nothing: cannot write {}: {e}", shown.display()),
    }
}

/// A batch whose cases all passed, judged: its label counts to the ledger, then each
/// `cover:` goal it missed and its health fail it, the goals first.
fn judged<S: Scripted>(b: &Batch, spec: &Spec, cover: &Cover, h: &Health) -> Result<(), Generated> {
    let cases = h.cases as u64;
    let count = |l: &str| h.labels.get(l).copied().unwrap_or(0);
    if !S::LABELS.is_empty() {
        let each: Vec<String> = S::LABELS.iter().map(|l| format!("{l} in {}", count(l))).collect();
        record_line("labels", &format!("{}: {} over {cases} cases reached {}", b.source, short_type::<S>(), each.join(", ")));
    }
    let mut lines: Vec<(FailureKind, String)> = cover
        .goals
        .iter()
        .filter(|(l, need)| !need.met(count(l), cases))
        .map(|(l, need)| (FailureKind::Coverage, format!("cover.{l}: reached in {} of {cases} cases (needs {need})", count(l))))
        .collect();
    if let Err(Generated::Unmet(mut health)) = healthy(b, spec, h) {
        lines.append(&mut health);
    }
    if lines.is_empty() { Ok(()) } else { Err(Generated::Unmet(lines)) }
}

/// A passing batch's health: more than half the drawn steps refused by both the SUT and
/// the model, or an entry no case drew, fails it (`strict: false`: a ledger line instead).
fn healthy(b: &Batch, spec: &Spec, h: &Health) -> Result<(), Generated> {
    let mut msgs = vec![];
    if h.steps > 0 && h.refused * 2 > h.steps {
        msgs.push(format!(
            "generate: {} of {} drawn steps were refused by both the SUT and the model: the batch mostly tests refusals; reweight `generate.steps`",
            h.refused, h.steps
        ));
    }
    for (k, e) in spec.entries.iter().enumerate() {
        if h.reached[k] == 0 {
            msgs.push(format!(
                "generate.steps[{k}] `{}` was never drawn in {} cases (a `$handle` entry draws only once an earlier step made a handle)",
                e.verb, h.cases
            ));
        }
    }
    if msgs.is_empty() {
        return Ok(());
    }
    if spec.strict {
        return Err(Generated::Unmet(msgs.into_iter().map(|m| (FailureKind::Unchecked, m)).collect()));
    }
    for m in &msgs {
        record_skip("generate-health", &format!("{}: {m}", b.source));
    }
    Ok(())
}

/// The batch's seed: `PROPTEST_RNG_SEED` when set, else a fresh one, printed with a failure.
fn seed() -> u64 {
    env::var("PROPTEST_RNG_SEED")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or_else(|| RandomState::new().hash_one(SystemTime::now()))
}
