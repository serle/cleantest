//! The walk at load: a script's steps followed through the machine's states before anything
//! runs, and the verbs a generator may draw from.

use alloc::{format, string::String, vec, vec::Vec};

use super::{ErrShape, Machine, OkShape, VerbInfo, VerbStep, WalkError, info_of, short};

/// A step of the script, as the walk sees it.
pub struct WalkStep<'a, T> {
    /// Its index in `steps:`.
    pub at: usize,
    /// Its verb.
    pub verb: &'a str,
    /// The step, when its argument is known at load (no `$ref`).
    pub step: Option<&'a T>,
    /// The step expects a refusal (`expect_error:`).
    pub refused: bool,
    /// An expectation's `state:` (a `- expect:` checkpoint, or the scenario's `expect:` when
    /// `at` is [`EXPECT_AT_END`]): this entry checks the state the script reaches, and performs
    /// nothing.
    pub expects: Option<&'a str>,
}

/// The `at` of the scenario's own `expect:`, checked after the last step.
pub const EXPECT_AT_END: usize = usize::MAX;

/// Returns state `i`'s verb `verb`; a method of that name that is not a verb when no block has
/// a verb of it.
pub(super) fn has(i: usize, verb: &str, table: &[Vec<VerbInfo>]) -> Option<VerbInfo> {
    info_of(&table[i], verb).cloned()
}

/// Walks the script through the machine's states, from the value's state, before any step runs.
///
/// A verb the state reached does not have, an argument that state's verb cannot read, or a
/// step after the value is gone, is a load error naming the step, the state and the states that
/// have the verb.
///
/// A refused step goes where its refusal leaves the value; a [`GiveBack`]
/// refusal may hand it back or take it, so the walk follows both paths, and refuses only a step
/// or a `state:` no path reaches. A run that leaves the paths fails at the step that did.
///
/// [`GiveBack`]: crate::GiveBack
///
/// # Errors
///
/// Returns a [`WalkError`] for the first step no path through the states can take.
pub fn walk<M: Machine>(start: &M, steps: &[WalkStep<'_, VerbStep<M>>]) -> Result<(), WalkError> {
    let table: Vec<Vec<VerbInfo>> = (0..M::NAMES.len()).map(M::table).collect();
    let names = M::type_names();
    for (i, t) in table.iter().enumerate() {
        for v in t {
            // `-> Alias` naming a state, or `-> R<State>` where `R` aliases `Result`: the macro
            // saw a name, not a state, so the verb would end the value.
            let ok_of = |o: &'static str| {
                o.strip_prefix("core::result::Result<")
                    .and_then(|r| names.iter().position(|n| r.starts_with(n) && r[n.len()..].starts_with(", ")))
            };
            if v.why.is_none()
                && let Some(o) = v.output
                && let Some(j) = names.iter().position(|n| *n == o).or_else(|| ok_of(o))
            {
                return Err(WalkError::HiddenState {
                    verb: v.name,
                    state: M::NAMES[i],
                    output: o,
                    holds: M::NAMES[j],
                    written: short(o),
                });
            }
        }
    }
    let mut paths = start_paths(start);
    for s in steps {
        advance::<M>(&mut paths, s, &table)?;
    }
    Ok(())
}

/// Returns every path the script may take from the start: where the value is, and how it got
/// there.
pub(super) fn start_paths<M: Machine>(start: &M) -> Vec<WalkPath> {
    let first = match (start.state(), start.gone()) {
        (Some(i), _) => Place::In(i),
        (None, Some((by, _))) => Place::Gone(format!("the start is gone (taken by `{by}`)")),
        (None, None) => Place::Gone("the start is gone".into()),
    };
    vec![(first, String::from("the start"))]
}

/// Takes one step of the walk: the paths after `s`, or why no path takes it.
pub(super) fn advance<M: Machine>(paths: &mut Vec<WalkPath>, s: &WalkStep<'_, VerbStep<M>>, table: &[Vec<VerbInfo>]) -> Result<(), WalkError> {
    if let Some(want) = s.expects {
        let reached = |c: &Place| match c {
            Place::In(i) => M::NAMES[*i],
            Place::Gone(_) => "Gone",
        };
        let keep: Vec<WalkPath> = paths.iter().filter(|(c, _)| reached(c) == want).cloned().collect();
        if !keep.is_empty() {
            *paths = keep;
            return Ok(());
        }
        let (entry, when) = if s.at == EXPECT_AT_END {
            (String::from("`expect:`"), "the script ends")
        } else {
            (format!("at steps[{}] (checkpoint)", s.at), "the script is")
        };
        let want = String::from(want);
        if want != "Gone" && !M::NAMES.contains(&want.as_str()) {
            return Err(WalkError::NoSuchState { entry, want, states: M::NAMES });
        }
        let reached = paths
            .iter()
            .map(|(c, how)| match c {
                Place::In(_) => format!("in state {} (reached by {how})", reached(c)),
                Place::Gone(why) => format!("in state Gone: {why}"),
            })
            .collect();
        return Err(WalkError::NeverReached { entry, want, when, reached });
    }
    let mut next: Vec<WalkPath> = Vec::new();
    let mut errs: Vec<WalkError> = Vec::new();
    for (cur, how) in paths.iter() {
        match step_from::<M>(s, cur, how, table) {
            Ok(mut n) => next.append(&mut n),
            Err(e) => errs.push(e),
        }
    }
    if next.is_empty() {
        errs.dedup();
        return Err(if errs.len() == 1 { errs.remove(0) } else { WalkError::NoPath(errs) });
    }
    *paths = next;
    Ok(())
}

/// The walk's state after a drawn prefix (generated steps): the generator pushes each drawn
/// step, so a draw costs one step of the walk, never a walk of the whole prefix.
pub struct WalkCursor<'a, T> {
    pub(super) steps: Vec<WalkStep<'a, T>>,
    pub(super) walked: usize,
    pub(super) paths: Option<Vec<WalkPath>>,
}
impl<T> Default for WalkCursor<'_, T> {
    fn default() -> Self {
        Self {
            steps: Vec::new(),
            walked: 0,
            paths: None,
        }
    }
}
impl<'a, T> WalkCursor<'a, T> {
    /// Adds a drawn step (`refused` when the model refused it, so the walk follows a
    /// `GiveBack` fork as it does at load).
    pub fn push(&mut self, at: usize, verb: &'a str, step: Option<&'a T>, refused: bool) {
        self.steps.push(WalkStep {
            at,
            verb,
            step,
            refused,
            expects: None,
        });
    }
}

/// Returns the verbs the walk accepts after the cursor's prefix, on some path: what a generated
/// step of a typestate is drawn from, so a drawn script always passes the walk at load.
///
/// Empty when the value is gone on every path.
pub fn drawable<M: Machine>(start: &M, cursor: &mut WalkCursor<'_, VerbStep<M>>) -> Vec<String> {
    let table: Vec<Vec<VerbInfo>> = (0..M::NAMES.len()).map(M::table).collect();
    let mut paths = cursor.paths.take().unwrap_or_else(|| start_paths(start));
    for s in &cursor.steps[cursor.walked..] {
        if advance::<M>(&mut paths, s, &table).is_err() {
            paths.clear();
            break;
        }
    }
    cursor.walked = cursor.steps.len();
    let mut names: Vec<&'static str> = table.iter().flatten().filter(|v| v.why.is_none()).map(|v| v.name).collect();
    names.sort_unstable();
    names.dedup();
    let at = cursor.steps.len();
    let out = names
        .into_iter()
        .filter(|verb| {
            let probe = WalkStep {
                at,
                verb,
                step: None,
                refused: false,
                expects: None,
            };
            paths.iter().any(|(cur, how)| step_from::<M>(&probe, cur, how, &table).is_ok())
        })
        .map(String::from)
        .collect();
    cursor.paths = Some(paths);
    out
}

/// Where a path of the walk has the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Place {
    /// In the state of this index.
    In(usize),
    /// Gone, and how it went.
    Gone(String),
}

/// A path of the walk: where the value is, and how it got there.
pub(super) type WalkPath = (Place, String);

/// Takes one step from one path: the paths it leads to, or why it cannot be taken there.
pub(super) fn step_from<M: Machine>(s: &WalkStep<'_, VerbStep<M>>, cur: &Place, how: &str, table: &[Vec<VerbInfo>]) -> Result<Vec<WalkPath>, WalkError> {
    let (at, verb) = (s.at, String::from(s.verb));
    let i = match cur {
        Place::In(i) => *i,
        Place::Gone(why) => return Err(WalkError::AfterGone { at, verb, why: why.clone() }),
    };
    let state = M::NAMES[i];
    let Some(v) = has(i, s.verb, table).filter(|v| v.why.is_none()) else {
        if let Some(why) = has(i, s.verb, table).and_then(|v| v.why) {
            return Err(WalkError::NoVerbAt {
                at,
                verb,
                state,
                how: how.into(),
                why,
            });
        }
        let with = (0..table.len()).filter(|&j| has(j, s.verb, table).is_some_and(|v| v.why.is_none())).map(|j| M::NAMES[j]).collect();
        return Err(WalkError::NotAVerb {
            at,
            verb,
            state,
            how: how.into(),
            with,
        });
    };
    if let Some(step) = s.step
        && let Some(Err(error)) = M::check_in(i, s.verb, &step.arg)
    {
        return Err(WalkError::ArgAt { at, verb, state, error });
    }
    // A backstop: a block with an `async fn` already fails to compile on a machine that is
    // not `awaited`.
    if v.is_async && !M::AWAITED {
        return Err(WalkError::NotAwaited { at, verb });
    }
    let here = format!("steps[{at}] `{verb}`");
    if s.refused {
        return match v.err {
            ErrShape::Never => Err(WalkError::NotRefusable { at, verb, state }),
            ErrShape::Stays => Ok(vec![(Place::In(i), how.into())]),
            // `give_back` hands the value back or takes it: both paths.
            ErrShape::Back(j) => Ok(vec![
                (Place::In(j), format!("the refused {here}, which hands the value back")),
                (Place::Gone(format!("the refused {here} took it (its `give_back` kept no value)")), String::new()),
            ]),
            ErrShape::Consumed => Ok(vec![(Place::Gone(format!("the refused {here} consumed it (its error does not hand the value back)")), String::new())]),
        };
    }
    Ok(match v.ok {
        OkShape::Stays => vec![(Place::In(i), how.into())],
        OkShape::To(j) => vec![(Place::In(j), here)],
        OkShape::Gone => vec![(Place::Gone(format!("{here} took it (`{verb}(self)` returns no state)")), String::new())],
    })
}
