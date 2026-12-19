//! What every scenario does, in either mode: its world, `expect`, `get`, `set`, the report, and the checks at drop.

use core::{
    any::type_name,
    cell::{Cell, RefCell},
    marker::PhantomData,
    panic::Location,
};
use std::{io, io::Write, mem, thread};

use cleantest_contract::{__private::RunnerWorld, Matcher, Report, SimClock, matcher_name};
use serde::Serialize;
use serde_yaml_ng::{Mapping, Value as Y};

use crate::{
    CodeSteps, Expect, FailureKind, PolledCheck, Probe, Ref, Scenario,
    error::Error,
    failure::{fail_test, render},
    ledger::{checks_made, skipped},
    scenario::{
        Steps,
        keys::{check_world, in_sim},
        load::refs_in,
        world_clock,
    },
    support::short_name,
    value,
    value::{Canon, Ctx, Seg, compare, from_yaml, parse_path, render_path, yaml_text},
};

impl<S> Scenario<S> {
    pub(super) fn live(&self) {
        assert!(!skipped(), "{}: skip() was called without `return`: write `return cleantest::skip(..);`", self.source);
    }
    pub(super) fn fail(&self, kind: FailureKind, msg: String) {
        self.sh.failures.borrow_mut().push((kind, msg));
    }
    pub(super) fn ctx_names(&self) -> Vec<(String, Canon)> {
        self.sh.names.borrow().clone()
    }
    /// Compares under `path`, each difference prefixed by the step it is at.
    pub(super) fn diff(&self, at: &str, path: &str, want: &Y, actual: &Canon, root: Option<&Canon>) {
        let names = self.ctx_names();
        let ms = self.sh.matchers.borrow().clone();
        let ctx = Ctx { names: &names, root, matchers: &ms };
        let mut d = vec![];
        compare(path, want, actual, &ctx, &mut d);
        for m in d {
            self.fail(FailureKind::Mismatch, if at.is_empty() { m } else { format!("at {at}: {m}") });
        }
    }
    /// The scenario's clock, the world's (`s.world().clock()` is the one door): declared by
    /// `world: { clock: … }`, it moves with `advance`; undeclared, it reads 0 and an advance
    /// panics naming the key. Inside a `#[sim_test]` it is the `Sim`'s, one timeline, moved to a
    /// declared `world.clock` first.
    #[track_caller]
    pub(super) fn clock_ref(&self) -> &SimClock {
        if let Some(c) = &self.clock {
            return c;
        }
        let _ = self.world();
        self.world.get().expect("invariant: `self.world()` built the world on the line above").sim_clock()
    }
    /// Starts an [`expect_eventually`](crate::expect_eventually) check on the scenario's clock.
    ///
    /// Its failure joins the scenario's report, named after the last step performed.
    #[track_caller]
    pub fn expect_eventually<'a, K, F: Probe<K, SimClock>>(&'a self, probe: F) -> PolledCheck<'a, F, K, SimClock> {
        self.live();
        PolledCheck::eventually_in(self.clock_ref(), probe, Location::caller(), &self.sh, self.context())
    }
    /// Starts an [`expect_consistently`](crate::expect_consistently) check on the scenario's clock.
    ///
    /// Its failure joins the scenario's report, named after the last step performed.
    #[track_caller]
    pub fn expect_consistently<'a, K, F: Probe<K, SimClock>>(&'a self, probe: F) -> PolledCheck<'a, F, K, SimClock> {
        self.live();
        PolledCheck::consistently_in(self.clock_ref(), probe, Location::caller(), &self.sh, self.context())
    }
    pub(super) fn context(&self) -> Option<String> {
        match self.next.get() {
            0 => Some("before steps[0]".into()),
            n => Some(format!("after steps[{}]", n - 1)),
        }
    }
    /// Checks a value inside the scenario: the same chain as [`crate::expect`]; its failures join
    /// this scenario's one report, raised when the scenario ends (`finish`, `run`, or the end of
    /// the test).
    #[track_caller]
    pub fn expect<'a, T: Report + ?Sized>(&'a self, actual: &'a T) -> Expect<'a, T> {
        self.live();
        Expect::in_scenario(actual, Location::caller(), &self.sh)
    }
    /// Returns a value from the scenario by its path, as a matcher operand the report names.
    ///
    /// The path is an `as:` name (`q1.bid`), else a `types:` entry (`order.limit`), else a
    /// top-level key (`sut.capacity`).
    ///
    /// # Panics
    ///
    /// When the path names nothing, listing what there is.
    #[track_caller]
    pub fn get(&self, path: &str) -> Ref {
        self.live();
        let segs = parse_path(path).unwrap_or_else(|e| panic!("{}: get: {e}", self.source));
        let Seg::Key(first) = &segs[0] else {
            panic!("{}: get(\"{path}\"): a path starts with a name", self.source)
        };
        let found = if let Some((_, v)) = self.sh.names.borrow().iter().find(|(n, _)| n == first) {
            self.read_names.borrow_mut().push(first.clone());
            value::at(v, &segs[1..]).cloned()
        } else if let Some(t) = self.doc.get("types").and_then(|t| t.get(first.as_str())) {
            self.read_names.borrow_mut().push(format!("types.{first}"));
            value::at(&from_yaml(t), &segs[1..]).cloned()
        } else {
            value::at(&from_yaml(&Y::Mapping(self.doc.clone())), &segs).cloned()
        };
        let v = found.unwrap_or_else(|| {
            let names: Vec<_> = self.sh.names.borrow().iter().map(|(n, _)| n.clone()).collect();
            let types: Vec<_> = self
                .doc
                .get("types")
                .and_then(Y::as_mapping)
                .map(|m| m.keys().filter_map(Y::as_str).map(str::to_owned).collect())
                .unwrap_or_default();
            panic!(
                "{}: get(\"{path}\") names nothing; the `as:` names are [{}], the `types:` are [{}]",
                self.source,
                names.join(", "),
                types.join(", ")
            )
        });
        Ref { name: path.to_owned(), v }
    }
    /// Sets any key by its path before the run, from a Rust value: `.set("sut.capacity", 3)`.
    /// Every segment must exist (a misspelt path panics, naming the keys there), except a
    /// top-level key the mode allows.
    ///
    /// # Panics
    ///
    /// When the value does not serialise, or the path is misspelt or names a key the mode does
    /// not allow.
    #[track_caller]
    pub fn set(mut self, path: &str, value: impl Serialize) -> Self {
        let v = serde_yaml_ng::to_value(value).unwrap_or_else(|e| panic!("set {path}: {e}"));
        let segs = parse_path(path).unwrap_or_else(|e| panic!("set: {e}"));
        let keys = self.steps.keys();
        let Seg::Key(top) = &segs[0] else { panic!("set {path}: a path starts with a key") };
        if top == "world" {
            self.set_world(path, &segs, v);
            return self;
        }
        if !self.doc.contains_key(top.as_str()) {
            assert!(keys.contains(&top.as_str()), "set {path}: `{top}` is not a key of this scenario; expected one of {}", keys.join(", "));
            assert!(segs.len() == 1, "set {path}: the scenario has no `{top}:` to set inside");
            self.doc.insert(Y::from(top.as_str()), v);
            return self;
        }
        let mut cur: &mut Y = self.doc.get_mut(top.as_str()).expect("invariant: the assert above found `top` in the document");
        for (i, s) in segs.iter().enumerate().skip(1) {
            let here = render_path(&segs[..i]);
            cur = match (cur, s) {
                (Y::Mapping(m), Seg::Key(k)) => {
                    let have: Vec<_> = m.keys().map(yaml_text).collect();
                    m.get_mut(k.as_str()).unwrap_or_else(|| panic!("set {path}: `{here}` has no `{k}`; it has: {}", have.join(", ")))
                }
                (Y::Sequence(sq), Seg::Index(n)) => {
                    let len = sq.len();
                    sq.get_mut(*n).unwrap_or_else(|| panic!("set {path}: `{here}` has {len} items"))
                }
                (other, _) => panic!("set {path}: `{here}` is {}, not a map or list", yaml_text(other)),
            };
        }
        *cur = v;
        self
    }
    /// `.set` of a key under `world:`: it takes effect, as if the scenario had declared it, so it
    /// must come before the world is built (`s.world()`, or the run). The world's load checks run
    /// again and its clock is derived again. A variable under `world.env` may be new: the path
    /// creates `world:` and `env:` as needed, and a number or a boolean becomes its text.
    #[track_caller]
    pub(super) fn set_world(&mut self, path: &str, segs: &[Seg], mut v: Y) {
        assert!(
            self.world.get().is_none(),
            "set {path}: the scenario's world is already built (by `s.world()` or the run), so a `world.*` key set now would never reach it; set it before `s.world()`"
        );
        // A key that may be new: a variable under `world.env`, and the keys of a scheduled
        // run (`world.threads.seed`, the failure report's "keep" line).
        let new_key = match segs {
            [_, Seg::Key(part), Seg::Key(name)] if part == "env" || super::scheduled::settable(part, name) => Some((part.clone(), name.clone())),
            _ => None,
        };
        if let Some((part, name)) = new_key {
            if part == "env"
                && let Y::Number(_) | Y::Bool(_) = v
            {
                v = Y::String(yaml_text(&v));
            }
            let w = self.doc.entry(Y::from("world")).or_insert_with(|| Y::Mapping(Mapping::new()));
            let Y::Mapping(w) = w else { panic!("set {path}: `world` is {}, not a map", yaml_text(w)) };
            let inner = w.entry(Y::from(part.as_str())).or_insert_with(|| Y::Mapping(Mapping::new()));
            let Y::Mapping(inner) = inner else {
                panic!("set {path}: `world.{part}` is {}, not a map", yaml_text(inner))
            };
            inner.insert(Y::from(name.as_str()), v);
        } else {
            assert!(
                self.doc.contains_key("world"),
                "set {path}: the scenario has no `world:` to set inside (only a variable under `world.env` may be new)"
            );
            let mut cur: &mut Y = self.doc.get_mut("world").expect("invariant: the assert above found `world:` in the document");
            for (i, s) in segs.iter().enumerate().skip(1) {
                let here = render_path(&segs[..i]);
                cur = match (cur, s) {
                    (Y::Mapping(m), Seg::Key(k)) => {
                        let have: Vec<_> = m.keys().map(yaml_text).collect();
                        m.get_mut(k.as_str()).unwrap_or_else(|| panic!("set {path}: `{here}` has no `{k}`; it has: {}", have.join(", ")))
                    }
                    (Y::Sequence(sq), Seg::Index(n)) => {
                        let len = sq.len();
                        sq.get_mut(*n).unwrap_or_else(|| panic!("set {path}: `{here}` has {len} items"))
                    }
                    (other, _) => panic!("set {path}: `{here}` is {}, not a map or list", yaml_text(other)),
                };
            }
            *cur = v;
        }
        let clock = check_world(&self.doc).and_then(|()| world_clock(&self.doc)).and_then(|c| in_sim(c, self.steps));
        let clock = clock.unwrap_or_else(|e| panic!("set {path}: {e}"));
        self.clock_at = clock.as_ref().map(|c| c.wall_now_unobserved());
        self.clock = clock;
    }
    /// Hands the scenario to a sweep, which runs every world it builds to its end checks and
    /// checks its own report: the scenario is not "never run".
    pub(crate) fn consumed_by_sweep(&mut self) {
        self.armed = false;
    }
    /// Registers a type's custom matchers (its `Sut::MATCHERS`) and check every `$satisfies` name
    /// the document uses: an unknown one is a load error listing the registered ones.
    pub(super) fn register(mut self, ms: &[&'static dyn Matcher]) -> Result<Self, Error> {
        self.sh.matchers.borrow_mut().extend_from_slice(ms);
        let mut used = vec![];
        value::satisfies_names(&Y::Mapping(self.doc.clone()), &mut used);
        let have = self.sh.matchers.borrow().clone();
        match used.iter().find(|n| !have.iter().any(|m| matcher_name(*m) == n.as_str())) {
            Some(n) if self.steps == Steps::AsData && have.is_empty() => {
                // Mode 1: the type's own list is the one home (a composite's parts' are not merged).
                self.armed = false;
                let ty = type_name::<S>();
                let ty = short_name(ty);
                Err(Error::Operator(format!(
                    "$satisfies: no matcher named `{n}`, and `{ty}` registers none: name the matcher's type in `#[sut(matchers = [..])]` on `{ty}`, the scenario's type (a composite registers its own: its parts' are not merged)"
                )))
            }
            Some(n) => {
                self.armed = false; // a scenario that did not load is not "never run"
                Err(Error::Operator(value::unknown_matcher(n, &have)))
            }
            None => Ok(self),
        }
    }
    /// The seed this run uses: `seed:` (or one case of `seeds:`).
    #[must_use]
    pub fn seed(&self) -> Option<u64> {
        self.doc.get("seed").and_then(Y::as_u64)
    }
    pub(super) fn unchecked(&self) {
        let _ = self.world_end();
        let n = self.doc.get("steps").and_then(Y::as_sequence).map_or(0, Vec::len);
        let done = self.next.get();
        if done < n {
            self.fail(FailureKind::Unchecked, format!("{} of {n} steps were never performed (the next is steps[{done}])", n - done));
            self.next.set(n);
        }
        // An `as:` name on a step with no `out:` or `expect_error:` that neither the code
        // (`s.get`) nor a later `$ref` reads names nothing it checks.
        let st = self.doc.get("steps").and_then(Y::as_sequence).cloned().unwrap_or_default();
        let bound: Vec<(String, usize)> = st
            .iter()
            .enumerate()
            .filter(|(_, e)| e.get("out").is_none() && e.get("expect_error").is_none())
            .filter_map(|(i, e)| e.get("as").and_then(Y::as_str).map(|n| (n.to_owned(), i)))
            .collect();
        for (n, i) in &bound {
            let mut reads = vec![];
            for later in &st[i + 1..] {
                refs_in(later, &mut reads);
            }
            let by_ref = reads.iter().any(|r| matches!(parse_path(r).ok().and_then(|p| p.into_iter().next()), Some(Seg::Key(k)) if &k == n));
            if *i < done && !by_ref && !self.read_names.borrow().contains(n) {
                self.fail(
                    FailureKind::Unchecked,
                    format!(
                        "steps[{i}] `as: {n}` is never read: nothing calls `s.get(\"{n}\")` and no later `$ref` names it; to leave the output unchecked on purpose, write `out: {{ $anything: true }}`"
                    ),
                );
            }
        }
        self.read_names.borrow_mut().extend(bound.into_iter().map(|(n, _)| n));
        let declared: Vec<String> = self
            .doc
            .get("checks")
            .and_then(Y::as_mapping)
            .map(|m| m.keys().filter_map(Y::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let made = self.performed.borrow().clone();
        for d in declared.iter().filter(|d| !made.contains(d)) {
            self.fail(FailureKind::Unchecked, format!("checks.{d}: declared, but never made: call `s.check(\"{d}\", &value)`"));
        }
        self.performed.borrow_mut().extend(declared);
        // A `types:` input the test never built or read is test data that checks nothing.
        let inputs: Vec<String> = self
            .doc
            .get("types")
            .and_then(Y::as_mapping)
            .map(|m| m.keys().filter_map(Y::as_str).map(|k| format!("types.{k}")).collect())
            .unwrap_or_default();
        let unread: Vec<String> = inputs.iter().filter(|k| !self.read_names.borrow().contains(k)).cloned().collect();
        for k in &unread {
            let name = &k["types.".len()..];
            self.fail(
                FailureKind::Unchecked,
                format!("{k} was never read: build it with `s.build(\"{name}\")` or read it with `s.get(\"{name}\")`, or remove it"),
            );
        }
        self.read_names.borrow_mut().extend(unread);
    }
    pub(super) fn report(&self) {
        let f = mem::take(&mut *self.sh.failures.borrow_mut());
        if !f.is_empty() {
            fail_test(self.at, self.with_world(render(&self.source, &f)));
        }
    }
}

impl<S> Scenario<S> {
    /// How far the test has gone: the checks made on this thread, the world's journal lines and
    /// the steps taken. Nothing moves it between `s.world()` and the end of that statement.
    pub(super) fn progress(&self) -> (u64, usize, usize) {
        let lines = self.world.get().map_or(0, |w| w.excerpt(0).1);
        (checks_made(), lines, self.next.get())
    }
    /// Moves this scenario of steps in code into a parked one, whose drop is its end; `self` is
    /// left disarmed, its world handed over.
    fn park(&mut self) -> impl FnOnce() + 'static {
        let parked = Scenario::<CodeSteps> {
            source: mem::take(&mut self.source),
            at: self.at,
            doc: mem::take(&mut self.doc),
            next: Cell::new(self.next.get()),
            sh: mem::take(&mut self.sh),
            finished: Cell::new(self.finished.get()),
            performed: RefCell::new(self.performed.take()),
            armed: true,
            steps: self.steps,
            awaited: self.awaited,
            hands_over: self.hands_over,
            made_at: self.made_at,
            load_error: self.load_error.take(),
            clock: self.clock.take(),
            world: mem::take(&mut self.world),
            world_at: Cell::new(None),
            sim: self.sim.take(),
            clock_at: self.clock_at,
            start: None,
            read_names: RefCell::new(self.read_names.take()),
            against: mem::take(&mut self.against),
            parked: true,
            _s: PhantomData,
        };
        self.armed = false;
        move || drop(parked)
    }
}

impl<S> Drop for Scenario<S> {
    fn drop(&mut self) {
        // The test panicked: the differences this scenario recorded (`s.check`, `s.expect`)
        // would be lost with it, so they go to stderr now, as a free chain's do.
        if self.armed && self.steps == Steps::InCode && thread::panicking() {
            let f = mem::take(&mut *self.sh.failures.borrow_mut());
            if !f.is_empty() {
                // Already unwinding: a report stderr cannot take has nowhere else to go.
                let _ = io::stderr().write_all(format!("{}\n", self.with_world(render(&self.source, &f))).as_bytes());
            }
            return;
        }
        if !self.armed || thread::panicking() || skipped() {
            return;
        }
        if self.steps == Steps::InCode {
            if !self.parked
                && let Some(w) = self.world.get()
                && w.handles() > 1
                && self.world_at.get() == Some(self.progress())
            {
                // The scenario drops at the end of the statement that made its world, which the
                // test still holds (`Scenario::from_yaml(..).world()`): its checks run when the
                // world's last handle drops on this thread, after every use of it.
                let handle = w.clone();
                handle.park_end(Box::new(self.park()));
                return;
            }
            if !self.finished.get() {
                self.unchecked();
                if self.doc.contains_key("expect") {
                    self.fail(FailureKind::Unchecked, "`expect:` was never compared: call `s.finish(&value)`".into());
                }
            }
            // A scenario of test data alone (`types:`, no steps or checks of its own) is a
            // silent pass when nothing was checked after it loaded.
            if !["steps", "checks", "expect", "expect_declined", "expect_sites"].iter().any(|k| self.doc.contains_key(*k)) && checks_made() == self.made_at && self.sh.failures.borrow().is_empty() {
                let held: Vec<String> = self.doc.keys().filter_map(Y::as_str).map(|k| format!("`{k}:`")).collect();
                let held = if held.is_empty() { "nothing".to_owned() } else { held.join(", ") };
                self.fail(
                    FailureKind::Unchecked,
                    format!(
                        "this test checks nothing: the scenario holds no check of its own ({held}), and no cleantest check ran on this thread after it loaded; check what you built with `expect(..)` or `s.expect(..)` (a check written with `assert!` is not seen by cleantest)"
                    ),
                );
            }
            self.world_close();
            self.report();
        } else {
            let msg = if self.awaited {
                "the scenario's run was never awaited: its type has an `async fn` verb, so write `.run().await`"
            } else {
                "the scenario was loaded but never run: call `.run()` (a `return` or `?` before `.run()` drops it unrun, and the test's own `Err` is then not shown: run the scenario before the fallible call)"
            };
            fail_test(self.at, render(&self.source, &[(FailureKind::Unchecked, msg.into())]));
        }
    }
}
