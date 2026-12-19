//! Mode 1's doors (`T::scenario`) and the bookkeeping of a run's steps: flights, the step token, the script's waits.

use core::{
    cell::{Cell, RefCell},
    panic::Location,
    pin::Pin,
    sync::atomic::AtomicU64,
    task::Waker,
};
use std::{
    panic,
    path::Path,
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    task::Wake,
};

use cleantest_contract::{__private, Scripted, SimClock};
use serde_yaml_ng::{Mapping, Value as Y};
use worldports::{Clock, Timestamp};

use crate::{
    CodeSteps, FailureKind, Scenario,
    scenario::{Steps, load, split_entry},
    support::{inline, read},
    value::{Canon, parse_duration, show_duration},
};
/// The doors of a world typestate's production-world instance at a listed kind,
/// `AnyPipe::<Anon>::scenario(yaml)`: its scenario drives the test-world instance.
#[doc(hidden)]
pub trait TestWorldExt: __private::TestWorldOf + Sized {
    /// Loads an inline scenario, run in the test world.
    #[track_caller]
    fn scenario(yaml: &str) -> Scenario<Self::Sim> {
        deferred(inline(), yaml)
    }
    /// Loads a scenario file (relative to the package root), run in the test world.
    ///
    /// # Panics
    ///
    /// When the file cannot be read: the test fails naming the path.
    #[track_caller]
    fn scenario_file(path: impl AsRef<Path>) -> Scenario<Self::Sim> {
        let (src, text) = read(path.as_ref());
        deferred(src, &text)
    }
}
impl<T: __private::TestWorldOf> TestWorldExt for T {}

/// The doors of a type a scenario drives: `T::scenario(yaml)` and `T::scenario_file(path)`.
pub trait SutExt: Scripted + Sized {
    /// Loads an inline scenario for this type. A load error waits for the run, which fails with
    /// it.
    ///
    /// ```
    /// # use cleantest::prelude::*;
    /// #[derive(serde::Deserialize, Report)]
    /// struct Strikes { held: Vec<u32> }
    /// #[sut]
    /// impl Strikes {
    ///     #[verb]
    ///     fn add(&mut self, k: u32) { self.held.push(k) }
    /// }
    /// Strikes::scenario("{ sut: { held: [] }, steps: [ { add: 5000 } ], expect: { held: [5000] } }").run();
    /// ```
    #[track_caller]
    fn scenario(yaml: &str) -> Scenario<Self> {
        deferred(inline(), yaml)
    }
    /// Loads a scenario file (relative to the package root) for this type.
    ///
    /// # Panics
    ///
    /// When the file cannot be read: the test fails naming the path.
    #[track_caller]
    fn scenario_file(path: impl AsRef<Path>) -> Scenario<Self> {
        let (src, text) = read(path.as_ref());
        deferred(src, &text)
    }
}
impl<S: Scripted> SutExt for S {}

/// A mode-1 scenario whose load error, if any, waits for the run: `run()` fails with it, and
/// `try_run()` returns it as a `Failure` of kind `Load`, like every error found at the run's
/// start. One channel for every load error of a scenario of steps.
#[track_caller]
pub(super) fn deferred<S: Scripted>(src: String, text: &str) -> Scenario<S> {
    let at = Location::caller();
    load(src.clone(), text, Steps::AsData).and_then(|s| s.register(S::MATCHERS)).unwrap_or_else(|e| {
        let mut s = load(src, "{}", Steps::AsData).expect("invariant: the empty document `{}` always loads");
        s.load_error = Some(e);
        s.at = at;
        s
    })
}

/// How one step ended: its refusal or success, its output, its emitted items and labels; or the
/// SUT was held by a step in flight.
pub(super) enum StepEnd {
    Done(Result<(), Canon>, Option<Canon>, Vec<Canon>, Vec<&'static str>),
    Held,
}

/// A step's waker: marks the step woken, and wakes the run itself.
pub(super) struct StepWake {
    pub(super) woken: AtomicBool,
    pub(super) outer: Mutex<Option<Waker>>,
}
impl Wake for StepWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::Release);
        if let Some(w) = self.outer.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
            w.wake_by_ref();
        }
    }
}

/// A step in flight: started, waiting on the clock, driven by later `clock.advance:` steps, and
/// completed whenever it is woken, by the clock or off it.
pub(super) struct Flight<'c> {
    /// What a sleep registered while this step is polled is tagged with (`SimClock::in_step`).
    pub(super) token: u64,
    pub(super) index: usize,
    pub(super) verb: String,
    pub(super) map: Mapping,
    pub(super) fut: Pin<Box<dyn Future<Output = StepEnd> + 'c>>,
    pub(super) wake: Arc<StepWake>,
    pub(super) waker: Waker,
}

/// The next step token: a sleep registered inside a step's poll carries its step's token.
pub(super) static NEXT_STEP: AtomicU64 = AtomicU64::new(1);

/// The script's position and what is in flight, shared with the hook that drives it from inside
/// a sync step that waits on the clock.
pub(super) struct Script {
    pub(super) steps: Vec<Y>,
    pub(super) cursor: Cell<usize>,
    /// Failures found while a sync step is in flight; the run takes them after the step.
    pub(super) fails: RefCell<Vec<(FailureKind, String)>>,
    pub(super) clock: Option<SimClock>,
    /// The runner made the clock (the scenario's world declares none): a wait note says how to move it.
    pub(super) made_clock: bool,
    /// An advance begun and not finished: where it goes.
    pub(super) advancing_to: Cell<Option<Timestamp>>,
    /// The sync step in flight (it holds the SUT): index, verb, `as:` name.
    pub(super) held: RefCell<Option<(usize, String, Option<String>)>>,
    /// The `as:` names of steps that went in flight and have completed.
    pub(super) completed: RefCell<Vec<String>>,
    /// The `as:` names of steps in flight now.
    pub(super) flying: RefCell<Vec<(String, usize)>>,
    /// (step, `await:`): the step's `out:`/`expect_error:` was written on that `await:`.
    pub(super) await_at: Vec<(usize, usize)>,
    /// The `as:` names a `$ref` reads: a value only an `await:` names is unchecked.
    pub(super) value_reads: Vec<String>,
}

impl Script {
    pub(super) fn fail(&self, kind: FailureKind, msg: String) {
        self.fails.borrow_mut().push((kind, msg));
    }
    pub(super) fn now(&self) -> String {
        self.clock.as_ref().map(|c| Clock::now(c).to_string()).unwrap_or_default()
    }
    /// Where the step named by `await: name` is: completed (at once, or after going in
    /// flight), in flight now (its index), or neither (refused before it ran).
    pub(super) fn await_state(&self, i: usize, arg: &Y) -> Awaited {
        let Some(n) = arg.as_str() else {
            self.fail(FailureKind::Load, format!("steps[{i}] `await:` takes the `as:` name of an earlier step"));
            return Awaited::Done;
        };
        if self.completed.borrow().iter().any(|c| c == n) {
            return Awaited::Done;
        }
        if let Some((_, j)) = self.flying.borrow().iter().find(|(f, _)| f == n) {
            return Awaited::Flying(*j);
        }
        self.fail(FailureKind::Mismatch, format!("at steps[{i}] `await: {n}`: the step named `{n}` has not completed"));
        Awaited::Done
    }
    /// A sync step that waits on the frozen clock (the scenario's world declares none), with
    /// nothing left in the script to wait for it: nothing can move that clock, so the wait is
    /// certain to last until the runner's timeout, and it is refused at once.
    pub(super) fn frozen_wait(&self, i: usize, verb: &str, what: &str) {
        if self.made_clock {
            self.fail(
                FailureKind::Mismatch,
                format!(
                    "at steps[{i}] `{verb}`: the step waits on the clock (it {what}), and the scenario's world declares no clock, so its clock stays at 0 and nothing moves it: the wait could never end, so it is refused (to move it, write `world: {{ clock: {{ at: 0 }} }}` and a `clock.advance:` step before this point)"
                ),
            );
            panic::resume_unwind(Box::new(InFlightAtEnd));
        }
    }
    /// What a wait for a step in flight prints when it starts, on stderr: a test that waits for
    /// ever shows it in the runner's timeout output. It states what is waited for, never a
    /// verdict.
    #[expect(clippy::print_stderr, reason = "the runner reports on the test's stderr, where libtest reports")]
    pub(super) fn wait_note(&self, what: &str) {
        let (now, pending) = self.clock.as_ref().map_or_else(Default::default, |c| {
            (Clock::now(c).to_string(), c.pending().iter().map(ToString::to_string).collect::<Vec<_>>().join(", "))
        });
        let pending = if pending.is_empty() {
            "no deadline is pending".to_owned()
        } else {
            format!("deadlines pending at {pending}")
        };
        let hint = if self.made_clock {
            "; the scenario's world declares no clock, so the sut's clock stays at 0 and no step moves it (to move it, write `world: { clock: { at: 0 } }` and a `clock.advance:` step before this point)"
        } else {
            ""
        };
        eprintln!("cleantest: {what} (the clock is at {now}, {pending}); a wait nothing ends lasts until the test runner's timeout{hint}");
    }
}

/// Where an `await:`'s step is.
pub(super) enum Awaited {
    Done,
    Flying(usize),
}

impl Script {
    /// The step in flight that holds the sut, as a report names it: its index and verb.
    pub(super) fn holder(&self) -> String {
        self.flying
            .borrow()
            .first()
            .map(|(_, j)| format!("steps[{j}] `{}`", self.steps.get(*j).map(|e| split_entry(e).1).unwrap_or_default()))
            .unwrap_or_default()
    }
}

/// The hook a sync step runs when it waits on the scenario's clock: the step is in flight, and
/// the script goes on from here, while the step holds the SUT: `clock.advance:` steps drive
/// the clock until the step's own deadline fires (then the step resumes), `await:` checks, and
/// any step that needs the SUT fails, naming the step that holds it.
pub(super) fn sync_hook(sc: &Rc<Script>, what: &str, fired: &AtomicBool) {
    let clock = sc.clock.clone().expect("invariant: a hook is set only on the scenario's clock");
    let (i, verb, name) = sc.held.borrow().clone().expect("invariant: the hook fires only while a sync step holds the SUT");
    if let Some(n) = &name
        && !sc.flying.borrow().iter().any(|(f, _)| f == n)
    {
        sc.flying.borrow_mut().push((n.clone(), i));
    }
    // A step in flight with no `as:` is named in reports by its index and verb; `as:` is
    // needed only to `await:` it or read its output with `$ref`.
    if name.is_none() && !sc.flying.borrow().iter().any(|(_, j)| *j == i) {
        sc.flying.borrow_mut().push((String::new(), i));
    }
    loop {
        if let Some(to) = sc.advancing_to.get() {
            while clock.fire_next(to) {
                if fired.load(Ordering::Acquire) {
                    return; // the step's own deadline: back to the step, the advance goes on after it
                }
            }
            clock.end_advance(to);
            sc.advancing_to.set(None);
        }
        let j = sc.cursor.get();
        let Some(e) = sc.steps.get(j) else {
            // The end of the script waits for the step, as for every step in flight.
            sc.frozen_wait(i, &verb, what);
            sc.wait_note(&format!("the scenario's end waits for steps[{i}] `{verb}`, in flight (it {what})"));
            clock.wait_fired(fired);
            return;
        };
        sc.cursor.set(j + 1);
        let (_, sname, arg) = split_entry(e);
        match sname.as_str() {
            CLOCK_ADVANCE => match arg.as_str().map(parse_duration) {
                Some(Ok(d)) => match clock.now_unobserved().checked_add(d) {
                    Some(to) => {
                        clock.begin_advance();
                        sc.advancing_to.set(Some(to));
                    }
                    None => sc.fail(
                        FailureKind::Load,
                        format!(
                            "at steps[{j}] `{CLOCK_ADVANCE}`: {} from {} is past the last time a `Timestamp` holds",
                            show_duration(d),
                            clock.now_unobserved()
                        ),
                    ),
                },
                _ => sc.fail(FailureKind::Load, format!("at steps[{j}] `{CLOCK_ADVANCE}`: takes a duration (`250ms`)")),
            },
            "await" => {
                if let Awaited::Flying(_) = sc.await_state(j, &arg) {
                    // The `await:` names this step: it blocks until the step completes.
                    sc.frozen_wait(i, &verb, what);
                    sc.wait_note(&format!("steps[{j}] `await:` waits for steps[{i}] `{verb}`, in flight (it {what})"));
                    clock.wait_fired(fired);
                    return;
                }
            }
            _ => sc.fail(
                FailureKind::Mismatch,
                format!(
                    "at steps[{j}] `{sname}`: it needs the sut, which steps[{i}] `{verb}` holds while it waits on the clock (in flight); a verb that runs beside other steps is an `async fn(&self)`"
                ),
            ),
        }
    }
}

/// The unwind that ends a sync step refused under `run_in` (it would block the `Sim`'s thread).
pub(super) struct InFlightAtEnd;

/// The built-in step that moves the scenario's clock.
pub(super) const CLOCK_ADVANCE: &str = "clock.advance";

/// What `#[each_file]` loads a file as: a [`Scripted`] type's scenario (mode 1), or a scenario
/// whose steps the test performs in code (`Scenario`, mode 2). Its bound carries `Scripted`'s
/// message, so a parameter type that is not scripted is an error naming the fix.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be driven by a scenario",
    note = "put `#[sut]` (from `cleantest_contract`) on `{Self}`'s impl block, or implement `Sut`: `type Step`, `type Refusal` and `fn apply`",
    note = "a type generic over its world (`W: World`) is scripted in a test's world only: where the type is written in full, name `T<SimWorld>` (`Scenario<Desk<SimWorld>>`, a composite's field `Desk<SimWorld>`); `Desk::scenario(..)` infers it"
)]
pub trait Loads: Sized {
    /// Loads the scenario file at `path` as this type's scenario.
    #[doc(hidden)]
    fn load_file(path: &Path) -> Scenario<Self>;
}
impl<S: Scripted> Loads for S {
    #[track_caller]
    fn load_file(path: &Path) -> Scenario<Self> {
        S::scenario_file(path)
    }
}
impl Loads for CodeSteps {
    #[track_caller]
    fn load_file(path: &Path) -> Scenario<Self> {
        Scenario::from_file(path)
    }
}

impl<S> Scenario<S> {
    /// Loads the scenario file at `path` for `#[each_file]`, through the parameter's type.
    ///
    /// The expansion names no crate. The doors are `T::scenario_file` (mode 1) and `Scenario::from_file` (mode 2). The bound
    /// is on the function, so a type that cannot be scripted is `Loads`'s message (E0277).
    #[doc(hidden)]
    #[track_caller]
    pub fn __each_file(path: &str) -> Self
    where
        S: Loads,
    {
        S::load_file(Path::new(path))
    }
}
