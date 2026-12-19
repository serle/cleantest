//! The sweeps: every point of a test's code, mechanically.
//!
//! The crash-point sweep kills a child running the victim at each world call it makes and runs
//! the survivor on what is left; the fault sweep fails each site of a table with each
//! environmental errno of its call, once.
//!
//! ```text
//!  crash_points(s, victim).run(survivor)
//!  record   fresh world ─► child runs victim ─► its main thread's calls, by identity, × N
//!  run k    fresh world ─► child runs victim, armed { kill at call k }
//!             same calls so far? ─ yes ─► SIGKILL ─► survivor(&w, &at), then the end checks
//!                                └ no  ─► "not deterministic at call j": reported, nothing killed
//!           child exits first ─► "unreached": reported
//! ```
//!
//! A model checker tried other threads and participants that make the same call: with the count
//! kept per thread, a run kills the recorded call or reports that it did not, never another.

use core::panic::AssertUnwindSafe;
use std::{any::Any, collections::BTreeMap, fmt, panic::catch_unwind};

use cleantest_contract::{
    __private::{
        self, RunnerWorld as _,
        catalogue::{Class, rows},
    },
    Child, Report, SimWorld, Sink, Verb,
};
use thiserror::Error;
use worldports::{Call, Site, Sites};

use crate::{
    Scenario,
    ledger::note_check,
    value::{self, show_v},
};

/// Where a crash-point run killed its victim.
#[derive(Clone, Debug, PartialEq, Eq, Report)]
#[non_exhaustive]
pub struct CrashPoint {
    /// The child the victim ran in.
    pub participant: ParticipantName,
    /// The thread, by its spawn path.
    pub thread: SpawnPath,
    /// The point: a site, or the call's part entry.
    pub point: String,
    /// Which arrival at the point (from 1).
    pub nth: u64,
    /// The call: its site, its entry in brackets, and its path (`desk.save (fs.rename) /book`).
    pub call: String,
}

/// A participant of a world (the test process, a child, a peer), by the name the world gives it:
/// `victim` for the crash sweep's child.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParticipantName(String);

impl ParticipantName {
    /// Returns the name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ParticipantName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Report for ParticipantName {
    fn report(&self, out: Sink<'_>) {
        out.str(&self.0);
    }
}

/// A thread of a participant, by its spawn path: `0` the main thread, `0.1` the first thread `0`
/// started through the world, `0.1.2` the second thread that one started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnPath(Vec<u32>);

impl SpawnPath {
    /// Returns the path of a participant's main thread, `0`.
    #[must_use]
    pub fn main() -> Self {
        Self(vec![0])
    }
}

impl fmt::Display for SpawnPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut steps = self.0.iter();
        if let Some(first) = steps.next() {
            write!(f, "{first}")?;
        }
        steps.try_for_each(|s| write!(f, ".{s}"))
    }
}

impl Report for SpawnPath {
    fn report(&self, out: Sink<'_>) {
        out.str(&self.to_string());
    }
}

/// What a sweep covered, and what it could not.
#[derive(Clone, Debug, Default, PartialEq, Eq, Report)]
#[non_exhaustive]
pub struct SweepReport {
    /// The runs made (the crash sweep's recording included).
    pub runs: u64,
    /// The crash points killed and survived, or the (site, errno) pairs reached.
    pub covered: u64,
    /// Crash points the victim exited before reaching.
    pub unreached: Vec<String>,
    /// Crash points whose run diverged from the recording first: `<call> at call <j>`.
    pub not_deterministic: Vec<String>,
    /// (site, errno) pairs the body never reached.
    pub not_covered: Vec<String>,
}

/// Why a sweep failed: its kind is what a test checks, never the words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SweepFailureKind {
    /// A run failed: the survivor or the body returned a panic, or an end check failed.
    RunFailed,
    /// No run covered anything.
    CoveredNothing,
}

impl Report for SweepFailureKind {
    fn report(&self, out: Sink<'_>) {
        out.word(match self {
            Self::RunFailed => "run_failed",
            Self::CoveredNothing => "covered_nothing",
        });
    }
}

/// A sweep's failure: the first failing run, as a reproducible `world.faults:` entry, and what
/// failed.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("{what}\n  reproduce with: world.faults: {{ {run} }}")]
#[non_exhaustive]
pub struct SweepFailure {
    /// The stable part a test checks.
    pub kind: SweepFailureKind,
    /// The failing run's `world.faults:` entry.
    pub run: String,
    /// What failed.
    pub what: String,
}

impl Report for SweepFailure {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("kind", &self.kind).entry("run", &self.run).entry("what", &self.what);
        });
    }
}

/// A crash-point sweep of `victim`, built from `s`: [`CrashSweep::run`] runs it.
#[must_use = "a sweep runs only when `run` is called"]
pub struct CrashSweep<V> {
    scenario: Scenario,
    victim: V,
    from: Option<&'static str>,
}

/// Returns the crash-point sweep of `victim` over worlds built from `s`.
pub fn crash_points<V: Verb>(mut s: Scenario, victim: V) -> CrashSweep<V> {
    s.consumed_by_sweep();
    CrashSweep { scenario: s, victim, from: None }
}

impl<V: Verb> CrashSweep<V> {
    /// Runs only the calls from the victim's first arrival at `site` on (every call, without): a
    /// labelled call's site or a point.
    pub fn record_from<C: Call>(mut self, site: Site<C>) -> Self {
        self.from = Some(site.name());
        self
    }
    /// Records the victim's calls, then kills it at each in a fresh world and runs `survivor`
    /// there.
    ///
    /// # Errors
    ///
    /// [`SweepFailure`] of kind `RunFailed` at the first run whose survivor errs or panics, whose
    /// world's end checks fail, or whose victim's world's end checks fail (the recording's
    /// included); of kind `CoveredNothing` when no run killed and survived.
    ///
    /// # Panics
    ///
    /// When a world cannot be built from the scenario, or the victim cannot be spawned.
    #[track_caller]
    pub fn run<E: Report>(self, mut survivor: impl FnMut(&SimWorld, &CrashPoint) -> Result<(), E>) -> Result<SweepReport, SweepFailure> {
        let mut report = SweepReport::default();
        let recording = {
            let w = self.world();
            let child = w.child("victim").spawn(self.victim);
            let victim = waited(&child, "the recording run");
            let calls = __private::child_calls(&child);
            drop(child);
            report.runs += 1;
            // The victim's failure first; the world's own end checks run either way.
            let world = ended(&w, "the recording run");
            if let Some(f) = victim.or(world) {
                return Err(f);
            }
            calls
        };
        let start = self
            .from
            .map_or(0, |site| recording.iter().position(|c| Identity::of(c).points().any(|p| p == site)).unwrap_or(recording.len()));
        let mut seen: BTreeMap<String, u64> = BTreeMap::new();
        for (k, call) in recording.iter().enumerate() {
            let id = Identity::of(call);
            let point = id.site.unwrap_or(id.entry).to_owned();
            for p in id.points() {
                *seen.entry(p.to_owned()).or_insert(0) += 1;
            }
            if k < start {
                continue;
            }
            let nth = seen.get(&point).copied().unwrap_or(1);
            let shown = id.shown();
            let at = CrashPoint {
                participant: ParticipantName("victim".to_owned()),
                thread: SpawnPath::main(),
                point: point.clone(),
                nth,
                call: shown.clone(),
            };
            let entry = format!("{point}: {{ kill: true, of: {}, thread: {}, nth: {nth}, optional: true }}", at.participant, at.thread);
            let w = self.world();
            let child = __private::kill_at(w.child("victim"), &point, nth, recording[..=k].to_vec()).spawn(self.victim);
            let victim = waited(&child, &entry);
            let killed = __private::child_killed_at(&child).is_some();
            let diverged = __private::child_diverged(&child);
            drop(child);
            report.runs += 1;
            if let Some(f) = victim {
                drop(ended(&w, &entry));
                return Err(f);
            }
            if killed {
                match catch_unwind(AssertUnwindSafe(|| survivor(&w, &at))) {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => return Err(failed(&entry, format!("the survivor after a kill at {shown}: {}", text_of(&e)))),
                    Err(p) => return Err(failed(&entry, format!("the survivor after a kill at {shown} panicked: {}", panic_text(&*p)))),
                }
                if let Some(mut f) = ended(&w, &shown) {
                    f.run = entry;
                    return Err(f);
                }
                report.covered += 1;
            } else if let Some(j) = diverged {
                report.not_deterministic.push(format!("{shown} at call {j}"));
                drop(ended(&w, &shown));
            } else {
                report.unreached.push(shown);
                drop(ended(&w, ""));
            }
        }
        finish(report)
    }
    fn world(&self) -> SimWorld {
        self.scenario.fresh_world(None).unwrap_or_else(|e| panic!("crash_points: the scenario's world: {e}"))
    }
}

/// A fault sweep over a table's sites, built from `s`: [`FaultSweep::run`] runs it.
#[must_use = "a sweep runs only when `run` is called"]
pub struct FaultSweep {
    scenario: Scenario,
    table: Sites,
}

/// Returns the fault sweep of every site of `table` over worlds built from `s`.
pub fn faults(mut s: Scenario, table: Sites) -> FaultSweep {
    s.consumed_by_sweep();
    FaultSweep { scenario: s, table }
}

impl FaultSweep {
    /// Runs `body` once per (site, environmental errno of its call), each in a fresh world whose
    /// site's first call fails with the errno, once. A point is no call and never fails, so the
    /// table's points are not runs of this sweep; the crash sweep kills at them.
    ///
    /// # Errors
    ///
    /// [`SweepFailure`] of kind `RunFailed` at the first run whose body panics or whose world's
    /// end checks fail; of kind `CoveredNothing` when the body reached no site.
    ///
    /// # Panics
    ///
    /// When a world cannot be built from the scenario.
    #[track_caller]
    pub fn run<T, E: Report>(self, mut body: impl FnMut(&SimWorld) -> Result<T, E>) -> Result<SweepReport, SweepFailure> {
        let mut report = SweepReport::default();
        for &(site, entry) in self.table.rows() {
            let Some(row) = rows().find(|r| r.entry() == entry) else { continue };
            let mut codes: Vec<&str> = row
                .conds()
                .iter()
                .filter(|c| c.class() == Class::Environmental)
                .map(|c| c.code().split('/').next().unwrap_or(""))
                .collect();
            codes.dedup();
            for code in codes {
                let fault = format!("{{ fail: {code}, times: 1, optional: true }}");
                let entry = format!("{site}: {fault}");
                let w = self.scenario.fresh_world(Some((site, &fault))).unwrap_or_else(|e| panic!("faults: the scenario's world: {e}"));
                report.runs += 1;
                if let Err(p) = catch_unwind(AssertUnwindSafe(|| drop(body(&w)))) {
                    return Err(failed(&entry, format!("the body panicked with {site} failing {code}: {}", panic_text(&*p))));
                }
                let reached = __private::site_hits(&w.journal(), site) > 0;
                if let Some(mut f) = ended(&w, &entry) {
                    f.run = entry;
                    return Err(f);
                }
                if reached {
                    report.covered += 1;
                } else {
                    report.not_covered.push(format!("{site} {code}"));
                }
            }
        }
        finish(report)
    }
}

/// A call's identity, as the victim's child recorded it: `entry|site|path`.
struct Identity<'a> {
    entry: &'a str,
    site: Option<&'a str>,
    path: &'a str,
}

impl<'a> Identity<'a> {
    fn of(call: &'a str) -> Self {
        let mut f = call.splitn(3, '|');
        let entry = f.next().unwrap_or("");
        let site = f.next().filter(|s| !s.is_empty());
        Self {
            entry,
            site,
            path: f.next().unwrap_or(""),
        }
    }
    /// The call as a report shows it: `desk.save (fs.rename) /book`, `fs.read /book`.
    fn shown(&self) -> String {
        let head = self.site.map_or_else(|| self.entry.to_owned(), |s| format!("{s} ({})", self.entry));
        if self.path.is_empty() { head } else { format!("{head} {}", self.path) }
    }
    /// The points the call arrives at: its site, then its entry.
    fn points(&self) -> impl Iterator<Item = &'a str> {
        self.site.into_iter().chain([self.entry])
    }
}

/// Waits for the run's victim to end: its world's end checks, as a failure if any failed.
fn waited(child: &Child, run: &str) -> Option<SweepFailure> {
    // `Child::wait` fails the test on what the child's world found at its end; the sweep reports it
    // as the run's failure instead, as it does the test process's own end checks.
    catch_unwind(AssertUnwindSafe(|| drop(child.wait())))
        .err()
        .map(|p| failed(run, format!("the victim: {}", panic_text(&*p))))
}

/// The run's world ends: its end checks, as a failure if any failed.
fn ended(w: &SimWorld, at: &str) -> Option<SweepFailure> {
    let late = w.end_checks();
    (!late.is_empty()).then(|| failed(at, format!("the world's end checks found:\n  {}", late.join("\n  "))))
}

fn failed(run: &str, what: String) -> SweepFailure {
    SweepFailure {
        kind: SweepFailureKind::RunFailed,
        run: run.to_owned(),
        what,
    }
}

/// The report, or the failure of a sweep that covered nothing.
fn finish(report: SweepReport) -> Result<SweepReport, SweepFailure> {
    note_check();
    if report.covered == 0 {
        return Err(SweepFailure {
            kind: SweepFailureKind::CoveredNothing,
            run: String::new(),
            what: format!(
                "the sweep covered nothing: {} runs, every one unreached ({:?}), not deterministic ({:?}) or not covered ({:?})",
                report.runs, report.unreached, report.not_deterministic, report.not_covered
            ),
        });
    }
    Ok(report)
}

/// A report's text, as a failure shows a value.
fn text_of(v: &(impl Report + ?Sized)) -> String {
    show_v(&value::of(v))
}

fn panic_text(p: &(dyn Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(ToString::to_string)
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic with a non-text payload".to_owned())
}

impl<V> fmt::Debug for CrashSweep<V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CrashSweep").field("from", &self.from).finish_non_exhaustive()
    }
}

impl fmt::Debug for FaultSweep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FaultSweep").field("table", &self.table).finish_non_exhaustive()
    }
}
