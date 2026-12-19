//! What a test file imports.
//!
//! It names nothing googletest's prelude names (`Matcher` is `cleantest::Matcher`, `Tree` is
//! `cleantest::Tree`), so `use cleantest::prelude::*;` and `use googletest::prelude::*;` glob
//! together; the matcher constructors are `m::…`. The world's traits are worldports' own: a test
//! that calls a world's parts also writes `use worldports::prelude::*;`.

// A world typestate's door at its production world and a listed kind, `AnyPipe::<Anon>`.
pub use crate::TestWorldExt as _;
// `w.allocs()`, the world's allocation count.
pub use crate::SimWorldExt as _;
pub use crate::{
    PodFields, RealClock, Report, Scenario, ScheduledExt, Sim, SimClock, SimWorld, Sut, SutExt, each_file, expect, expect_consistently, expect_eventually, isolated_test, ledger::skip, m, sut, table,
    verb,
};
