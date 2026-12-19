//! `Invariants`: a type's named checks, run after every step.

use thiserror::Error;

use crate::Detail;

/// A named check: `false` means broken, with the reason written to the [`Detail`].
pub type Invariant<T> = (&'static str, fn(&T, Detail<'_>) -> bool);

/// The properties a type keeps after every operation, by name. Production calls `verify`; a
/// scenario names them in `invariants:`. This is the one table: `#[sut]` reads it.
pub trait Invariants: 'static {
    /// Every invariant, named after the property it checks.
    const INVARIANTS: &'static [Invariant<Self>];
    /// Checks every invariant in order, writing the first broken one's reason to `why`.
    ///
    /// # Errors
    ///
    /// [`BrokenInvariant`] naming the first invariant that does not hold.
    fn verify(&self, why: Detail<'_>) -> Result<(), BrokenInvariant> {
        for &(name, check) in Self::INVARIANTS {
            if !check(self, why) {
                return Err(BrokenInvariant { name });
            }
        }
        Ok(())
    }
}

/// The invariant [`Invariants::verify`] found broken, by its name in the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("invariant `{name}` does not hold")]
#[non_exhaustive]
pub struct BrokenInvariant {
    /// The invariant's name, as its table lists it.
    pub name: &'static str,
}
