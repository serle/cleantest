//! `.against`: one scenario, several SUTs. The same steps run against the SUT and each model,
//! which must agree after every step on the refusal, the output (`out:`) and the state; no
//! expectation is needed.
//!
//! A model is any [`Scripted`] type over the SUT's own step type, built from the same `sut:`
//! (and, for a world model, in a world of its own from the same `world:`). The runner asks a
//! model for each step's outcome before the SUT performs it, and compares the two when the
//! SUT's step settles.

use core::{
    cell::{Cell, RefCell},
    marker::PhantomData,
    task::{Context, Poll, Waker},
    time::Duration,
};

use cleantest_contract::{
    __private,
    __private::{RunnerWorld, WorldDecl},
    Emission, Emit, Scripted, SimClock, SimWorld,
};
use serde_yaml_ng::{Mapping, Value as Y};

use crate::{
    error::Error,
    scenario::{step_of, world_clock},
    support::{short_type, sut_strict, test_or_thread},
    value::{Canon, of, show_value},
    world::world_decl,
};

/// A model named by `.against::<M>()`: how to build it from a scenario's document.
#[derive(Clone, Copy)]
pub(crate) struct Model {
    pub(crate) name: &'static str,
    build: fn(&Mapping) -> Result<Box<dyn Side>, Error>,
}

impl Model {
    /// The model `M` of a scenario of `S`: its steps are read as `S` reads them (one step type).
    pub(crate) fn of<S: Scripted, M: Scripted<Step = S::Step>>() -> Self {
        Self {
            name: short_type::<M>(),
            build: build::<S, M>,
        }
    }
    /// Builds the model from the scenario's document.
    pub(crate) fn build(&self, doc: &Mapping) -> Result<Box<dyn Side>, Error> {
        (self.build)(doc).map_err(|e| Error::Model(format!("`.against::<{}>()`: the model is built from the same `sut:` as the SUT, and {e}", self.name)))
    }
}

/// One step's outcome on one side: its refusal, and its output (a returned value, or the list of
/// emitted items).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Said {
    pub(crate) refusal: Option<Canon>,
    pub(crate) out: Option<Canon>,
}

/// A model, built and running: type-erased over its own type, its steps read as the SUT's.
pub(crate) trait Side {
    /// Performs one step, read from its verb and argument.
    fn step(&mut self, verb: &str, arg: Y) -> Result<Said, Error>;
    /// Moves the model's own clock (a world model's), as `clock.advance:` moves the SUT's.
    fn advance(&mut self, d: Duration);
    /// The model's report now.
    fn state(&self) -> Canon;
}

/// A built model `M` of a scenario of `S`, and the world it was built in, if it is a world model.
struct Live<S, M> {
    m: Option<M>,
    world: Option<SimWorld>,
    _s: PhantomData<fn() -> S>,
}

impl<S, M> Drop for Live<S, M> {
    fn drop(&mut self) {
        // The model goes before its world ends, as a SUT does.
        drop(self.m.take());
        if let Some(w) = self.world.take() {
            w.finalise(false);
        }
    }
}

fn build<S: Scripted, M: Scripted<Step = S::Step>>(doc: &Mapping) -> Result<Box<dyn Side>, Error> {
    let mut y = doc.get("sut").cloned().unwrap_or(Y::Mapping(Mapping::new()));
    if let (Some(key), Some(seed), Y::Mapping(m)) = (M::SEED, doc.get("seed").cloned(), &mut y) {
        m.insert(Y::from(key), seed);
    }
    if let Y::Mapping(m) = &mut y {
        for p in M::parts() {
            if !m.contains_key(*p) {
                m.insert(Y::from(*p), Y::Mapping(Mapping::new()));
            }
        }
    }
    let (m, world) = if M::__in_world() {
        // One world per side, from the same declaration: two SUTs writing one file would each
        // see the other's effects and disagree for that reason alone.
        let decl = match doc.get("world").and_then(Y::as_mapping) {
            Some(w) => world_decl(w)?,
            None => WorldDecl::default(),
        };
        let clock = world_clock(doc)?.unwrap_or_else(SimClock::frozen);
        let w = SimWorld::build(decl, clock, __private::test_id(&test_or_thread(), Some(&format!("model {}", short_type::<M>()))))?;
        w.mark_scenario();
        let (built, refused) = w.building(|| sut_strict::<M>(y, "sut"));
        if let Some(r) = refused {
            w.finalise(false);
            return Err(Error::Model(format!("its `in_world` refused with {}", show_value(&of(&*r)))));
        }
        (built?, Some(w))
    } else {
        (sut_strict::<M>(y, "sut")?, None)
    };
    Ok(Box::new(Live::<S, M> { m: Some(m), world, _s: PhantomData }))
}

impl<S: Scripted, M: Scripted<Step = S::Step>> Side for Live<S, M> {
    fn step(&mut self, verb: &str, arg: Y) -> Result<Said, Error> {
        let step: S::Step = step_of::<S>(verb, arg)?;
        let m = self.m.as_mut().expect("invariant: a live model until it drops");
        let mut output: Option<Canon> = None;
        let mut items: Vec<Canon> = Vec::new();
        let r = {
            let mut sink = |em: Emission<'_>| match em {
                Emission::Output(v) => output = Some(of(v)),
                Emission::Item(v) => items.push(of(v)),
                _ => {}
            };
            let mut emit = Emit::new(&mut sink);
            // A model answers at once: it is a simple, obviously correct implementation, so its
            // steps never wait (an `async fn` verb of a model is polled once).
            let mut fut = m.perform_async(&step, &mut emit);
            match fut.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
                Poll::Ready(r) => r.map_err(|e| of(&e)),
                Poll::Pending => return Err(Error::Model("the model's step waited; a model's steps complete at once".into())),
            }
        };
        if output.is_none() && !items.is_empty() {
            output = Some(Canon::List(items));
        }
        Ok(Said { refusal: r.err(), out: output })
    }
    fn advance(&mut self, d: Duration) {
        if let Some(w) = &self.world {
            w.sim_clock().advance(d);
        }
    }
    fn state(&self) -> Canon {
        self.m.as_ref().map_or(Canon::Null, of)
    }
}

/// The models of one run, and what each said at each step, until the SUT's step settles.
#[derive(Default)]
pub(crate) struct Sides {
    sut: &'static str,
    sides: Vec<Running>,
    /// By step index: each model's outcome, or why it could not perform the step.
    said: RefCell<Vec<(usize, Outcomes)>>,
}

/// One model of a run: its name, the model, and whether it disagreed already (each model's first
/// disagreement alone is reported: what follows from it is not news).
type Running = (&'static str, RefCell<Box<dyn Side>>, Cell<bool>);

/// Each model's outcome of one step, or why it could not perform it.
type Outcomes = Vec<Result<Said, Error>>;

impl Sides {
    /// Builds every model from the scenario's document. A start built in code (`.with_sut`) has
    /// no `sut:` to build a model from.
    pub(crate) fn new(sut: &'static str, models: &[Model], doc: &Mapping, from_code: bool) -> Result<Self, Error> {
        if models.is_empty() {
            return Ok(Self::default());
        }
        if from_code {
            return Err(Error::Model(format!(
                "`.against::<{}>()`: a model is built from the scenario's `sut:`, and this scenario's start is built in code (`.with_sut(..)`): write the start as `sut:`",
                models[0].name
            )));
        }
        let mut sides = Vec::with_capacity(models.len());
        for m in models {
            sides.push((m.name, RefCell::new(m.build(doc)?), Cell::new(false)));
        }
        Ok(Self { sut, sides, said: RefCell::default() })
    }
    /// Whether any model runs beside the SUT.
    pub(crate) fn active(&self) -> bool {
        !self.sides.is_empty()
    }
    /// Each model performs step `i` (`verb`, its argument as the SUT reads it).
    pub(crate) fn step(&self, i: usize, verb: &str, arg: &Y) {
        if !self.active() {
            return;
        }
        let said: Outcomes = self.sides.iter().map(|(_, s, _)| s.borrow_mut().step(verb, arg.clone())).collect();
        let refused = said.iter().all(|s| s.as_ref().is_ok_and(|s| s.refusal.is_some()));
        TALLY.with(|t| {
            let (n, r) = t.get();
            t.set((n + 1, r + usize::from(refused)));
        });
        self.said.borrow_mut().push((i, said));
    }
    /// Each world model's clock moves with the SUT's.
    pub(crate) fn advance(&self, d: Duration) {
        for (_, s, _) in &self.sides {
            s.borrow_mut().advance(d);
        }
    }
    /// Compares step `i`'s outcome on the SUT with each model's: `None` when no model performed
    /// the step, else the disagreements, each `at <at>: …` (one per model, the first only).
    pub(crate) fn settle(&self, i: usize, at: &str, refusal: Option<&Canon>, out: Option<&Canon>) -> Option<Vec<String>> {
        let said = {
            let mut all = self.said.borrow_mut();
            let k = all.iter().position(|(j, _)| *j == i)?;
            all.remove(k).1
        };
        let mut msgs = vec![];
        for ((name, _, off), said) in self.sides.iter().zip(said) {
            if off.get() {
                continue;
            }
            let msg = match said {
                Err(e) => Some(format!("at {at}: the model {name} could not perform the step: {e}")),
                Ok(said) => self.outcome_differs(name, refusal, out, &said).map(|d| format!("at {at}: {d}")),
            };
            if let Some(m) = msg {
                off.set(true);
                msgs.push(m);
            }
        }
        Some(msgs)
    }
    fn outcome_differs(&self, name: &str, refusal: Option<&Canon>, out: Option<&Canon>, said: &Said) -> Option<String> {
        let sut = self.sut;
        match (refusal, &said.refusal) {
            (Some(e), None) => return Some(format!("{sut} and {name} disagree at refusal: {sut} refused with {e}, {name} accepted the step")),
            (None, Some(e)) => return Some(format!("{sut} and {name} disagree at refusal: {sut} accepted the step, {name} refused with {e}")),
            (Some(a), Some(b)) => {
                if let Some(d) = first_diff("refusal", a, b) {
                    return Some(d.show(sut, name));
                }
            }
            (None, None) => {}
        }
        match (out, &said.out) {
            (None, None) => None,
            (a, b) => first_diff("out", a.unwrap_or(&Canon::Null), b.as_ref().unwrap_or(&Canon::Null)).map(|d| d.show(sut, name)),
        }
    }
    /// Compares the SUT's state after a step with each model's: the disagreements, `at <at>: …`.
    pub(crate) fn state(&self, at: &str, sut_state: &Canon) -> Vec<String> {
        let mut msgs = vec![];
        for (name, side, off) in &self.sides {
            if off.get() {
                continue;
            }
            if let Some(d) = first_diff("state", sut_state, &side.borrow().state()) {
                off.set(true);
                msgs.push(format!("at {at}: {}", d.show(self.sut, name)));
            }
        }
        msgs
    }
}

thread_local! {
    /// The steps the models performed on this thread, and how many every model refused: what a
    /// generated batch's health check counts.
    static TALLY: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

/// The tally since the last call: steps the models performed, and steps every model refused.
#[cfg(feature = "generate")]
pub(crate) fn take_tally() -> (usize, usize) {
    TALLY.with(|t| t.replace((0, 0)))
}

/// Where two values first differ, and each side's value there (`None`: nothing there).
pub(crate) struct Diff {
    pub(crate) path: String,
    pub(crate) left: Option<Canon>,
    pub(crate) right: Option<Canon>,
}

impl Diff {
    fn show(&self, left: &str, right: &str) -> String {
        let s = |v: &Option<Canon>| v.as_ref().map_or_else(|| "nothing".to_owned(), show_value);
        format!("{left} and {right} disagree at {}: {left} {}, {right} {}", self.path, s(&self.left), s(&self.right))
    }
}

/// The first path, in the order the left value reports, at which `a` and `b` differ.
pub(crate) fn first_diff(path: &str, a: &Canon, b: &Canon) -> Option<Diff> {
    match (a, b) {
        (Canon::Map(x), Canon::Map(y)) => {
            for (k, va) in x {
                let p = format!("{path}.{k}");
                match y.iter().find(|(kb, _)| kb == k) {
                    Some((_, vb)) => {
                        if let Some(d) = first_diff(&p, va, vb) {
                            return Some(d);
                        }
                    }
                    None => {
                        return Some(Diff {
                            path: p,
                            left: Some(va.clone()),
                            right: None,
                        });
                    }
                }
            }
            y.iter().find(|(k, _)| !x.iter().any(|(ka, _)| ka == k)).map(|(k, vb)| Diff {
                path: format!("{path}.{k}"),
                left: None,
                right: Some(vb.clone()),
            })
        }
        (Canon::List(x), Canon::List(y)) => {
            for (i, va) in x.iter().enumerate() {
                let p = format!("{path}[{i}]");
                match y.get(i) {
                    Some(vb) => {
                        if let Some(d) = first_diff(&p, va, vb) {
                            return Some(d);
                        }
                    }
                    None => {
                        return Some(Diff {
                            path: p,
                            left: Some(va.clone()),
                            right: None,
                        });
                    }
                }
            }
            y.get(x.len()).map(|vb| Diff {
                path: format!("{path}[{}]", x.len()),
                left: None,
                right: Some(vb.clone()),
            })
        }
        _ if a == b => None,
        _ => Some(Diff {
            path: path.to_owned(),
            left: Some(a.clone()),
            right: Some(b.clone()),
        }),
    }
}
