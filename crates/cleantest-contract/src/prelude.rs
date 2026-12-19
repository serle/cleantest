//! What a SUT's code imports: `use cleantest_contract::prelude::*;`.
//!
//! The workspace has one other prelude, the umbrella crate's, for tests; this one is here because
//! production code depends on `cleantest-contract` alone and cannot reach the umbrella's. The
//! world's traits are worldports' own prelude, `use worldports::prelude::*;`.

#[cfg(feature = "alloc")]
pub use crate::Matcher;
#[cfg(feature = "serde")]
pub use crate::Sut;
pub use crate::{Capability, Detail, Invariant, Invariants, PodFields, Report};
#[cfg(feature = "derive")]
pub use crate::{invariants, sut, verb};
