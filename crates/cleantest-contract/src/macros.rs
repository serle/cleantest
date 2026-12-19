//! The gates: `macro_rules!` pairs, one definition under the `sim` feature and one under its
//! negation, exported at the crate root.
//!
//! The expansions of `#[sut]` (and, with the world, of `sites!` and `catalogue!`) put
//! everything a test build adds inside a gate, never a `cfg` of their own: a `cfg` in an
//! expansion reads the features of the crate the expansion lands in, while a gate reads
//! `cleantest-contract`' own `sim`, which only `cleantest` (a dev-dependency) turns on. A
//! production build therefore compiles none of it. A crate with test-only code of its own copies
//! the `__sim!` pair under its own name and its own `sim` feature.

/// Keeps its tokens: this build has the test world (feature `sim`).
#[cfg(feature = "sim")]
#[doc(hidden)]
#[macro_export]
macro_rules! __sim {
    ($($t:tt)*) => { $($t)* };
}
/// Drops its tokens: a production build, without the test world.
#[cfg(not(feature = "sim"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __sim {
    ($($t:tt)*) => {};
}

/// What `#[sut]` writes in a test build (feature `sim`): the item given and everything that
/// scripts it, written by the proc macro `__sut_expand!`.
///
/// `#[sut]`'s front passes three groups: the item with its marks removed, the attribute's
/// arguments, and the item as given.
#[cfg(feature = "sim")]
#[doc(hidden)]
#[macro_export]
macro_rules! __scripted {
    ([$($item:tt)*] [$($attr:tt)*] [$($given:tt)*]) => { $crate::__sut_expand! { [$($attr)*] $($given)* } };
}
/// What `#[sut]` writes in a production build: the item as written and nothing else, so no step
/// enum, dispatch or typestate machine is compiled.
#[cfg(not(feature = "sim"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __scripted {
    ([$($item:tt)*] [$($attr:tt)*] [$($given:tt)*]) => { $($item)* };
}

/// What a free `#[verb]` writes in a test build (feature `sim`): the child's entry, its `Verb`
/// struct and its hidden test.
#[cfg(feature = "sim")]
#[doc(hidden)]
#[macro_export]
macro_rules! __verb_gate {
    ([$($item:tt)*] [$($entry:tt)*]) => { $($entry)* };
}
/// What a free `#[verb]` writes in a production build: the function as written.
#[cfg(not(feature = "sim"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __verb_gate {
    ([$($item:tt)*] [$($entry:tt)*]) => { $($item)* };
}
