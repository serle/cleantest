//! `WorldError`: why a world cannot be built from its declaration.

use std::{boxed::Box, io, string::String};

use thiserror::Error;

use super::HostDeclError;

/// Why a world cannot be built from its declaration, naming the key at fault.
///
/// A world is built once, before the test's body runs, so every variant is a load error: the
/// runner prints it and the test fails without running.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum WorldError {
    /// A key's value is refused: it does not parse, breaks a rule of its part, or names
    /// something the world does not have.
    #[error("{key}: {why}")]
    Refused {
        /// The key, from `world.` down (`world.faults.fs.read[1].fail`).
        key: String,
        /// What is wrong with its value, and how to write it.
        why: String,
    },
    /// A key inside a part that cleantest keeps and does not read: it would be ignored, so it is
    /// refused.
    #[error("`world.{path}` is not read: it {what}, and cleantest has no {lacks}; leave it out")]
    LaterKey {
        /// The key, under `world.`.
        path: &'static str,
        /// What it would do.
        what: &'static str,
        /// What the world lacks to do it.
        lacks: &'static str,
    },
    /// An environment variable cleantest keeps and does not read is set: it would be ignored, so
    /// the run is refused.
    #[error("`{var}` is set, and cleantest does not read it: unset it")]
    LaterEnv {
        /// The variable.
        var: &'static str,
    },
    /// The world of one of several machines is refused.
    #[error("machine `{machine}`: {error}")]
    Machine {
        /// The machine's name.
        machine: String,
        /// Why its world cannot be built.
        #[source]
        error: Box<Self>,
    },
    /// `world.host:` is refused.
    #[error(transparent)]
    Host(#[from] HostDeclError),
    /// A file or directory the declaration asks for cannot be made.
    #[error("{what}: {error}")]
    Io {
        /// What was being made, under its key (a file of `world.fs.files`).
        what: String,
        /// The filesystem's answer.
        error: io::Error,
    },
}

/// A refused value of `key`.
pub(crate) fn refused(key: impl Into<String>, why: impl Into<String>) -> WorldError {
    WorldError::Refused { key: key.into(), why: why.into() }
}
