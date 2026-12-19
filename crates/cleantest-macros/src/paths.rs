//! The path generated code names the traits crate by, known from the crate the macro was
//! reached through: each macro has one entry `cleantest-contract` re-exports and one `cleantest`
//! re-exports, so no manifest is read.

use std::cell::Cell;

use syn::{Path, parse_quote};

/// The crate a macro was reached through.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Via {
    /// `cleantest-contract`, a production crate's dependency.
    Contract,
    /// `cleantest`, a test crate's one dev-dependency.
    Cleantest,
}

std::thread_local! {
    /// The crate the expansion running on this thread was reached through.
    static VIA: Cell<Via> = const { Cell::new(Via::Contract) };
}

/// Runs `expand` with the generated code naming the traits crate as reached through `via`.
pub(crate) fn via<R>(via: Via, expand: impl FnOnce() -> R) -> R {
    /// Puts the crate back even when `expand` panics: rustc reports a macro's panic as its error
    /// and goes on expanding other macros on this thread.
    struct Restore(Via);
    impl Drop for Restore {
        fn drop(&mut self) {
            VIA.set(self.0);
        }
    }
    let _restore = Restore(VIA.replace(via));
    expand()
}

/// The crate the running expansion was reached through.
pub(crate) fn reached_via() -> Via {
    VIA.get()
}

/// The path generated code names the traits by: `::cleantest_contract` through
/// `cleantest-contract` (inside that crate too, through its `extern crate self`), and
/// `::cleantest::__traits`, the hidden re-export, through `cleantest`, so a test crate whose one
/// dev-dependency is `cleantest` derives and scripts its own types. A crate that renames the
/// dependency writes `extern crate <rename> as cleantest_contract;` at its root, so this path
/// resolves; `crate = path` (on `#[sut]` and the derives) names a re-export of the traits.
pub(crate) fn traits_path() -> Path {
    match reached_via() {
        Via::Contract => parse_quote!(::cleantest_contract),
        Via::Cleantest => parse_quote!(::cleantest::__traits),
    }
}
