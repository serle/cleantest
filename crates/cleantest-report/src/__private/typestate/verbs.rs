//! A typestate's steps: a verb and its argument, read before the state that performs it is known,
//! and what each state's verbs are.

use alloc::{format, string::String, vec::Vec};
use core::{fmt, marker::PhantomData};

use serde::de::{self, Deserialize, DeserializeOwned, Deserializer, MapAccess, Visitor};

use super::{Arg, ArgError, Machine};

/// A verb and its argument: a typestate's step, read before the state that performs it is known.
pub struct VerbStep<M> {
    /// The verb (`calibrate`).
    pub verb: String,
    /// Its argument, buffered.
    pub arg: Arg,
    _m: PhantomData<fn() -> M>,
}
impl<M> VerbStep<M> {
    /// The verb (`calibrate`): what a model's `match` reads.
    #[must_use]
    pub fn verb(&self) -> &str {
        &self.verb
    }
    /// Reads the argument as `T` (a model reads the step's argument as the verb's type).
    ///
    /// # Errors
    ///
    /// Returns an [`ArgError`] when the argument does not read as `T`.
    pub fn arg<T: DeserializeOwned>(&self) -> Result<T, ArgError> {
        T::deserialize(self.arg.clone())
    }
}
impl<M> fmt::Debug for VerbStep<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {:?}", self.verb, self.arg)
    }
}

impl<'de, M: Machine> Deserialize<'de> for VerbStep<M> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = (String, Arg);
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a step: `verb` or `{ verb: argument }`")
            }
            fn visit_str<E>(self, v: &str) -> Result<(String, Arg), E> {
                Ok((v.into(), Arg::Null))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<(String, Arg), A::Error> {
                match a.next_entry::<Arg, Arg>()? {
                    Some((Arg::Str(k), v)) => Ok((k, v)),
                    _ => Err(de::Error::custom("a step is `verb` or `{ verb: argument }`")),
                }
            }
        }
        let (verb, arg) = d.deserialize_any(V)?;
        // Which state reads the argument is the walk's business (it knows the state each step
        // is performed in); here the verb must be one some state has.
        let all: Vec<VerbInfo> = (0..M::NAMES.len()).flat_map(M::table).collect();
        if !all.iter().any(|v| v.name == verb && v.why.is_none()) {
            if let Some(why) = info_of(&all, &verb).and_then(|v| v.why) {
                return Err(de::Error::custom(why));
            }
            return Err(de::Error::custom(format!("unknown step `{verb}`")));
        }
        Ok(Self { verb, arg, _m: PhantomData })
    }
}

/// Where a verb leaves the value when it succeeds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OkShape {
    /// In the state it was in (`&mut self`, `&self`).
    Stays,
    /// In the declared state of this index (`fn(self) -> Probe<Next>`).
    To(usize),
    /// Nowhere: the verb took the value and returned no state (`fn(self) -> Report`).
    Gone,
}

/// Where a verb leaves the value when it is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrShape {
    /// The verb cannot be refused.
    Never,
    /// In the state it was in (`&mut self` returning `Err`).
    Stays,
    /// Handed back in the declared state of this index, or gone: a [`GiveBack`](crate::GiveBack)
    /// error's `give_back` returns the value or `None`, so the walk follows both (`(prev, e)`
    /// always hands it back).
    Back(usize),
    /// Gone: the verb took the value, and its error does not give it back.
    Consumed,
}

/// One verb of one state, for the walk and the messages.
#[derive(Clone, Debug)]
pub struct VerbInfo {
    /// The verb.
    pub name: &'static str,
    /// Its parameter names.
    pub params: &'static [&'static str],
    /// On success.
    pub ok: OkShape,
    /// On refusal.
    pub err: ErrShape,
    /// An `async fn`.
    pub is_async: bool,
    /// Why the method is not a verb (its argument has no `Deserialize`, its output no
    /// `Report`, …): a script that names it is refused at load with this; `None` for a verb.
    pub why: Option<&'static str>,
    /// What a `fn(self)` verb returns that is not a state, by `type_name`: checked against
    /// the declared states, so a state written through an alias is never taken for an output.
    pub output: Option<&'static str>,
    /// The entry a block writes for a verb whose types need the kind: its `why` names what the
    /// verb needs, and holds only where no group of the block made it a verb at this kind.
    pub fallback: bool,
}

/// Finds the entry for `verb` among `infos`: its verb, else the reason a block gives where it
/// covers the state, else what the verb needs of the kind.
pub fn info_of<'a>(infos: impl IntoIterator<Item = &'a VerbInfo> + Clone, verb: &str) -> Option<&'a VerbInfo> {
    let named = || infos.clone().into_iter().filter(move |v| v.name == verb);
    named().find(|v| v.why.is_none()).or_else(|| named().find(|v| !v.fallback)).or_else(|| named().next())
}

/// Returns every state's verbs, once each, in declared order.
pub fn verb_names<M: Machine>() -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for i in 0..M::NAMES.len() {
        for v in M::table(i) {
            if v.why.is_none() && !all.iter().any(|a| a == v.name) {
                all.push(v.name.into());
            }
        }
    }
    all
}

/// Returns `verb`'s parameter names, from the first state that has it.
pub fn verb_params<M: Machine>(verb: &str) -> Option<&'static [&'static str]> {
    (0..M::NAMES.len()).find_map(|i| M::table(i).into_iter().find(|v| v.name == verb && v.why.is_none()).map(|v| v.params))
}

/// Returns why `verb`, a method of the typestate, is not a verb of any state; `None` when it is
/// one of some state's, or no method of that name was read.
pub fn not_a_verb<M: Machine>(verb: &str) -> Option<String> {
    let all: Vec<VerbInfo> = (0..M::NAMES.len()).flat_map(M::table).collect();
    if all.iter().any(|v| v.name == verb && v.why.is_none()) {
        return None;
    }
    info_of(&all, verb).and_then(|v| v.why).map(Into::into)
}
