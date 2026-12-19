//! `generate:`: drawn steps checked against the model, the first failure shrunk to
//! a minimal case and saved as an ordinary scenario file that reloads and fails the same way.

use std::{
    fs,
    path::{Path, PathBuf},
};

use cleantest::{FailureKind, Scenario, SutExt};

use super::{
    models::{Reference, planted},
    sample::Ring,
};
use crate::support::caught;

/// A directory of its own under the target's temporary directory, holding a copy of the ring's
/// generated file: the saver writes `regressions/` beside it, never into the source tree.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cleantest-generate").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("the target's temporary directory is writable");
    fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/scenarios/ring/generated.yaml"), dir.join("generated.yaml")).expect("the ring's generated file is there");
    dir
}

/// The path after `saved:` in a report, made absolute against the scratch directory's parent
/// layout (the report shows it as the file was given).
fn saved_path(report: &str) -> Option<PathBuf> {
    let line = report.lines().find(|l| l.starts_with("saved:"))?;
    let p = line.trim_start_matches("saved:").trim().split("  (").next()?;
    Some(PathBuf::from(p))
}

#[test]
fn the_planted_wrap_bug_is_found_shrunk_and_saved_as_yaml_that_fails_the_same_way() {
    let dir = scratch("planted");
    let file = dir.join("generated.yaml");
    let f = planted::Ring::scenario_file(&file).against::<Reference>().try_run().unwrap_err();
    let report = f.to_string();
    assert_eq!(f.kind(), FailureKind::Disagrees, "{report}");
    assert!(report.contains("failed: the SUT and a model disagree"), "{report}");
    assert!(report.contains("Ring and Reference disagree at"), "{report}");
    let saved = saved_path(&report).unwrap_or_else(|| panic!("no saved file: {report}"));
    assert!(saved.starts_with(dir.join("regressions")), "{report}");
    let name = saved.file_name().unwrap().to_str().unwrap().to_owned();
    assert!(name.starts_with("generated.mismatch."), "{name}");

    // The saved file: the type, the signature, the shrunk steps with the model's outputs.
    let text = fs::read_to_string(&saved).unwrap();
    let doc: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).unwrap();
    assert_eq!(doc["type"].as_str(), Some("Ring"), "{text}");
    assert_eq!(doc["meta"]["found_by"].as_str(), Some("generate"), "{text}");
    let signature = doc["meta"]["signature"].as_str().unwrap().to_owned();
    assert!(signature.starts_with("Mismatch: ") && signature.ends_with(" @pop"), "{signature}");
    let steps = doc["steps"].as_sequence().unwrap();
    // The bug needs a wrap and four pushes: shrunk, the case is a handful of steps.
    let verbs = steps.iter().filter(|s| s.get("expect").is_none()).count();
    assert!((5..=12).contains(&verbs), "{verbs} steps:\n{text}");
    assert!(doc.get("generate").is_none(), "{text}");

    // It reloads as an ordinary scenario, with no model and no generator, and fails the same
    // way: a value differs at a `pop`, at the path its signature names.
    let again = planted::Ring::scenario_file(&saved).try_run().unwrap_err();
    assert_eq!(again.kind(), FailureKind::Mismatch, "{again}");
    let path = signature.trim_start_matches("Mismatch: ").trim_end_matches(" @pop").to_owned();
    let first = again
        .to_string()
        .lines()
        .find(|l| l.trim_start().starts_with("at ") || l.trim_start().contains(": expected"))
        .unwrap_or_default()
        .to_owned();
    let shown_path: String = first
        .split(": ")
        .find(|p| p.contains('.') && !p.contains(' '))
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_ascii_digit())
        .collect();
    assert_eq!(shown_path, path, "the replay's first failure, {first:?}, is not at {path}:\n{again}");
    // The real ring passes it: the file is the bug's regression test once it is fixed.
    Ring::scenario_file(&saved).run();

    // A second batch finds the same bug, and saves nothing new.
    let f2 = planted::Ring::scenario_file(&file).against::<Reference>().try_run().unwrap_err();
    let r2 = f2.to_string();
    assert!(r2.contains("saved:     nothing new: ") && r2.contains(&name), "{r2}");
    assert_eq!(fs::read_dir(dir.join("regressions")).unwrap().count(), 1);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_batch_against_the_model_draws_every_entry_and_passes() {
    Ring::scenario_file("tests/scenarios/ring/generated.yaml").against::<Reference>().run();
}

#[test]
fn an_entry_no_case_draws_fails_the_batch_unless_not_strict() {
    let yaml = "{ sut: { capacity: 2 }, generate: { steps: [ pop, { push: { $handle: q } } ], len: 1..4 } }";
    let f = Ring::scenario(yaml).against::<Reference>().try_run().unwrap_err();
    assert_eq!(f.kind(), FailureKind::Unchecked);
    assert!(f.to_string().contains("generate.steps[1] `push` was never drawn in"), "{f}");
    let lax = "{ sut: { capacity: 2 }, generate: { steps: [ pop, { push: { $handle: q } } ], len: 1..4, strict: false } }";
    Ring::scenario(lax).against::<Reference>().run();
}

#[test]
fn a_batch_mostly_refused_fails_its_health_check() {
    let yaml = "{ sut: { capacity: 0 }, generate: { steps: [ { push: { $int: 0..9 } } ], len: 1..6 } }";
    let f = Ring::scenario(yaml).against::<Reference>().try_run().unwrap_err();
    assert!(f.to_string().contains("drawn steps were refused by both the SUT and the model"), "{f}");
}

#[test]
fn the_generate_grammar_is_checked_at_load() {
    let load = |yaml: &str| {
        let f = Ring::scenario(yaml).against::<Reference>().try_run().unwrap_err();
        assert_eq!(f.kind(), FailureKind::Load, "{f}");
        f.to_string()
    };
    let r = load("{ sut: { capacity: 2 }, generate: { steps: [ { push: { $ref: x } } ], len: 0..4 } }");
    assert!(r.contains("generate.steps[0].push: `$ref` is a matching operator, valid only outside `generate.steps`"), "{r}");
    let r = load("{ sut: { capacity: 2 }, generate: { steps: [ { shove: 1 } ], len: 0..4 } }");
    assert!(r.contains("generate.steps[0]: unknown step `shove`"), "{r}");
    let r = load("{ sut: { capacity: 2 }, generate: { steps: [ pop ] } }");
    assert!(r.contains("generate.len:"), "{r}");
    let r = load("{ sut: { capacity: 2 }, generate: { steps: [ pop ], len: 0..4 }, steps: [ pop ] }");
    assert!(r.contains("`steps:` beside it would be a second script"), "{r}");
    let r = load("{ sut: { capacity: 2 }, generate: { steps: [ { push: { $int: 9..3 } } ], len: 0..4 } }");
    assert!(r.contains("`{ $int: a..b }`"), "{r}");
    let r = load("{ sut: { capacity: 2 }, generate: { steps: [ { clock.advance: { $int: 1..9 } } ], len: 0..4 } }");
    assert!(r.contains("an integer has no unit"), "{r}");
    // A generator outside `generate.steps` is not a matching operator.
    let r = load("{ sut: { capacity: 2 }, steps: [ { push: { $int: 0..9 } } ] }");
    assert!(r.contains("unknown operator `$int`"), "{r}");
}

#[test]
fn a_generated_batch_needs_a_model_or_invariants() {
    let f = Ring::scenario("{ sut: { capacity: 2 }, invariants: none, generate: { steps: [ pop ], len: 0..4 } }")
        .try_run()
        .unwrap_err();
    assert!(f.to_string().contains("is checked against a model (`.against::<Model>()`) or the type's invariants"), "{f}");
}

#[test]
fn a_test_in_code_cannot_generate() {
    let msg = caught(|| {
        let _ = Scenario::from_yaml("{ generate: { steps: [ pop ], len: 0..4 } }");
    });
    assert!(msg.contains("a test whose steps are code cannot draw them"), "{msg}");
}
