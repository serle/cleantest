//! Simulated C libraries: what a crate writes to stand in for a library file.
//!
//! A block says what it simulates, each fake is handed a [`Provider`], and [`answer`] gives an
//! unannounced call the count, the fault and the journal line an announced one has.
//!
//! ```text
//!  library_calls! { "libtoy.so.1": [Open, Read] }     the catalogue: entries, codes, conventions
//!  #[fake(entry = Open)] extern "C" fn toy_open(e: &Provider<'_>, ..) -> ..
//!  library_fakes! { name: PROVIDERS, "libtoy.so.1": { fakes: [toy_open] }, calls: [CALLS] }
//!
//!  scenario  libraries: { libtoy.so.1: {} }  ──▶  loader ──symbol──▶ toy_open ──▶ answer::<Open>
//!                                                                                   │ count, fault, journal
//!                                                                                   ▼
//!                                                                       the fake's body, with `e`
//! ```

mod answer;
pub mod conformance;
mod frames;
mod handle;
mod libraries;
mod linked;
mod refusal;
#[doc(hidden)]
pub mod rows;
mod served;
mod state;
mod thread;

use core::fmt;
use std::{borrow::ToOwned, ffi::CString, string::String};

pub use cleantest_macros::{fake, library_fakes};

#[doc(hidden)]
pub use self::answer::MadeByDefault;
#[cfg(test)]
pub(crate) use self::frames::HOOK_PANICS;
#[cfg(feature = "sites")]
#[doc(hidden)]
pub use self::linked::PROVIDERS;
#[doc(hidden)]
pub use self::linked::{hand_over, host_path, probe, probe_crate, probe_names};
pub use self::{
    answer::{Answer, ByDefault, With, answer},
    handle::{Provider, WorldClock},
    rows::Providers,
    thread::LibraryThread,
};
pub(crate) use self::{
    frames::{enter, hold_for_fork, in_library, leave, only_world, opened, quiet, register},
    libraries::LibrariesDecl,
    linked::{call_row, card_rows, user_rows},
    refusal::Refusals,
    rows::Found,
    served::{Libraries, Served},
    state::LibraryState,
};
pub use crate::assert_fakes_conform;

/// What a block's `check:` answers for keys it accepts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Accepted {
    /// The file the library's symbols answer as mapped from, when it is not the file's own name.
    pub mapped_file: Option<CString>,
}

impl Accepted {
    /// The keys are accepted as the scenario declares them.
    #[must_use]
    pub const fn as_declared() -> Self {
        Self { mapped_file: None }
    }
    /// The keys are accepted, and the library's symbols answer as mapped from `file`.
    #[must_use]
    pub fn mapped_from(file: CString) -> Self {
        Self { mapped_file: Some(file) }
    }
}

/// Why a block's `check:` refuses a file's keys: the key, and what is wrong with it. The
/// scenario's load error names both.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{key}: {why}")]
pub struct KeysError {
    key: String,
    why: String,
}

impl KeysError {
    /// The refusal of `key`, with what is wrong with it.
    #[must_use]
    pub fn new(key: &str, why: impl fmt::Display) -> Self {
        use std::string::ToString as _;
        Self {
            key: key.to_owned(),
            why: why.to_string(),
        }
    }
    /// The key refused.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }
    /// What is wrong with it.
    #[must_use]
    pub fn why(&self) -> &str {
        &self.why
    }
}
