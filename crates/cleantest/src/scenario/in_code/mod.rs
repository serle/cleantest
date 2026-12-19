//! Mode 2: a scenario whose steps the test performs in code (`Scenario::from_yaml`, `s.step`, `s.check`).

mod call;

use core::{cell::Cell, future::poll_fn, panic::Location, pin::pin, task::Poll, time::Duration};
use std::{collections::VecDeque, path::Path, rc::Rc, sync::atomic::Ordering};

#[cfg(feature = "zerocopy")]
use cleantest_contract::PodFields;
use cleantest_contract::{Report, Scripted, SimClock};
use serde::de::DeserializeOwned;
use serde_yaml_ng::{Mapping, Value as Y};
use worldports::Timestamp;
#[cfg(feature = "zerocopy")]
use zerocopy::{Immutable, KnownLayout, TryFromBytes};

use self::call::{AsyncCall, Call};

use crate::{
    CodeSteps, FailureKind, Scenario, Sim,
    failure::{fail_test, render},
    scenario::{Steps, load, load::resolve_refs, script::CLOCK_ADVANCE, split_entry},
    support::{de, de_strict, inline, read},
    value,
    value::{Canon, of, parse_duration, yaml_text},
};

impl Scenario<CodeSteps> {
    /// Loads an inline scenario whose steps the test performs in code. A malformed one fails here.
    ///
    /// ```
    /// use cleantest::prelude::*;
    ///
    /// let s = Scenario::from_yaml(
    ///     r"
    ///     steps: [ { add: 5000, out: 1 }, { add: 5050, out: 2 } ]
    ///     checks: { total: 2 }
    ///     expect: [5000, 5050]
    ///     ",
    /// );
    /// let mut strikes = vec![];
    /// s.step("add", |k: u32| { strikes.push(k); strikes.len() });
    /// s.step("add", |k: u32| { strikes.push(k); strikes.len() });
    /// s.check("total", &strikes.len());
    /// s.finish(&strikes);
    /// ```
    ///
    /// # Panics
    ///
    /// When the scenario does not load (malformed YAML, an unknown key): the test fails with the
    /// load report.
    #[track_caller]
    pub fn from_yaml(yaml: &str) -> Self {
        let src = inline();
        let at = Location::caller();
        load(src.clone(), yaml, Steps::InCode).unwrap_or_else(|e| fail_test(at, render(&src, &[(FailureKind::Load, e.to_string())])))
    }
    /// Loads a scenario file (relative to the package root) whose steps the test performs in code.
    ///
    /// # Panics
    ///
    /// When the file cannot be read or the scenario does not load: the test fails with the load
    /// report.
    #[track_caller]
    pub fn from_file(path: impl AsRef<Path>) -> Self {
        let (src, text) = read(path.as_ref());
        let at = Location::caller();
        load(src.clone(), &text, Steps::InCode).unwrap_or_else(|e| fail_test(at, render(&src, &[(FailureKind::Load, e.to_string())])))
    }
    /// Uses `T`'s custom matchers (its `Sut::MATCHERS`) in this scenario's `$satisfies:`; an
    /// unknown name in the document fails here, listing the registered ones. Mode 1 registers
    /// its own type's without asking.
    ///
    /// # Panics
    ///
    /// When the document names a matcher `T` does not register: the test fails with the load
    /// report.
    #[track_caller]
    #[must_use = "it returns the scenario"]
    pub fn matchers_of<T: Scripted>(self) -> Self {
        let src = self.source.clone();
        let at = Location::caller();
        self.register(T::MATCHERS).unwrap_or_else(|e| fail_test(at, render(&src, &[(FailureKind::Load, e.to_string())])))
    }
    pub(super) fn types(&self, name: &str) -> Y {
        self.live();
        let t = self.doc.get("types").and_then(|t| t.get(name)).cloned();
        self.read_names.borrow_mut().push(format!("types.{name}"));
        t.unwrap_or_else(|| panic!("{}: no `types.{name}`", self.source))
    }
    /// Builds the named input of `types:` through `T`'s own `Deserialize`.
    ///
    /// # Panics
    ///
    /// When `types:` has no such input or `T` refuses it.
    #[track_caller]
    pub fn build<T: DeserializeOwned>(&self, name: &str) -> T {
        de_strict(self.types(name), &format!("types.{name}")).unwrap_or_else(|e| panic!("{}: {e}", self.source))
    }
    /// Returns the message with which `T`'s `Deserialize` refuses the named input of `types:`.
    ///
    /// # Panics
    ///
    /// When `types:` has no such input or the input builds.
    #[track_caller]
    pub fn build_error<T: DeserializeOwned>(&self, name: &str) -> String {
        match de::<T>(self.types(name)) {
            Ok(_) => panic!("{}: types.{name} built, but the test expects it refused", self.source),
            Err(e) => e.to_string(),
        }
    }
    /// Builds the named input of `types:` field by field through `T`'s Pod layout.
    ///
    /// # Panics
    ///
    /// When `types:` has no such input, a value does not fit its field, or the bytes are not a
    /// valid `T`.
    #[cfg(feature = "zerocopy")]
    #[track_caller]
    pub fn build_pod<T: PodFields + TryFromBytes + KnownLayout + Immutable>(&self, name: &str) -> T {
        let mut buf = vec![0u8; size_of::<T>()];
        // A value that does not fit its field is a load error, never truncated.
        value::encode(&self.types(name), &T::POD_LAYOUT, &mut buf, name).unwrap_or_else(|e| panic!("{}", render(&self.source, &[(FailureKind::Load, e.to_string())])));
        T::try_read_from_bytes(&buf).unwrap_or_else(|_| panic!("{}: types.{name}: not a valid value", self.source))
    }
    /// Builds the starting value, `sut:`, through `T`'s own `Deserialize`.
    ///
    /// # Panics
    ///
    /// When the scenario has no `sut:`, or `T` refuses it.
    #[track_caller]
    pub fn sut<T: DeserializeOwned>(&self) -> T {
        self.live();
        let y = self.doc.get("sut").cloned().unwrap_or_else(|| panic!("{}: no `sut:`", self.source));
        de_strict(y, "sut").unwrap_or_else(|e| panic!("{}: {e}", self.source))
    }
    /// Makes the declared check `name` (`checks: { name: … }`) against `actual`. Every declared
    /// check must be made once: an unknown name fails, naming the declared ones; a second
    /// make of one name fails (a name is one point in the test); a check never made fails
    /// when the scenario ends.
    #[track_caller]
    pub fn check(&self, name: &str, actual: &(impl Report + ?Sized)) {
        self.live();
        let declared: Vec<String> = self
            .doc
            .get("checks")
            .and_then(Y::as_mapping)
            .map(|m| m.keys().filter_map(Y::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let Some(w) = self.doc.get("checks").and_then(|c| c.get(name)).cloned() else {
            self.fail(FailureKind::Load, format!("checks.{name}: not declared; the declared checks are: {}", declared.join(", ")));
            return;
        };
        if self.performed.borrow().iter().any(|p| p == name) {
            self.fail(
                FailureKind::Mismatch,
                format!("checks.{name}: made twice; a declared check is made once (declare another name for a second point)"),
            );
            return;
        }
        self.performed.borrow_mut().push(name.to_owned());
        self.diff("", &format!("checks.{name}"), &w, &of(actual), None);
    }
    #[track_caller]
    pub(super) fn entry(&self, verb: &str) -> (usize, Mapping, Y) {
        self.live();
        if verb != CLOCK_ADVANCE {
            self.advance_through();
        }
        let i = self.next.get();
        let steps = self.doc.get("steps").and_then(Y::as_sequence).cloned().unwrap_or_default();
        let Some(e) = steps.get(i) else {
            panic!("{}: `{verb}` performed, but `steps:` has only {} entries", self.source, steps.len())
        };
        let (map, name, arg) = split_entry(e);
        assert!(name == verb, "{}: steps[{i}] is `- {name}`, but the test performed `{verb}`", self.source);
        self.next.set(i + 1);
        let names = self.ctx_names();
        let arg = resolve_refs(&arg, &names, &[], None).unwrap_or_else(|e| panic!("{}: steps[{i}]: {e}", self.source));
        (i, map, arg)
    }
    /// Performs the `- clock.advance:` entries the test has reached: the scenario moves its own
    /// clock, as the runner does in mode 1, so the test performs only its verbs.
    #[track_caller]
    pub(super) fn advance_through(&self) {
        let steps = self.doc.get("steps").and_then(Y::as_sequence).cloned().unwrap_or_default();
        while let Some(e) = steps.get(self.next.get()) {
            let (_, name, arg) = split_entry(e);
            if name != CLOCK_ADVANCE {
                break;
            }
            let i = self.next.get();
            let d = arg
                .as_str()
                .ok_or_else(|| "a duration: a number and one unit (`250ms`)".to_owned())
                .and_then(|s| parse_duration(s).map_err(|e| e.to_string()))
                .unwrap_or_else(|e| panic!("{}: steps[{i}] `clock.advance`: {e}", self.source));
            self.next.set(i + 1);
            self.clock_ref().advance(d);
        }
    }
    /// A step's argument that does not fit the closure: a load error, in the report's form.
    #[track_caller]
    pub(super) fn misfit(&self, i: usize, verb: &str, e: &str) -> ! {
        panic!("{}", render(&self.source, &[(FailureKind::Load, format!("steps[{i}] `{verb}`: {e}"))]))
    }
    pub(super) fn bind(&self, map: &Mapping, v: Canon) {
        if let Some(n) = map.get("as").and_then(Y::as_str) {
            self.sh.names.borrow_mut().push((n.to_owned(), v));
        }
    }
    /// Runs `f`, the sync step `steps[i]`, as mode 1 runs it: when it blocks on the scenario's
    /// clock, the `clock.advance:` entries that follow it are performed from inside the wait
    /// (the step is in flight until its deadline fires), and the advance it resumed inside is
    /// finished when it returns. With no advance after it, the wait lasts until something else
    /// ends it, or the runner's timeout (a note on stderr says what it waits for). Then every
    /// `clock.advance:` that follows the step is performed, so a checkpoint after them reads
    /// the state after them.
    #[expect(clippy::print_stderr, reason = "the runner reports on the test's stderr, where libtest reports")]
    pub(super) fn in_flight<R>(&self, i: usize, verb: &str, f: impl FnOnce() -> R) -> R {
        let Some(clock) = self.clock.clone().filter(|_| self.sim.is_none() && Sim::current().is_none()) else {
            let r = f();
            self.advance_through();
            return r;
        };
        let steps = self.doc.get("steps").and_then(Y::as_sequence).cloned().unwrap_or_default();
        let mut advs: VecDeque<Duration> = VecDeque::new();
        for e in steps.iter().skip(i + 1) {
            let (_, name, arg) = split_entry(e);
            if name != CLOCK_ADVANCE {
                break;
            }
            match arg.as_str().map(parse_duration) {
                Some(Ok(d)) => advs.push_back(d),
                _ => break,
            }
        }
        let taken = Rc::new(Cell::new(0usize));
        let to: Rc<Cell<Option<Timestamp>>> = Rc::new(Cell::new(None));
        let (c, t, at, src, verb_s) = (clock.clone(), taken.clone(), to.clone(), self.source.clone(), verb.to_owned());
        clock.set_hook(Some(Box::new(move |what, fired| {
            loop {
                if let Some(limit) = at.get() {
                    while c.fire_next(limit) {
                        if fired.load(Ordering::Acquire) {
                            return; // the step's own deadline: back to the step
                        }
                    }
                    c.end_advance(limit);
                    at.set(None);
                }
                if fired.load(Ordering::Acquire) {
                    return;
                }
                let Some(d) = advs.pop_front() else {
                    eprintln!(
                        "cleantest: {src}: steps[{i}] `{verb_s}` waits on the scenario's clock (it {what}), and no `clock.advance:` follows it before the test's next entry; a wait nothing ends lasts until the test runner's timeout"
                    );
                    c.wait_fired(fired);
                    return;
                };
                t.set(t.get() + 1);
                let Some(limit) = c.now_unobserved().checked_add(d) else {
                    c.wait_fired(fired);
                    return;
                };
                c.begin_advance();
                at.set(Some(limit));
            }
        })));
        struct Unhook(SimClock);
        impl Drop for Unhook {
            fn drop(&mut self) {
                self.0.set_hook(None);
            }
        }
        let unhook = Unhook(clock.clone());
        let r = f();
        drop(unhook);
        // The step resumed inside an advance: finish it.
        if let Some(limit) = to.get() {
            while clock.fire_next(limit) {}
            clock.end_advance(limit);
        }
        self.next.set(self.next.get() + taken.get());
        self.advance_through();
        r
    }
    /// Performs the next step in code, checking that `verb` is its name.
    ///
    /// `f` takes the step's argument (none for a bare `- verb`). What `f` returns is the step's
    /// output, compared with its `out:` and named by its `as:`.
    ///
    /// # Panics
    ///
    /// When the step, check or entry does not match the scenario (the wrong verb, a step past
    /// `steps:`, a difference): the test fails with the report.
    #[track_caller]
    pub fn step<A, R: Report>(&self, verb: &str, f: impl StepFn<A, R>) -> R {
        let (i, map, arg) = self.entry(verb);
        let r = self.in_flight(i, verb, || f.call(arg)).unwrap_or_else(|e| self.misfit(i, verb, &e.to_string()));
        if map.contains_key("expect_error") {
            self.fail(FailureKind::NotRefused, format!("at steps[{i}] `{verb}`: expected a refusal; this verb cannot refuse (use `attempt`)"));
        }
        let v = of(&r);
        if let Some(w) = map.get("out") {
            self.diff(&format!("steps[{i}] `{verb}`"), &format!("steps[{i}].out"), w, &v, None);
        }
        self.bind(&map, v);
        r
    }
    /// Performs the next step in code with an async closure, as [`Scenario::step`] does.
    ///
    /// `s.step_async("place", async |o: Order| gw.place(o).await).await`: the closure runs,
    /// and is awaited, before the entry is checked; steps never interleave.
    ///
    /// # Panics
    ///
    /// When the step, check or entry does not match the scenario (the wrong verb, a step past
    /// `steps:`, a difference): the test fails with the report.
    pub async fn step_async<A, R: Report>(&self, verb: &str, f: impl AsyncStepFn<A, R>) -> R {
        let (i, map, arg) = self.entry(verb);
        let r = self.in_flight_async(i, verb, f.call(arg)).await.unwrap_or_else(|e| self.misfit(i, verb, &e.to_string()));
        if map.contains_key("expect_error") {
            self.fail(
                FailureKind::NotRefused,
                format!("at steps[{i}] `{verb}`: expected a refusal; this verb cannot refuse (use `attempt_async`)"),
            );
        }
        let v = of(&r);
        if let Some(w) = map.get("out") {
            self.diff(&format!("steps[{i}] `{verb}`"), &format!("steps[{i}].out"), w, &v, None);
        }
        self.bind(&map, v);
        r
    }
    /// Performs the next step, which may be refused, with an async closure, as [`Scenario::attempt`] does.
    ///
    /// # Panics
    ///
    /// When the step, check or entry does not match the scenario (the wrong verb, a step past
    /// `steps:`, a difference): the test fails with the report.
    pub async fn attempt_async<A, T: Report, E: Report>(&self, verb: &str, f: impl AsyncStepFn<A, Result<T, E>>) -> Option<T> {
        let (i, map, arg) = self.entry(verb);
        let r = self.in_flight_async(i, verb, f.call(arg)).await.unwrap_or_else(|e| self.misfit(i, verb, &e.to_string()));
        self.settle(i, verb, &map, r)
    }
    /// Performs the next step, for a verb that may be refused, as [`Scenario::step`] does.
    ///
    /// Returns `Some(v)` when it succeeded and `None` when it was refused as its
    /// `expect_error:` says.
    ///
    /// # Panics
    ///
    /// When the step, check or entry does not match the scenario (the wrong verb, a step past
    /// `steps:`, a difference, an unexpected refusal, or a success where `expect_error:` stands): the test fails with the report.
    #[track_caller]
    pub fn attempt<A, T: Report, E: Report>(&self, verb: &str, f: impl StepFn<A, Result<T, E>>) -> Option<T> {
        let (i, map, arg) = self.entry(verb);
        let r = self.in_flight(i, verb, || f.call(arg)).unwrap_or_else(|e| self.misfit(i, verb, &e.to_string()));
        self.settle(i, verb, &map, r)
    }
    pub(super) fn settle<T: Report, E: Report>(&self, i: usize, verb: &str, map: &Mapping, r: Result<T, E>) -> Option<T> {
        let at = format!("steps[{i}] `{verb}`");
        match (r, map.get("expect_error")) {
            (Ok(v), None) => {
                let got = of(&v);
                if let Some(w) = map.get("out") {
                    self.diff(&at, &format!("steps[{i}].out"), w, &got, None);
                }
                self.bind(map, got);
                Some(v)
            }
            (Ok(_), Some(w)) => {
                self.fail(FailureKind::NotRefused, format!("at {at}: expected refusal {}, got success", yaml_text(w)));
                None
            }
            (Err(e), Some(w)) => {
                self.diff(&at, &format!("steps[{i}].expect_error"), w, &of(&e), None);
                None
            }
            (Err(e), None) => {
                self.fail(
                    FailureKind::Refused,
                    format!("at {at}: refused with {}, and no `expect_error:` expected it", value::show_value(&of(&e))),
                );
                None
            }
        }
    }
    /// Compares `state` with the checkpoint (`- expect: …`) that is the next step entry.
    ///
    /// # Panics
    ///
    /// When the step, check or entry does not match the scenario (the wrong verb, a step past
    /// `steps:`, a difference): the test fails with the report.
    #[track_caller]
    pub fn checkpoint(&self, state: &(impl Report + ?Sized)) {
        let (i, _, w) = self.entry("expect");
        self.diff(&format!("steps[{i}] (checkpoint)"), &format!("steps[{i}].expect"), &w, &of(state), None);
        self.advance_through();
    }
    /// [`Self::in_flight`] for an async step: while its future is pending, the `clock.advance:`
    /// entries that follow it are performed one at a time, as mode 1 advances while a step is
    /// in flight; with none left, the future waits for its own waker.
    #[expect(clippy::print_stderr, reason = "the runner reports on the test's stderr, where libtest reports")]
    pub(super) async fn in_flight_async<F: Future>(&self, i: usize, verb: &str, fut: F) -> F::Output {
        let clock = self.clock.clone().filter(|_| self.sim.is_none() && Sim::current().is_none());
        let mut fut = pin!(fut);
        let mut noted = false;
        let out = poll_fn(|cx| {
            loop {
                if let Poll::Ready(r) = fut.as_mut().poll(cx) {
                    return Poll::Ready(r);
                }
                let Some(c) = &clock else { return Poll::Pending };
                let steps = self.doc.get("steps").and_then(Y::as_sequence);
                let next = steps.and_then(|s| s.get(self.next.get())).map(split_entry);
                match next {
                    Some((_, name, arg)) if name == CLOCK_ADVANCE => {
                        let Some(Ok(d)) = arg.as_str().map(parse_duration) else { return Poll::Pending };
                        self.next.set(self.next.get() + 1);
                        c.advance(d);
                    }
                    _ => {
                        if !noted {
                            noted = true;
                            eprintln!(
                                "cleantest: {}: steps[{i}] `{verb}` waits, and no `clock.advance:` follows it before the test's next entry; a wait nothing ends lasts until the test runner's timeout",
                                self.source
                            );
                        }
                        return Poll::Pending;
                    }
                }
            }
        })
        .await;
        self.advance_through();
        out
    }
    /// Compares the final value with `expect:`, and ends the scenario: every step performed and
    /// every declared check made. Reports every difference collected so far, `s.expect` ones
    /// included.
    ///
    /// # Panics
    ///
    /// When the step, check or entry does not match the scenario (the wrong verb, a step past
    /// `steps:`, a difference): the test fails with the report.
    #[track_caller]
    pub fn finish(&self, outcome: &(impl Report + ?Sized)) {
        self.live();
        self.advance_through();
        match self.doc.get("expect").cloned() {
            Some(w) => self.diff("", "expect", &w, &of(outcome), None),
            None => self.fail(
                FailureKind::Load,
                "finish(..): the scenario has no `expect:` to compare with; end it without `finish` (its checks report at the end of the test)".into(),
            ),
        }
        self.finished.set(true);
        self.unchecked();
        self.world_close();
        self.report();
    }
}

/// A closure a step calls: `|| …` for a bare `- verb`, `|arg| …` for `- verb: arg`.
/// Implemented for those two closure shapes only (sealed); nothing to implement.
#[diagnostic::on_unimplemented(
    message = "a step closure takes no argument or one",
    note = "a verb of several arguments takes one: a struct deriving `Deserialize` (`- roll: {{ from: 5000, to: 5050 }}`) or a tuple written as a list (`- roll: [5000, 5050]`)"
)]
pub trait StepFn<A, R>: Call<A, R> {}
impl<F: FnOnce() -> R, R> StepFn<(), R> for F {}
impl<F: FnOnce(A) -> R, A: DeserializeOwned, R> StepFn<(A,), R> for F {}

/// An async closure a step calls: `async || …` or `async |arg| …`. Sealed; nothing to implement.
pub trait AsyncStepFn<A, R>: AsyncCall<A, R> {}
impl<F: AsyncFnOnce() -> R, R> AsyncStepFn<(), R> for F {}
impl<F: AsyncFnOnce(A) -> R, A: DeserializeOwned, R> AsyncStepFn<(A,), R> for F {}
