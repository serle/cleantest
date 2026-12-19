//! `cover:` and `never:`: the labels a generated batch must reach, and the labels no run may emit.
//!
//! A goal is counted over a batch's drawn cases, so only a `generate:` scenario has one. `never:`
//! is judged at the step that emits the label, in every run, so a drawn case that emits one is
//! an ordinary failure: shrunk, and saved as a file that keeps the `never:` and so replays it.

use core::{cell::RefCell, fmt};

use cleantest_contract::Scripted;
use serde_yaml_ng::{Mapping, Value as Y};
use thiserror::Error;

use crate::support::short_type;

/// How often a goal's label must be reached.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Need {
    /// In at least this many cases (`">= 1"`, or a bare `1`).
    Cases(u64),
    /// In at least this share of the cases, in percent (`">= 5%"`).
    Share(f64),
}

/// A scenario's `cover:`: its goals, and its `never:` labels.
#[derive(Debug, Default)]
pub(crate) struct Cover {
    pub(crate) goals: Vec<(String, Need)>,
    pub(crate) never: Vec<String>,
}

/// Why a scenario's `cover:` does not load.
#[derive(Debug, Error)]
pub(crate) enum CoverError {
    /// `cover:` is not a map.
    #[error("cover: a map of label to goal (`ring.wrapped: \">= 5%\"`, `refused.full: \">= 1\"`), and `never: [label, ..]`")]
    Shape,
    /// `never:` is not a list of label names.
    #[error("cover.never: a list of labels that must never be emitted (`never: [ring.overwrote_live]`)")]
    NeverShape,
    /// A name the type does not declare.
    #[error("{at}: `{name}` is not a label of `{ty}`{}", declared_list(labels))]
    Undeclared { at: String, name: String, ty: String, labels: &'static [&'static str] },
    /// A goal that is neither a share nor a count.
    #[error("cover.{0}: a goal is `\">= 5%\"` (a share of the cases) or `\">= 1\"` (a number of cases)")]
    Goal(String),
    /// A label that is both a goal and a `never:` label.
    #[error("cover.{0}: `{0}` is both a goal and a `never:` label; a label is one or the other")]
    Both(String),
    /// A `cover:` with no goal and no `never:`.
    #[error("cover: names no goal and no `never:`, so it checks nothing; remove it")]
    Empty,
    /// A goal in a scenario that draws no batch.
    #[error("cover.{0}: a goal is counted over the cases of a generated batch, and this scenario has no `generate:`; a single run checks `never:` only")]
    NoBatch(String),
}

/// The tail of [`CoverError::Undeclared`]: the type's labels, or how to declare the first.
fn declared_list(labels: &[&str]) -> String {
    if labels.is_empty() {
        ", which declares none (`#[sut(labels = [..])]`)".to_owned()
    } else {
        format!("; its labels: {}", labels.join(", "))
    }
}

impl Cover {
    /// Reads `cover:` for `S`; `generated` says whether the scenario draws a batch to count
    /// goals over.
    pub(crate) fn read<S: Scripted>(doc: &Mapping, generated: bool) -> Result<Self, CoverError> {
        let Some(y) = doc.get("cover") else { return Ok(Self::default()) };
        let Y::Mapping(m) = y else { return Err(CoverError::Shape) };
        let mut c = Self::default();
        for (k, v) in m {
            let k = k.as_str().unwrap_or_default();
            if k == "never" {
                let list = v.as_sequence().filter(|l| !l.is_empty()).ok_or(CoverError::NeverShape)?;
                for n in list {
                    let n = n.as_str().ok_or(CoverError::NeverShape)?;
                    declared::<S>("cover.never", n)?;
                    c.never.push(n.to_owned());
                }
            } else {
                declared::<S>(&format!("cover.{k}"), k)?;
                c.goals.push((k.to_owned(), need(k, v)?));
            }
        }
        if let Some((g, _)) = c.goals.iter().find(|(g, _)| c.never.contains(g)) {
            return Err(CoverError::Both(g.clone()));
        }
        if c.goals.is_empty() && c.never.is_empty() {
            return Err(CoverError::Empty);
        }
        if !generated && let Some((g, _)) = c.goals.first() {
            return Err(CoverError::NoBatch(g.clone()));
        }
        Ok(c)
    }
}

/// Checks that `name` is one of `S`'s declared labels; `at` is where `cover:` names it.
fn declared<S: Scripted>(at: &str, name: &str) -> Result<(), CoverError> {
    if S::LABELS.contains(&name) {
        return Ok(());
    }
    Err(CoverError::Undeclared {
        at: at.to_owned(),
        name: name.to_owned(),
        ty: short_type::<S>().to_owned(),
        labels: S::LABELS,
    })
}

/// Parses a goal: `">= 5%"`, `">= 1"` or a bare count.
fn need(label: &str, v: &Y) -> Result<Need, CoverError> {
    let shape = || CoverError::Goal(label.to_owned());
    if let Some(n) = v.as_u64() {
        return Ok(Need::Cases(n));
    }
    let s = v.as_str().ok_or_else(shape)?.trim();
    let s = s.strip_prefix(">=").ok_or_else(shape)?.trim();
    match s.strip_suffix('%') {
        Some(p) => match p.trim().parse::<f64>() {
            Ok(p) if (0.0..=100.0).contains(&p) => Ok(Need::Share(p)),
            _ => Err(shape()),
        },
        None => s.parse::<u64>().map(Need::Cases).map_err(|_| shape()),
    }
}

impl Need {
    /// Returns whether reaching the label in `reached` of `cases` cases meets the goal.
    #[cfg(feature = "generate")]
    #[expect(clippy::cast_precision_loss, reason = "case counts are far below 2^52")]
    pub(crate) fn met(self, reached: u64, cases: u64) -> bool {
        match self {
            Self::Cases(n) => reached >= n,
            Self::Share(p) => reached as f64 * 100.0 >= p * cases as f64,
        }
    }
}

impl fmt::Display for Need {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cases(n) => write!(f, ">= {n}"),
            Self::Share(p) => write!(f, ">= {p}%"),
        }
    }
}

/// Returns the `cover:` one case keeps, its `never:` alone: a goal is judged over the batch,
/// while a `never:` must fail the case, and its saved file, at the step.
#[cfg(feature = "generate")]
pub(crate) fn never_only(doc: &Mapping) -> Option<Y> {
    let never = doc.get("cover")?.get("never")?.clone();
    let mut m = Mapping::new();
    m.insert(Y::from("never"), never);
    Some(Y::Mapping(m))
}

/// Judges the labels a step emitted against `S`'s declared labels and the run's `never:`,
/// returning one failure message per offending label, each placed at `at`.
pub(crate) fn judge<S: Scripted>(at: &str, labels: &[&'static str], never: &[String]) -> Vec<String> {
    let mut out = vec![];
    for l in labels {
        if !S::LABELS.contains(l) {
            let ty = short_type::<S>();
            let have = if S::LABELS.is_empty() { "none".to_owned() } else { S::LABELS.join(", ") };
            out.push(format!(
                "at {at}: emitted the label `{l}`, which `{ty}` does not declare (its labels: {have}): add it to `#[sut(labels = [..])]`"
            ));
        } else if never.iter().any(|n| n == l) {
            out.push(format!("at {at}: emitted the label `{l}`, which `cover.never` forbids"));
        }
        note(l);
    }
    out
}

thread_local! {
    /// The labels a generated batch's current case emitted. `None` outside a batch, so an
    /// ordinary run keeps nothing. Thread-local because a batch runs its cases on its own thread,
    /// one after another (an async SUT, whose steps might move, cannot generate).
    static SEEN: RefCell<Option<Vec<&'static str>>> = const { RefCell::new(None) };
}

/// Counts `label` for the case being collected, if any.
fn note(label: &'static str) {
    SEEN.with(|s| {
        if let Some(v) = s.borrow_mut().as_mut() {
            v.push(label);
        }
    });
}

/// Starts collecting a case's labels on this thread.
#[cfg(feature = "generate")]
pub(crate) fn collect() {
    SEEN.with(|s| *s.borrow_mut() = Some(vec![]));
}

/// Returns the distinct labels emitted since [`collect`], and stops collecting.
#[cfg(feature = "generate")]
pub(crate) fn collected() -> Vec<&'static str> {
    let mut v = SEEN.with(|s| s.borrow_mut().take()).unwrap_or_default();
    v.sort_unstable();
    v.dedup();
    v
}
