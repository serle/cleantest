//! The autoref probes the generated code asks at each concrete type: how a refusal leaves the
//! value, whether a state has invariants, and how `sut:` builds the first state.

use alloc::{boxed::Box, format};
use core::{any::type_name, marker::PhantomData};

use serde::de::{self, DeserializeOwned, Deserializer};

use super::{Declares, ErrShape, Next, short};
use crate::{GiveBack, Invariant, Invariants, Report};

/// The selector of how a transition's error `E` leaves the value, for machine `M`.
pub struct Back<E, M>(PhantomData<fn() -> (E, M)>);
impl<E, M> Back<E, M> {
    /// The selector.
    pub const NEW: Self = Self(PhantomData);
    /// Returns the selector for `e`'s type.
    pub fn of(_: &E) -> Self {
        Self(PhantomData)
    }
}
/// The error hands the value back (or takes it, case by case): a [`GiveBack`].
pub trait ViaGiveBack<E, M> {
    /// Returns `true`: the error is a refusal.
    fn refuses(&self) -> bool;
    /// Returns where the value goes on refusal: back to the state the error names.
    fn err_to(&self) -> ErrShape;
    /// Refuses with `e`, handing the value back when `e` kept it.
    fn refuse<S>(&self, e: E) -> Next<M, S>;
}
impl<E: GiveBack, M: Declares<E::Value>> ViaGiveBack<E, M> for &&Back<E, M> {
    fn refuses(&self) -> bool {
        true
    }
    fn err_to(&self) -> ErrShape {
        ErrShape::Back(M::INDEX)
    }
    fn refuse<S>(&self, e: E) -> Next<M, S> {
        match e.give_back() {
            (Some(v), r) => Next::Refused(M::from(v), Box::new(r)),
            (None, r) => Next::Consumed(Box::new(r)),
        }
    }
}
/// The error consumes the value.
pub trait ViaConsumed<E, M> {
    /// Returns `true`: the error is a refusal.
    fn refuses(&self) -> bool;
    /// Returns where the value goes on refusal: nowhere, the error consumed it.
    fn err_to(&self) -> ErrShape;
    /// Refuses with `e`; the value is gone.
    fn refuse<S>(&self, e: E) -> Next<M, S>;
}
impl<E: Report + 'static, M> ViaConsumed<E, M> for &Back<E, M> {
    fn refuses(&self) -> bool {
        true
    }
    fn err_to(&self) -> ErrShape {
        ErrShape::Consumed
    }
    fn refuse<S>(&self, e: E) -> Next<M, S> {
        Next::Consumed(Box::new(e))
    }
}
/// The error neither reports nor hands the value back: the method is not a verb.
pub trait NoRefusal<E, M> {
    /// Returns `false`: the error is no refusal a verb may make.
    fn refuses(&self) -> bool;
    /// Returns [`ErrShape::Never`]; no verb asks it.
    fn err_to(&self) -> ErrShape;
    /// Stands in for [`ViaGiveBack::refuse`] on a method that is not a verb.
    ///
    /// # Panics
    ///
    /// Always: the load refuses such a step before this runs.
    fn refuse<S>(&self, e: E) -> Next<M, S>;
}
impl<E, M> NoRefusal<E, M> for Back<E, M> {
    fn refuses(&self) -> bool {
        false
    }
    fn err_to(&self) -> ErrShape {
        ErrShape::Never
    }
    fn refuse<S>(&self, _: E) -> Next<M, S> {
        unreachable!("not a verb: its refusal neither reports nor hands the value back")
    }
}

/// The error hands the value back in a state the machine declares: [`Back::back_here`] holds.
pub trait HandsBackHere<E, M> {
    /// Returns `true`: the refusal hands the value back where the walk can follow it.
    fn back_here(&self) -> bool;
}
impl<E: GiveBack, M: Declares<E::Value>> HandsBackHere<E, M> for &&Back<E, M> {
    fn back_here(&self) -> bool {
        true
    }
}
/// The error is a [`GiveBack`] whose value is not the state its transition was called on: the
/// method is not a verb.
pub trait GiveBackElsewhere<E, M> {
    /// Returns `false`: the refusal hands the value back to a state the machine does not declare.
    fn back_here(&self) -> bool;
}
impl<E: GiveBack, M> GiveBackElsewhere<E, M> for &Back<E, M> {
    fn back_here(&self) -> bool {
        false
    }
}
/// The error hands nothing back: other conditions decide.
pub trait NotElsewhere<E, M> {
    /// Returns `true`: a refusal that hands nothing back hands nothing elsewhere.
    fn back_here(&self) -> bool;
}
impl<E, M> NotElsewhere<E, M> for Back<E, M> {
    fn back_here(&self) -> bool {
        true
    }
}

/// The selector of state `T`'s own `Invariants`, or none.
pub struct InvOf<T>(PhantomData<fn() -> T>);
impl<T> InvOf<T> {
    /// The selector.
    pub const NEW: Self = Self(PhantomData);
}
/// The state has invariants.
pub trait ViaInv<T: 'static> {
    /// Returns the state's invariants table.
    fn table(&self) -> &'static [Invariant<T>];
}
impl<T: Invariants> ViaInv<T> for &InvOf<T> {
    fn table(&self) -> &'static [Invariant<T>] {
        T::INVARIANTS
    }
}
/// The state has none.
pub trait NoInv<T: 'static> {
    /// Returns an empty invariants table.
    fn table(&self) -> &'static [Invariant<T>];
}
impl<T: 'static> NoInv<T> for InvOf<T> {
    fn table(&self) -> &'static [Invariant<T>] {
        &[]
    }
}

/// The selector of how `sut:` builds the first state `T`.
pub struct Start<T>(PhantomData<fn() -> T>);
impl<T> Start<T> {
    /// The selector.
    pub const NEW: Self = Self(PhantomData);
}
/// The first state is built through its own `Deserialize`.
pub trait ViaStart<T> {
    /// Builds the first state from `sut:`.
    ///
    /// # Errors
    ///
    /// Returns the state's `Deserialize` error when `sut:` does not read as `T`.
    fn start<'de, D: Deserializer<'de>>(&self, d: D, machine: &str) -> Result<T, D::Error>;
}
impl<T: DeserializeOwned> ViaStart<T> for &Start<T> {
    fn start<'de, D: Deserializer<'de>>(&self, d: D, _: &str) -> Result<T, D::Error> {
        T::deserialize(d)
    }
}
/// The first state has no `Deserialize`: the start is built in code.
pub trait NoStart<T> {
    /// Refuses `sut:`, naming the door: the start is built in code and passed with `.with_sut`.
    ///
    /// # Errors
    ///
    /// Always returns `D`'s error: the first state has no `Deserialize`.
    fn start<'de, D: Deserializer<'de>>(&self, d: D, machine: &str) -> Result<T, D::Error>;
}
impl<T> NoStart<T> for Start<T> {
    fn start<'de, D: Deserializer<'de>>(&self, _: D, machine: &str) -> Result<T, D::Error> {
        Err(de::Error::custom(format!(
            "`sut:` builds {machine}'s first declared state, `{}`, through its `Deserialize`, which it does not have: build the start in code and pass it with `.with_sut(start)`",
            short(type_name::<T>())
        )))
    }
}
