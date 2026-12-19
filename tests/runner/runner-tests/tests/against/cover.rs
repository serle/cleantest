//! `cover:` and `never:`: a generated batch must reach the labels it names, a `never:`
//! label fails the case that emits it and shrinks like any failure, every name is a declared
//! label, and a batch's label counts are in the run's ledger.

use std::{
    convert::Infallible,
    env, fs,
    path::{Path, PathBuf},
};

use cleantest::{Emit, FailureKind, Report, Sut, SutExt};
use serde::{Deserialize, Deserializer};
use serde_yaml_ng::Value;

use super::{
    models::{Reference, overwriting},
    sample::Ring,
};

/// A directory of its own under the target's temporary directory, holding `file` as
/// `generated.yaml`: the saver writes `regressions/` beside it, never into the source tree.
fn scratch(name: &str, file: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cleantest-cover").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("the target's temporary directory is writable");
    fs::write(dir.join("generated.yaml"), file).expect("the scratch file is written");
    dir.join("generated.yaml")
}

/// The lines of this run's ledgers of `kind` written by this test.
fn ledger(kind: &str, test: &str) -> Vec<String> {
    let exe = env::current_exe().expect("the test binary's path");
    let target = exe.ancestors().find(|d| d.join("CACHEDIR.TAG").is_file()).expect("the target directory");
    let Ok(dir) = fs::read_dir(target.join("cleantest/skips")) else { return vec![] };
    dir.filter_map(Result::ok)
        .filter_map(|e| fs::read_to_string(e.path()).ok())
        .flat_map(|t| t.lines().map(str::to_owned).collect::<Vec<_>>())
        .filter(|l| {
            let cols: Vec<&str> = l.split('\t').collect();
            cols.get(1).is_some_and(|t| t.ends_with(test)) && cols.get(2) == Some(&kind)
        })
        .collect()
}

/// Only pushes, at most two of them, into a ring of three: no case ever wraps it.
const NEVER_WRAPS: &str = r#"
sut: { capacity: 3 }
generate:
  steps:
    - push: { $int: 0..100 }
  len: 0..3
cover:
  ring.wrapped: ">= 5%"
  refused.full: ">= 1"
"#;

#[test]
fn a_cover_goal_never_met_fails_the_batch_naming_the_goal() {
    let f = Ring::scenario(NEVER_WRAPS).against::<Reference>().try_run().unwrap_err();
    let report = f.to_string();
    assert_eq!(f.kind(), FailureKind::Coverage, "{report}");
    assert!(report.contains("failed: a coverage requirement was not met"), "{report}");
    let wrapped = report.lines().find(|l| l.contains("cover.ring.wrapped:")).unwrap_or_else(|| panic!("{report}"));
    assert!(wrapped.contains("cover.ring.wrapped: reached in 0 of ") && wrapped.ends_with(" cases (needs >= 5%)"), "{report}");
    let full = report.lines().find(|l| l.contains("cover.refused.full:")).unwrap_or_else(|| panic!("{report}"));
    assert!(full.ends_with(" cases (needs >= 1)"), "{report}");
}

#[test]
fn a_batch_that_meets_its_goals_passes_and_writes_its_label_counts_to_the_ledger() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/scenarios/ring/generated.yaml");
    Ring::scenario_file(&file).against::<Reference>().run();
    let lines = ledger("labels", "a_batch_that_meets_its_goals_passes_and_writes_its_label_counts_to_the_ledger");
    let line = lines.last().unwrap_or_else(|| panic!("no `labels` line in the ledger"));
    let why = line.split('\t').nth(3).unwrap_or_default();
    assert!(why.contains("tests/scenarios/ring/generated.yaml: Ring over "), "{line}");
    assert!(
        why.contains(" cases reached ring.wrapped in ") && why.contains(", refused.full in ") && why.ends_with(", ring.overwrote_live in 0"),
        "{line}"
    );
    let wrapped: u64 = why.split("ring.wrapped in ").nth(1).and_then(|r| r.split(',').next()).and_then(|n| n.parse().ok()).unwrap_or(0);
    assert!(wrapped > 0, "{line}");
}

const OVERWRITES: &str = r"
# A ring that overwrites when full: the batch must never emit `ring.overwrote_live`.
sut: { capacity: 3 }
generate:
  steps:
    - push: { $int: 0..100 }
      weight: 3
    - pop
  len: 0..24
invariants: [len_le_capacity]
cover:
  never: [ring.overwrote_live]
";

#[test]
fn a_never_label_drawn_fails_the_case_shrinks_and_saves_a_file_that_fails_the_same_way() {
    let file = scratch("never", OVERWRITES);
    let f = overwriting::Ring::scenario_file(&file).try_run().unwrap_err();
    let report = f.to_string();
    assert_eq!(f.kind(), FailureKind::Coverage, "{report}");
    assert!(report.contains("emitted the label `ring.overwrote_live`, which `cover.never` forbids"), "{report}");
    let saved = report
        .lines()
        .find(|l| l.starts_with("saved:"))
        .and_then(|l| l.trim_start_matches("saved:").trim().split("  (").next())
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("no saved file: {report}"));
    let text = fs::read_to_string(&saved).unwrap_or_else(|e| panic!("{}: {e}\n{report}", saved.display()));
    let doc: Value = serde_yaml_ng::from_str(&text).unwrap();
    assert_eq!(doc["meta"]["signature"].as_str(), Some("Never: ring.overwrote_live @push"), "{text}");
    assert_eq!(saved.file_name().and_then(|n| n.to_str()), Some("generated.never.ring.overwrote_live.push.yaml"), "{text}");
    // Shrunk to the least that overwrites: three pushes fill the ring, the fourth overwrites.
    let pushes = doc["steps"].as_sequence().unwrap().iter().filter(|s| s.get("push").is_some()).count();
    assert_eq!(pushes, 4, "{text}");
    // The saved file keeps the `never:` (a goal would be the batch's), so it replays the same way.
    assert_eq!(doc["cover"]["never"][0].as_str(), Some("ring.overwrote_live"), "{text}");
    assert!(doc["cover"].as_mapping().is_some_and(|m| m.len() == 1), "{text}");
    let again = overwriting::Ring::scenario_file(&saved).try_run().unwrap_err();
    assert_eq!(again.kind(), FailureKind::Coverage, "{again}");
    assert!(
        again.to_string().contains("at steps[3] `push`: emitted the label `ring.overwrote_live`, which `cover.never` forbids"),
        "{again}"
    );
}

#[test]
fn a_single_run_checks_never_at_the_step_that_emits_it() {
    let yaml = "sut: { capacity: 1 }\ncover: { never: [ring.overwrote_live] }\nsteps: [ { push: 1 }, { push: 2 } ]";
    let f = overwriting::Ring::scenario(yaml).try_run().unwrap_err();
    assert_eq!(f.kind(), FailureKind::Coverage, "{f}");
    assert!(
        f.to_string().contains("at steps[1] `push`: emitted the label `ring.overwrote_live`, which `cover.never` forbids"),
        "{f}"
    );
    Ring::scenario("sut: { capacity: 1 }\ncover: { never: [ring.overwrote_live] }\nsteps: [ { push: 1 }, { push: 2, expect_error: Full } ]").run();
}

#[test]
fn cover_names_only_declared_labels_and_a_goal_needs_a_batch() {
    let load = |yaml: &str| {
        let f = Ring::scenario(yaml).try_run().unwrap_err();
        assert_eq!(f.kind(), FailureKind::Load, "{f}");
        f.to_string()
    };
    let batch = "sut: { capacity: 3 }\ngenerate: { steps: [ pop ], len: 0..2 }\n";
    let r = load(&format!("{batch}cover: {{ ring.wraped: '>= 1' }}"));
    assert!(
        r.contains("cover.ring.wraped: `ring.wraped` is not a label of `Ring`; its labels: ring.wrapped, refused.full, ring.overwrote_live"),
        "{r}"
    );
    let r = load(&format!("{batch}cover: {{ never: [ring.overwrote] }}"));
    assert!(r.contains("cover.never: `ring.overwrote` is not a label of `Ring`; its labels:"), "{r}");
    let r = load("sut: { capacity: 3 }\nsteps: [ pop ]\ncover: { ring.wrapped: '>= 1' }");
    assert!(
        r.contains("cover.ring.wrapped: a goal is counted over the cases of a generated batch, and this scenario has no `generate:`"),
        "{r}"
    );
    let r = load(&format!("{batch}cover: {{ ring.wrapped: 'often' }}"));
    assert!(r.contains("cover.ring.wrapped: a goal is `\">= 5%\"` (a share of the cases) or `\">= 1\"` (a number of cases)"), "{r}");
    let r = load(&format!("{batch}cover: {{ ring.wrapped: '>= 1', never: [ring.wrapped] }}"));
    assert!(r.contains("cover.ring.wrapped: `ring.wrapped` is both a goal and a `never:` label"), "{r}");
    let r = load(&format!("{batch}cover: {{}}"));
    assert!(r.contains("cover: names no goal and no `never:`, so it checks nothing"), "{r}");
}

/// `Loose`'s one step.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum LooseStep {
    Tick,
}

/// A counter that emits a label it does not declare.
#[derive(Deserialize, Report)]
struct Loose {
    n: u32,
}

impl Sut for Loose {
    type Step = LooseStep;
    type Refusal = Infallible;
    const LABELS: &'static [&'static str] = &["loose.counted"];
    fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::deserialize(d)
    }
    fn apply(&mut self, _: &LooseStep) -> Result<(), Self::Refusal> {
        self.n += 1;
        Ok(())
    }
    fn emitted(&mut self, out: &mut Emit<'_>) {
        out.label("loose.made_up");
    }
}

#[test]
fn an_undeclared_label_fails_the_run_naming_the_declared_ones() {
    let f = Loose::scenario("sut: { n: 0 }\nsteps: [ tick ]\nexpect: { n: 1 }").try_run().unwrap_err();
    assert_eq!(f.kind(), FailureKind::Coverage, "{f}");
    assert!(
        f.to_string()
            .contains("at steps[0] `tick`: emitted the label `loose.made_up`, which `Loose` does not declare (its labels: loose.counted): add it to `#[sut(labels = [..])]`"),
        "{f}"
    );
}
