//! Reading a step without a serde derive: what `#[sut]` writes for a step enum's (and a
//! typestate's) `Deserialize`.
//!
//! The YAML is read into [`Arg`], then each verb's arguments out of
//! it. Every function here is generic or `#[inline]`, so a SUT's release rlib keeps none of the
//! reading code: a derive would write non-generic visitor functions it keeps.

use alloc::{boxed::Box, format, string::String, vec::Vec};
use core::{cell::Cell, fmt, marker::PhantomData};

use serde::de::{
    self, Deserialize, DeserializeOwned, Deserializer, IntoDeserializer, MapAccess, SeqAccess, Unexpected, Visitor,
    value::{MapAccessDeserializer, MapDeserializer, SeqDeserializer},
};
use thiserror::Error;

use crate::{Emit, Report, Scripted, Sink};

/// A step's argument, kept as data until the state that performs the step reads it.
#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    /// No argument (`- zero`), or YAML null.
    Null,
    /// A bool.
    Bool(bool),
    /// An unsigned integer.
    U64(u64),
    /// A negative integer.
    I64(i64),
    /// A float.
    F64(f64),
    /// A string or a word.
    Str(String),
    /// A list.
    Seq(Vec<Arg>),
    /// A map, in its written order.
    Map(Vec<(Arg, Arg)>),
}

/// A buffered argument that its verb could not read, in serde's words.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct ArgError(String);
impl de::Error for ArgError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self(format!("{msg}"))
    }
}

impl<'de> Deserialize<'de> for Arg {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Arg;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a step's argument")
            }
            fn visit_bool<E>(self, v: bool) -> Result<Arg, E> {
                Ok(Arg::Bool(v))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Arg, E> {
                Ok(if v >= 0 { Arg::U64(v.cast_unsigned()) } else { Arg::I64(v) })
            }
            fn visit_u64<E>(self, v: u64) -> Result<Arg, E> {
                Ok(Arg::U64(v))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Arg, E> {
                Ok(Arg::F64(v))
            }
            fn visit_str<E>(self, v: &str) -> Result<Arg, E> {
                Ok(Arg::Str(v.into()))
            }
            fn visit_unit<E>(self) -> Result<Arg, E> {
                Ok(Arg::Null)
            }
            fn visit_none<E>(self) -> Result<Arg, E> {
                Ok(Arg::Null)
            }
            fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Arg, D::Error> {
                Arg::deserialize(d)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Arg, A::Error> {
                let mut v = Vec::new();
                while let Some(x) = a.next_element()? {
                    v.push(x);
                }
                Ok(Arg::Seq(v))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Arg, A::Error> {
                let mut v = Vec::new();
                while let Some(kv) = a.next_entry()? {
                    v.push(kv);
                }
                Ok(Arg::Map(v))
            }
        }
        d.deserialize_any(V)
    }
}

impl<'de> IntoDeserializer<'de, ArgError> for Arg {
    type Deserializer = Self;
    fn into_deserializer(self) -> Self {
        self
    }
}

impl<'de> Deserializer<'de> for Arg {
    type Error = ArgError;
    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, ArgError> {
        match self {
            Self::Null => v.visit_unit(),
            Self::Bool(b) => v.visit_bool(b),
            Self::U64(n) => v.visit_u64(n),
            Self::I64(n) => v.visit_i64(n),
            Self::F64(x) => v.visit_f64(x),
            Self::Str(s) => v.visit_str(&s),
            Self::Seq(items) => {
                let mut s = SeqDeserializer::new(items.into_iter());
                let r = v.visit_seq(&mut s)?;
                s.end()?;
                Ok(r)
            }
            Self::Map(es) => {
                let mut m = MapDeserializer::new(es.into_iter());
                let r = v.visit_map(&mut m)?;
                m.end()?;
                Ok(r)
            }
        }
    }
    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, ArgError> {
        match self {
            Self::Null => v.visit_none(),
            other => v.visit_some(other),
        }
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _: &'static str, v: V) -> Result<V::Value, ArgError> {
        v.visit_newtype_struct(self)
    }
    fn deserialize_enum<V: Visitor<'de>>(self, _: &'static str, _: &'static [&'static str], v: V) -> Result<V::Value, ArgError> {
        match self {
            Self::Str(s) => v.visit_enum(IntoDeserializer::<ArgError>::into_deserializer(s.as_str())),
            Self::Map(es) if es.len() == 1 => v.visit_enum(MapAccessDeserializer::new(MapDeserializer::new(es.into_iter()))),
            other => Err(de::Error::custom(format!("expected a variant (`Name` or `{{ Name: … }}`), got {other:?}"))),
        }
    }
    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf unit unit_struct seq tuple tuple_struct map struct identifier ignored_any
    }
}

impl Arg {
    /// Returns what serde calls this value in an "invalid type" message.
    #[must_use]
    pub fn unexpected(&self) -> Unexpected<'_> {
        match self {
            Self::Null => Unexpected::Unit,
            Self::Bool(b) => Unexpected::Bool(*b),
            Self::U64(n) => Unexpected::Unsigned(*n),
            Self::I64(n) => Unexpected::Signed(*n),
            Self::F64(x) => Unexpected::Float(*x),
            Self::Str(s) => Unexpected::Str(s),
            Self::Seq(_) => Unexpected::Seq,
            Self::Map(_) => Unexpected::Map,
        }
    }
}

/// Splits a step into its verb and argument: `pop` is `("pop", Null)`, `{ push: 3 }` is
/// `("push", 3)`.
///
/// # Errors
///
/// Returns `D`'s error when the step is neither a word nor a map of one key.
#[inline]
pub fn verb_and_arg<'de, D: Deserializer<'de>>(d: D) -> Result<(String, Arg), D::Error> {
    match Arg::deserialize(d)? {
        Arg::Str(v) => Ok((v, Arg::Null)),
        Arg::Map(mut m) if m.len() == 1 => match m.pop() {
            Some((Arg::Str(k), v)) => Ok((k, v)),
            _ => Err(de::Error::custom("a step is `verb` or `{ verb: argument }`")),
        },
        other => Err(de::Error::invalid_type(other.unexpected(), &"a step: `verb` or `{ verb: argument }`")),
    }
}

/// Checks that a verb that takes no argument was given none.
///
/// # Errors
///
/// Returns an [`ArgError`] when the step gives an argument.
#[inline]
pub fn unit(arg: &Arg) -> Result<(), ArgError> {
    match arg {
        Arg::Null => Ok(()),
        a => Err(de::Error::invalid_type(a.unexpected(), &"unit variant")),
    }
}

/// Reads the argument of a verb that takes one.
///
/// # Errors
///
/// Returns serde's error, as an [`ArgError`], when the argument does not read as `T`.
#[inline]
pub fn one<T: DeserializeOwned>(arg: Arg) -> Result<T, ArgError> {
    T::deserialize(arg)
}

/// Sorts the named arguments of a verb that takes several into its parameters' order; a missing
/// one is `None` (an `Option` parameter reads it as `None`, any other as "missing field").
///
/// # Errors
///
/// Returns an [`ArgError`] when the argument is not a map, or names a key twice, or names a key
/// the verb does not have.
#[inline]
pub fn named(arg: Arg, names: &'static [&'static str], what: &str) -> Result<Vec<Option<Arg>>, ArgError> {
    let Arg::Map(m) = arg else {
        return Err(de::Error::invalid_type(arg.unexpected(), &what));
    };
    let mut out: Vec<Option<Arg>> = names.iter().map(|_| None).collect();
    for (k, v) in m {
        let Arg::Str(k) = k else { return Err(de::Error::invalid_type(k.unexpected(), &"a field name")) };
        match names.iter().position(|n| *n == k) {
            Some(i) if out[i].is_none() => out[i] = Some(v),
            Some(_) => return Err(de::Error::duplicate_field(names[names.iter().position(|n| *n == k).unwrap_or(0)])),
            None => return Err(de::Error::unknown_field(&k, names)),
        }
    }
    Ok(out)
}

/// Reads one named argument from its slot of [`named`].
///
/// # Errors
///
/// Returns serde's error when the argument does not read as `T`, and "missing field" when it is
/// absent and `T` is not an `Option`.
#[inline]
pub fn field<T: DeserializeOwned>(slot: Option<Arg>, name: &'static str) -> Result<T, ArgError> {
    match slot {
        Some(a) => T::deserialize(a),
        None => T::deserialize(Missing(name)),
    }
}

/// Returns serde's error for an unknown verb among `verbs`.
#[inline]
#[must_use]
pub fn unknown_verb(verb: &str, verbs: &'static [&'static str]) -> ArgError {
    de::Error::unknown_variant(verb, verbs)
}

/// What an absent field reads as: `None` for an `Option`, "missing field" for anything else.
struct Missing(&'static str);
impl<'de> Deserializer<'de> for Missing {
    type Error = ArgError;
    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, ArgError> {
        Err(de::Error::missing_field(self.0))
    }
    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, ArgError> {
        v.visit_none()
    }
    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf unit unit_struct newtype_struct seq tuple tuple_struct map struct enum identifier ignored_any
    }
}

// ---- Whether a method is a verb, by trait resolution. `#[sut]` asks these at
// the method's own types, so a method whose argument has no `Deserialize`, or whose output no
// `Report`, compiles as before and is not a verb; a script that names it is refused at load,
// saying which. Each probe is the autoref pair: the `&Probe` impl when the bound holds, else
// the plain one.

/// A probe of type `T`.
pub struct Ask<T: ?Sized>(PhantomData<fn() -> *const T>);
impl<T: ?Sized> Ask<T> {
    /// The probe.
    pub const NEW: Self = Self(PhantomData);
}
/// The probe's yes: `T` reads from a step (it has `Deserialize`).
pub trait AskDe {
    /// Returns `true`: `T` reads from a step.
    fn de(&self) -> bool;
}
impl<T: DeserializeOwned> AskDe for &Ask<T> {
    #[inline]
    fn de(&self) -> bool {
        true
    }
}
/// The probe's no: `T` has no `Deserialize`.
pub trait NoDe {
    /// Returns `false`: `T` does not read from a step.
    fn de(&self) -> bool;
}
impl<T: ?Sized> NoDe for Ask<T> {
    #[inline]
    fn de(&self) -> bool {
        false
    }
}
/// The probe's yes: `T` reports.
pub trait AskReport {
    /// Returns `true`: `T` reports.
    fn report(&self) -> bool;
}
impl<T: Report + ?Sized> AskReport for &Ask<T> {
    #[inline]
    fn report(&self) -> bool {
        true
    }
}
/// The probe's no: `T` has no `Report`.
pub trait NoReport {
    /// Returns `false`: `T` does not report.
    fn report(&self) -> bool;
}
impl<T: ?Sized> NoReport for Ask<T> {
    #[inline]
    fn report(&self) -> bool {
        false
    }
}
/// The probe's yes: `T` clones.
pub trait AskClone {
    /// Returns `true`: `T` clones.
    fn clones(&self) -> bool;
}
impl<T: Clone> AskClone for &Ask<T> {
    #[inline]
    fn clones(&self) -> bool {
        true
    }
}
/// The probe's no: `T` is not `Clone`.
pub trait NoClone {
    /// Returns `false`: `T` does not clone.
    fn clones(&self) -> bool;
}
impl<T: ?Sized> NoClone for Ask<T> {
    #[inline]
    fn clones(&self) -> bool {
        false
    }
}

/// The probe's yes: `T` is a `Result` (under any name: an alias the attribute cannot see).
pub trait AskResult {
    /// Returns `true`: `T` is a `Result`.
    fn is_result(&self) -> bool;
}
impl<T, E> AskResult for &Ask<Result<T, E>> {
    #[inline]
    fn is_result(&self) -> bool {
        true
    }
}
/// The probe's no: `T` is not a `Result`.
pub trait NoResult {
    /// Returns `false`: `T` is not a `Result`.
    fn is_result(&self) -> bool;
}
impl<T: ?Sized> NoResult for Ask<T> {
    #[inline]
    fn is_result(&self) -> bool {
        false
    }
}

/// A verb's argument, read when its type reads, else never (the method is then not a verb, and
/// the load refuses the step before this runs).
pub struct ReadAs<T>(PhantomData<fn() -> T>);
impl<T> ReadAs<T> {
    /// The reader.
    pub const NEW: Self = Self(PhantomData);
}
/// The [`ReadAs`] probe's answer when the argument's type has `Deserialize`.
pub trait ViaDe<T> {
    /// Reads `arg` as `T`.
    ///
    /// # Errors
    ///
    /// Returns serde's error when `arg` does not read as `T`.
    fn read(&self, arg: Arg) -> Result<T, ArgError>;
    /// Reads a named argument's slot as `T`.
    ///
    /// # Errors
    ///
    /// Returns serde's error when the argument does not read as `T`, and "missing field" when
    /// it is absent and `T` is not an `Option`.
    fn field(&self, slot: Option<Arg>, name: &'static str) -> Result<T, ArgError>;
}
impl<T: DeserializeOwned> ViaDe<T> for &ReadAs<T> {
    #[inline]
    fn read(&self, arg: Arg) -> Result<T, ArgError> {
        T::deserialize(arg)
    }
    #[inline]
    fn field(&self, slot: Option<Arg>, name: &'static str) -> Result<T, ArgError> {
        field(slot, name)
    }
}
/// The [`ReadAs`] probe's answer when the argument's type has no `Deserialize`: the method is
/// then not a verb.
pub trait NoRead<T> {
    /// Refuses `arg`, whose type has no `Deserialize`.
    ///
    /// # Errors
    ///
    /// Always returns an [`ArgError`]; the load refuses such a step before this runs.
    fn read(&self, arg: Arg) -> Result<T, ArgError>;
    /// Refuses a named argument's slot, whose type has no `Deserialize`.
    ///
    /// # Errors
    ///
    /// Always returns an [`ArgError`]; the load refuses such a step before this runs.
    fn field(&self, slot: Option<Arg>, name: &'static str) -> Result<T, ArgError>;
}
impl<T> NoRead<T> for ReadAs<T> {
    #[inline]
    fn read(&self, _: Arg) -> Result<T, ArgError> {
        Err(de::Error::custom("this argument's type has no `Deserialize`"))
    }
    #[inline]
    fn field(&self, _: Option<Arg>, _: &'static str) -> Result<T, ArgError> {
        Err(de::Error::custom("this argument's type has no `Deserialize`"))
    }
}

/// A verb's output, shown when it reports.
pub struct Show<'a, T>(pub &'a T);
/// The [`Show`] probe's answer when the output's type reports.
pub trait ViaShow {
    /// Emits the value as the step's output.
    fn show(&self, out: &mut Emit<'_>);
    /// Returns the value as a boxed report, for a refusal.
    fn boxed(&self) -> Box<dyn Report + '_>;
}
impl<T: Report> ViaShow for &Show<'_, T> {
    #[inline]
    fn show(&self, out: &mut Emit<'_>) {
        out.output(self.0);
    }
    #[inline]
    fn boxed(&self) -> Box<dyn Report + '_> {
        Box::new(Lent(self.0))
    }
}
/// A borrowed report.
struct Lent<'a, T>(&'a T);
impl<T: Report> Report for Lent<'_, T> {
    fn report(&self, out: Sink<'_>) {
        self.0.report(out);
    }
}
/// The [`Show`] probe's answer when the output's type has no `Report`: the method is then not a
/// verb, and nothing calls these.
pub trait NoShow {
    /// Stands in for [`ViaShow::show`] on a method that is not a verb.
    ///
    /// # Panics
    ///
    /// Always: the load refuses such a step before this runs.
    fn show(&self, out: &mut Emit<'_>);
    /// Stands in for [`ViaShow::boxed`] on a method that is not a verb.
    ///
    /// # Panics
    ///
    /// Always: the load refuses such a step before this runs.
    fn boxed(&self) -> Box<dyn Report + '_>;
}
impl<T> NoShow for Show<'_, T> {
    #[inline]
    fn show(&self, _: &mut Emit<'_>) {
        unreachable!("not a verb: its output has no `Report`")
    }
    #[inline]
    fn boxed(&self) -> Box<dyn Report + '_> {
        unreachable!("not a verb: its refusal has no `Report`")
    }
}

/// An owned value moved into a `Box<dyn Report>` when it reports.
pub struct Own<T>(pub Cell<Option<T>>);
/// The [`Own`] probe's answer when the value's type reports.
pub trait ViaOwn {
    /// Moves the value out as a boxed report.
    ///
    /// # Panics
    ///
    /// When called a second time: the value moves out once.
    fn own(&self) -> Box<dyn Report>;
}
impl<T: Report + 'static> ViaOwn for &Own<T> {
    #[inline]
    fn own(&self) -> Box<dyn Report> {
        match self.0.take() {
            Some(v) => Box::new(v),
            None => unreachable!("taken once"),
        }
    }
}
/// The [`Own`] probe's answer when the value's type has no `Report`: the method is then not a
/// verb, and nothing calls this.
pub trait NoOwn {
    /// Stands in for [`ViaOwn::own`] on a method that is not a verb.
    ///
    /// # Panics
    ///
    /// Always: the load refuses such a step before this runs.
    fn own(&self) -> Box<dyn Report>;
}
impl<T> NoOwn for Own<T> {
    #[inline]
    fn own(&self) -> Box<dyn Report> {
        unreachable!("not a verb: its refusal has no `Report`")
    }
}

/// A by-value argument, cloned from the step when its type clones.
pub struct Dup<'a, T>(pub &'a T);
/// The [`Dup`] probe's answer when the argument's type clones.
pub trait ViaDup<T> {
    /// Returns a clone of the step's argument.
    fn dup(&self) -> T;
}
impl<T: Clone> ViaDup<T> for &Dup<'_, T> {
    #[inline]
    fn dup(&self) -> T {
        self.0.clone()
    }
}
/// The [`Dup`] probe's answer when the argument's type is not `Clone`: the method is then not a
/// verb, and nothing calls this.
pub trait NoDup<T> {
    /// Stands in for [`ViaDup::dup`] on a method that is not a verb.
    ///
    /// # Panics
    ///
    /// Always: the load refuses such a step before this runs.
    fn dup(&self) -> T;
}
impl<T> NoDup<T> for Dup<'_, T> {
    #[inline]
    fn dup(&self) -> T {
        unreachable!("not a verb: its argument is not `Clone`")
    }
}

/// A verb's refusal `E` as the type's refusal `R`: the same type, or never (the method is then
/// not a verb).
pub struct Conv<E, R>(pub Cell<Option<E>>, PhantomData<fn() -> R>);
impl<E, R> Conv<E, R> {
    /// Wraps the verb's refusal `e` for conversion.
    #[inline]
    pub const fn new(e: E) -> Self {
        Self(Cell::new(Some(e)), PhantomData)
    }
}
/// The [`Conv`] probe's answer when the verb's refusal is the type's own.
pub trait ViaSame<R> {
    /// Moves the refusal out, unchanged.
    ///
    /// # Panics
    ///
    /// When called a second time: the refusal moves out once.
    fn conv(&self) -> R;
}
impl<R> ViaSame<R> for &Conv<R, R> {
    #[inline]
    fn conv(&self) -> R {
        match self.0.take() {
            Some(v) => v,
            None => unreachable!("taken once"),
        }
    }
}
/// The [`Conv`] probe's answer when the verb's refusal is of another type: the method is then
/// not a verb, and nothing calls this.
pub trait NoSame<R> {
    /// Stands in for [`ViaSame::conv`] on a method that is not a verb.
    ///
    /// # Panics
    ///
    /// Always: the load refuses such a step before this runs.
    fn conv(&self) -> R;
}
impl<E, R> NoSame<R> for Conv<E, R> {
    #[inline]
    fn conv(&self) -> R {
        unreachable!("not a verb: it refuses with another type than the SUT's")
    }
}
/// Whether `E` is `R`.
pub struct SameAs<E, R>(PhantomData<fn() -> (E, R)>);
impl<E, R> SameAs<E, R> {
    /// The probe.
    pub const NEW: Self = Self(PhantomData);
}
/// The probe's yes: `E` is `R`.
pub trait AskSame {
    /// Returns `true`: `E` is `R`.
    fn same(&self) -> bool;
}
impl<R> AskSame for &SameAs<R, R> {
    #[inline]
    fn same(&self) -> bool {
        true
    }
}
/// The probe's no: `E` is another type than `R`.
pub trait NoSameAs {
    /// Returns `false`: `E` is not `R`.
    fn same(&self) -> bool;
}
impl<E, R> NoSameAs for SameAs<E, R> {
    #[inline]
    fn same(&self) -> bool {
        false
    }
}

/// Returns serde's error for an unknown verb, listing the verbs this build has (a verb compiled
/// out by `#[cfg]`, or a method that is not a verb, is not among them).
#[inline]
#[must_use]
pub fn unknown_in(verb: &str, verbs: &[&str]) -> ArgError {
    let q = |v: &&str| format!("`{v}`");
    let expected = match verbs {
        [] => return de::Error::custom(format!("unknown variant `{verb}`, there are no variants")),
        [a] => q(a),
        [a, b] => format!("{} or {}", q(a), q(b)),
        all => format!("one of {}", all.iter().map(q).collect::<Vec<_>>().join(", ")),
    };
    de::Error::custom(format!("unknown variant `{verb}`, expected {expected}"))
}

/// Builds a composite's part from its slot of `sut:` through the part's own
/// [`Scripted::from_sut`]; an absent slot reads as serde's absent field.
///
/// # Errors
///
/// Returns the part's `from_sut` error.
#[inline]
pub fn part<T: Scripted>(slot: Option<Arg>, name: &'static str) -> Result<T, ArgError> {
    match slot {
        Some(a) => T::from_sut(a),
        None => T::from_sut(Missing(name)),
    }
}

// ---- What a `#[verb]` needs of its types: each a spanned error in a test build.

/// A verb's argument type: a step holds it, read from YAML.
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no `Deserialize`, so a step cannot hold this `#[verb]`'s argument",
    label = "a step reads this argument from YAML",
    note = "derive `Deserialize` for it, take the argument as a type that has one, or remove `#[verb]`"
)]
pub trait StepArg {}
impl<T: DeserializeOwned> StepArg for T {}
/// A verb's argument taken by value or by `&mut`: a step lends a copy of its own.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not `Clone`, so a step cannot lend this `#[verb]` its argument",
    label = "taken by value or by `&mut`: the verb gets a copy of the step's value",
    note = "a step keeps its arguments (`Sut::apply` takes `&Step`, so a model or a forwarding adapter reads the same step): derive `Clone`, take `&T`, or remove `#[verb]`"
)]
pub trait StepLent {}
impl<T: Clone> StepLent for T {}
/// A verb's output: a step shows it as `out:`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no `Report`, so a step cannot show this `#[verb]`'s output",
    label = "the step's `out:` is compared with this",
    note = "derive `Report` for it, return a type that has one, or remove `#[verb]`"
)]
pub trait StepShow {}
impl<T: ?Sized + Report> StepShow for T {}
/// A verb's refusal: one type for the whole SUT.
#[diagnostic::on_unimplemented(
    message = "this `#[verb]` refuses with `{Self}`, and the SUT's refusal is `{P}`",
    label = "a SUT refuses with one type: the first `#[verb]` that returns `Result` names it",
    note = "refuse with `{P}`, or remove `#[verb]`"
)]
pub trait StepRefusal<P: ?Sized> {}
impl<T: ?Sized> StepRefusal<T> for T {}

/// Asks that `T` is a verb's argument type.
#[inline]
pub const fn need_arg<T: StepArg>() {}
/// Asks that `T` can be lent to a verb.
#[inline]
pub const fn need_lent<T: StepLent>() {}
/// Asks that `T` is a verb's output type.
#[inline]
pub const fn need_show<T: ?Sized + StepShow>() {}
/// Asks that `E` is the SUT's refusal `P`.
#[inline]
pub const fn need_same<E: ?Sized + StepRefusal<P>, P: ?Sized>() {}

/// Whether `T` is a `Result` (under any name): `ResultProbe::<T>::YES`, at a concrete type.
pub struct ResultProbe<T: ?Sized>(PhantomData<fn() -> *const T>);
impl<A, B> ResultProbe<Result<A, B>> {
    /// It is.
    pub const YES: bool = true;
}
/// The answer for every other type.
pub trait ProbeFallback {
    /// It is not.
    const YES: bool = false;
}
impl<T: ?Sized> ProbeFallback for ResultProbe<T> {}
