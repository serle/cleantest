//! The regression corpus: a failure's signature, the saved file's name, and the directory's
//! files deduplicated by signature.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_yaml_ng::Value as Y;

use crate::{FailureKind, scenario::split_entry};

/// The signature of a run's first failure: its class and subject, then
/// ` @<verb>`, the failing step's verb, never its index, so two witnesses of one bug that fail
/// at different places share it. `steps` is the script the failure is of.
pub(super) fn signature(first: &(FailureKind, String), steps: &[Y]) -> String {
    let (kind, msg) = first;
    let (step, rest) = split_label(msg);
    let verb = verb_at(steps, step);
    let head = match kind {
        FailureKind::Mismatch => format!("Mismatch: {}", normal_path(rest.split_once(": ").map_or(rest, |(p, _)| p))),
        FailureKind::Invariant => {
            let name = rest.strip_prefix("invariant ").and_then(|r| r.split_whitespace().next()).unwrap_or(rest);
            format!("Invariant: {name}")
        }
        FailureKind::Refused => {
            let shown = rest.strip_prefix("refused with ").unwrap_or(rest).trim_start_matches(['{', ' ']);
            let variant: String = shown.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            format!("Refused: {verb}/{variant}")
        }
        FailureKind::NotRefused => format!("NotRefused: {verb}"),
        FailureKind::Unchecked => format!("End: {}", rest.split([':', ';', '(']).next().unwrap_or(rest).trim()),
        // A replay runs no model; a disagreement comes from a run that had one.
        FailureKind::Disagrees => format!("Disagrees: {}", rest.split_once(" disagree at ").map_or(rest, |(_, p)| p.split(':').next().unwrap_or(p))),
        FailureKind::Load => format!("Load: {}", rest.split([':', ';']).next().unwrap_or(rest).trim()),
        // A label at a step: a `cover.never` one, or one the type does not declare.
        FailureKind::Coverage => {
            let label = rest.split('`').nth(1).unwrap_or(rest);
            if rest.contains("`cover.never`") { format!("Never: {label}") } else { format!("Label: {label}") }
        }
    };
    format!("{head} @{verb}")
}

/// A report line's place and the rest: `at steps[3] `push`: …` is `(Some(3), "…")`; a line
/// with no place (`expect:`'s, at the end) is `(None, line)`.
fn split_label(msg: &str) -> (Option<usize>, &str) {
    let Some(r) = msg.strip_prefix("at ") else { return (None, msg) };
    let Some((label, rest)) = r.split_once(": ") else { return (None, msg) };
    let step = label.strip_prefix("steps[").and_then(|l| l.split(']').next()).and_then(|n| n.parse().ok());
    // `at sut: …` (an invariant false from the start) has no step.
    (step.or(if label == "sut" { Some(usize::MAX) } else { None }), rest)
}

/// The verb of the step at `step`, or of the last step before it when that entry is not a
/// verb (a checkpoint, a clock advance); with no place, the last step's; `sut` before any.
fn verb_at(steps: &[Y], step: Option<usize>) -> String {
    if step == Some(usize::MAX) {
        return "sut".into();
    }
    let upto = step.map_or(steps.len(), |i| (i + 1).min(steps.len()));
    steps[..upto]
        .iter()
        .rev()
        .map(|e| split_entry(e).1)
        .find(|v| !["expect", "await", "clock.advance"].contains(&v.as_str()))
        .unwrap_or_else(|| "sut".into())
}

/// A path with its indices dropped (`steps[3].out` is `steps[].out`), and with a key that is a
/// handle's name (`h0`, `h12`) dropped too, so the same bug at another place or handle matches.
fn normal_path(p: &str) -> String {
    let mut out = String::new();
    let mut chars = p.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '[' {
            while chars.peek().is_some_and(char::is_ascii_digit) {
                chars.next();
            }
        }
    }
    out.split('.')
        .filter(|seg| !(seg.len() > 1 && seg.starts_with('h') && seg[1..].chars().all(|c| c.is_ascii_digit())))
        .collect::<Vec<_>>()
        .join(".")
}

/// The file name of a saved failure: `<stem>.<signature>.yaml`, the signature lower-cased,
/// `[]` dropped, `: `, ` @` and `/` as `.`, and any other character outside `[a-z0-9_.]` as `_`.
pub(super) fn file_name(stem: &str, signature: &str) -> String {
    let s = signature.to_lowercase().replace("[]", "").replace(": ", ".").replace(" @", ".").replace('/', ".");
    let s: String = s.chars().map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.' { c } else { '_' }).collect();
    format!("{stem}.{s}.yaml")
}

/// The file of `dir` whose `meta.signature` is `signature`, if any.
pub(super) fn holding(dir: &Path, signature: &str) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "yaml"))
        .collect();
    files.sort();
    files.into_iter().find(|p| {
        fs::read_to_string(p)
            .ok()
            .and_then(|t| serde_yaml_ng::from_str::<Y>(&t).ok())
            .and_then(|y| y.get("meta")?.get("signature")?.as_str().map(|s| s == signature))
            .unwrap_or(false)
    })
}

/// A name for a new file in `dir`: `name`, or `name` with `_2`, `_3`, … before `.yaml` when a
/// file of another signature has it (two signatures may escape alike).
pub(super) fn free_name(dir: &Path, name: &str) -> PathBuf {
    let base = name.strip_suffix(".yaml").unwrap_or(name);
    (1..)
        .map(|n| if n == 1 { dir.join(name) } else { dir.join(format!("{base}_{n}.yaml")) })
        .find(|p| !p.exists())
        .expect("invariant: some name is free")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(y: &str) -> Vec<Y> {
        serde_yaml_ng::from_str(y).expect("a test's steps are YAML")
    }

    #[test]
    fn a_mismatch_signs_its_path_without_indices_and_its_verb() {
        let s = steps("[ { push: 1 }, pop, { push: 2 }, pop ]");
        let sig = signature(&(FailureKind::Mismatch, "at steps[3] `pop`: steps[3].out: expected 1, got 2".into()), &s);
        assert_eq!(sig, "Mismatch: steps[].out @pop");
        let end = signature(&(FailureKind::Mismatch, "expect.popped[3]: expected 0, got 1".into()), &s);
        assert_eq!(end, "Mismatch: expect.popped[] @pop");
        assert_eq!(file_name("generated", &end), "generated.mismatch.expect.popped.pop.yaml");
    }

    #[test]
    fn a_checkpoint_signs_with_the_step_before_it_and_a_handle_key_is_dropped() {
        let s = steps("[ { open: {} }, { expect: { open: { h0: 1 } } } ]");
        let sig = signature(&(FailureKind::Mismatch, "at steps[1] (checkpoint): steps[1].expect.open.h0: expected 1, got 2".into()), &s);
        assert_eq!(sig, "Mismatch: steps[].expect.open @open");
    }

    #[test]
    fn each_class_has_its_form() {
        let s = steps("[ { push: 1 }, { push: 2 } ]");
        let inv = signature(&(FailureKind::Invariant, "at steps[1] `push`: invariant len_le_capacity broke: 4 > 3".into()), &s);
        assert_eq!(inv, "Invariant: len_le_capacity @push");
        let r = signature(&(FailureKind::Refused, "at steps[0] `push`: refused with Full, and no `expect_error:` expected it".into()), &s);
        assert_eq!(r, "Refused: push/Full @push");
        assert_eq!(file_name("g", &r), "g.refused.push.full.push.yaml");
        let n = signature(&(FailureKind::NotRefused, "at steps[1] `push`: expected refusal Full, got success".into()), &s);
        assert_eq!(n, "NotRefused: push @push");
        let start = signature(&(FailureKind::Invariant, "at sut: invariant len_le_capacity broke".into()), &s);
        assert_eq!(start, "Invariant: len_le_capacity @sut");
    }
}
