//! A scenario's world: built at the first `s.world()` (or by the runner for a world SUT), its
//! part of a failure report, and its end checks: `expect_declined:`, `expect_sites:`, a fault
//! that never fired and a refusal no test took.

use core::panic::Location;
use std::collections::BTreeMap;

use cleantest_contract::{
    __private,
    __private::{RunnerWorld, WorldDecl},
    DeclinedCall, SimClock, SimWorld,
};
use serde_yaml_ng::Value as Y;

use crate::{
    Expect, FailureKind, Scenario, Sim,
    error::Error,
    failure::{fail_test, render},
    support::test_or_site,
    value,
    value::{Canon, Ctx, of},
    world::world_decl,
};

impl<S> Scenario<S> {
    /// Returns the scenario's world, built at the first call and cloned after.
    ///
    /// The world is everything outside the SUT it can touch, as the scenario's `world:` declares
    /// it (an undeclared part is the empty host). Hand a clone to the SUT's root:
    /// `Desk::in_world(w, cfg)`. Inside a `#[sim_test]`, its clock is the `Sim`'s.
    ///
    /// The one-statement form keeps the scenario: `let w = Scenario::from_yaml(..).world();`
    /// drops the scenario at the end of the statement, and its end (its checks, the world's
    /// end checks, the world's close) waits for the world's last handle to drop on this thread.
    /// A clone still held when the test's thread ends (another thread's, or leaked) aborts the
    /// process, naming the cause, rather than leave the checks unrun.
    ///
    /// ```
    /// use cleantest::prelude::*;
    /// use worldports::prelude::*;
    ///
    /// let w = Scenario::from_yaml("world: { fs: { files: { /etc/desk.yaml: 'port: 9000' } } }").world();
    /// let text = w.fs().read_to_string("/etc/desk.yaml").expect("declared");
    /// expect(&text.as_str()).eq("port: 9000");
    /// ```
    ///
    /// # Panics
    ///
    /// When the world cannot be built (its directory under `/dev/shm/cleantest/`), with the
    /// load report.
    #[track_caller]
    pub fn world(&self) -> SimWorld {
        self.live();
        let at = Location::caller();
        let w = self.world_or().unwrap_or_else(|e| fail_test(at, render(&self.source, &[(FailureKind::Load, e.to_string())])));
        self.world_at.set(Some(self.progress()));
        w
    }
    pub(super) fn world_or(&self) -> Result<SimWorld, Error> {
        if let Some(w) = self.world.get() {
            return Ok(w.clone());
        }
        let decl = match self.doc.get("world").and_then(Y::as_mapping) {
            Some(m) => world_decl(m)?,
            None => WorldDecl::default(),
        };
        // Inside a `#[sim_test]` the world's clock is the `Sim`'s, one timeline, whether the world
        // is made before `run_in` (a start built in code) or by it; a declared `world.clock`
        // moves the sim there now, so a start built in code reads the declared time. A world
        // that declares no clock has the frozen clock: it reads 0 and never moves.
        let clock = match Sim::current() {
            Some(sim) => {
                if let Some(at) = self.clock_at {
                    sim.position(at)?;
                }
                sim.clock()
            }
            None => self.clock.clone().unwrap_or_else(SimClock::frozen),
        };
        let case = (!self.source.ends_with("(inline)")).then_some(self.source.as_str());
        let w = SimWorld::build(decl, clock, __private::test_id(&test_or_site(self.at), case))?;
        w.mark_scenario();
        Ok(self.world.get_or_init(|| w).clone())
    }
    /// A world of its own from the scenario's declaration, `fault` added to its `world.faults`
    /// (`(point, YAML of the fault)`): a sweep's run, built fresh each time, never the scenario's
    /// world.
    pub(crate) fn fresh_world(&self, fault: Option<(&str, &str)>) -> Result<SimWorld, Error> {
        let mut decl = self.doc.get("world").and_then(Y::as_mapping).cloned().unwrap_or_default();
        if let Some((point, yaml)) = fault {
            let f: Y = serde_yaml_ng::from_str(yaml).map_err(|e| Error::World(format!("faults.{point}: {e}")))?;
            let faults = decl.entry(Y::from("faults")).or_insert_with(|| Y::Mapping(serde_yaml_ng::Mapping::new()));
            if let Y::Mapping(m) = faults {
                m.insert(Y::from(point), f);
            }
        }
        let decl = world_decl(&decl)?;
        let clock = self.clock_at.map_or_else(SimClock::frozen, |at| SimClock::at(&at.to_string()));
        let case = (!self.source.ends_with("(inline)")).then_some(self.source.as_str());
        Ok(SimWorld::build(decl, clock, __private::test_id(&test_or_site(self.at), case))?)
    }
    /// The world's part of a failure report: the test's identity, where its evidence is kept,
    /// and the journal's last lines. The evidence is kept when the test fails (the report's
    /// panic is unwinding when the world ends); a test that takes the failure with `try_run`
    /// and passes leaves nothing.
    pub(super) fn with_world(&self, report: String) -> String {
        let Some(w) = self.world.get() else { return report };
        let kept = w.kept_shown();
        let (lines, total) = w.excerpt(8);
        let mut b = format!("--- world\n  test: {}\n  evidence: {kept}/ (kept when the test fails)\n", w.test_id());
        if lines.is_empty() {
            b.push_str("  journal: empty\n");
        } else {
            b.push_str(&format!("  journal ({} of {total} events, the last):\n", lines.len()));
            for l in lines {
                b.push_str(&format!("    {l}\n"));
            }
        }
        // Under Miri, a world that made its directory needs file access, which Miri's isolation
        // refuses: the command that reproduces the test lifts it.
        let report = if cfg!(miri) && w.has_dir() {
            report.replace("reproduce: cargo miri", "reproduce: MIRIFLAGS=-Zmiri-disable-isolation cargo miri")
        } else {
            report
        };
        match report.rfind("reproduce: ") {
            Some(i) => format!("{}{b}{}", &report[..i], &report[i..]),
            None => report + &b,
        }
    }
    /// What the world found wrong at the scenario's end: `expect_declined:` compared with the
    /// calls it refused (taking them), then a declared fault that never fired and every refusal
    /// no test took.
    /// `expect_declined:` matches as a multiset: declined calls from several threads come in any
    /// order, so each expected entry takes a declined call it matches, whatever its place. Returns
    /// whether `expect_declined:` checked something (a non-empty list is a check).
    pub(super) fn world_end(&self) -> bool {
        let mut checked = false;
        if let Some(want) = self.doc.get("expect_declined").cloned() {
            let got = self.world.get().map(SimWorld::take_takeable).unwrap_or_default();
            checked = want.as_sequence().is_some_and(|l| !l.is_empty());
            let got = self.unordered(&want, got);
            self.diff("", "expect_declined", &want, &of(&got), None);
        }
        if let Some(Y::Mapping(want)) = self.doc.get("expect_sites").cloned() {
            checked |= !want.is_empty();
            let got: BTreeMap<String, BTreeMap<&str, u64>> = want
                .keys()
                .filter_map(Y::as_str)
                .map(|k| (k.to_owned(), BTreeMap::from([("hits", self.world.get().map_or(0, |w| __private::site_hits(&w.journal(), k)))])))
                .collect();
            self.diff("", "expect_sites", &Y::Mapping(want), &of(&got), None);
        }
        if let Some(w) = self.world.get() {
            for m in w.end_checks() {
                self.fail(FailureKind::Unchecked, m);
            }
        }
        checked
    }
    /// `got` reordered to line up with the expected list `want`: each expected entry, in order,
    /// paired with a declined call it matches (a search over the pairings, so an earlier loose
    /// entry never takes the call a later one needs), then the calls left over.
    pub(super) fn unordered(&self, want: &Y, mut got: Vec<DeclinedCall>) -> Vec<DeclinedCall> {
        let Some(want) = want.as_sequence() else { return got };
        let names = self.ctx_names();
        let ms = self.sh.matchers.borrow().clone();
        let ctx = Ctx {
            names: &names,
            root: None,
            matchers: &ms,
        };
        let vs: Vec<Canon> = got.iter().map(of).collect();
        let fits: Vec<Vec<bool>> = want.iter().map(|w| vs.iter().map(|v| value::holds(w, v, &ctx)).collect()).collect();
        fn pair(i: usize, fits: &[Vec<bool>], used: &mut Vec<bool>, take: &mut Vec<usize>) -> bool {
            if i == fits.len() {
                return true;
            }
            for j in 0..used.len() {
                if !used[j] && fits[i][j] {
                    used[j] = true;
                    take.push(j);
                    if pair(i + 1, fits, used, take) {
                        return true;
                    }
                    take.pop();
                    used[j] = false;
                }
            }
            false
        }
        let mut used = vec![false; got.len()];
        let mut take = vec![];
        if !pair(0, &fits, &mut used, &mut take) {
            // No full pairing: keep each entry's first free match, so the report names what differs.
            take.clear();
            used.fill(false);
            for row in &fits {
                if let Some(j) = (0..got.len()).find(|&j| !used[j] && row[j]) {
                    used[j] = true;
                    take.push(j);
                }
            }
        }
        let mut slots: Vec<Option<DeclinedCall>> = got.drain(..).map(Some).collect();
        let mut out: Vec<DeclinedCall> = take.iter().filter_map(|&j| slots[j].take()).collect();
        out.extend(slots.into_iter().flatten());
        out
    }
    /// Closes the scenario's world: removed when the scenario passed, kept when it failed.
    pub(super) fn world_close(&self) {
        if let Some(w) = self.world.get() {
            w.finalise(!self.sh.failures.borrow().is_empty());
        }
    }
    /// Takes the calls the scenario's world refused that no test has taken, as a chain to check.
    ///
    /// `s.expect_declined().len(1)`: its failures join the scenario's report, and a refusal it
    /// takes no longer fails the test at the world's end. YAML's twin is `expect_declined:`.
    ///
    /// # Panics
    ///
    /// When a declined call is one the host model would answer, which no test may expect.
    #[track_caller]
    pub fn expect_declined(&self) -> Expect<'_, Vec<DeclinedCall>> {
        self.live();
        if let Some(r) = self.world.get().and_then(|w| w.answered_later().into_iter().next()) {
            panic!("s.expect_declined(): {r}; it {}", __private::ANSWERED_LATER);
        }
        let got = self.world.get().map(SimWorld::take_takeable).unwrap_or_default();
        Expect::in_scenario_owned(Box::new(got), Location::caller(), &self.sh)
    }
}
