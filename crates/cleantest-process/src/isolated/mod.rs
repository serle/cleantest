//! Isolated tests: `#[isolated_test]` runs a test's body in a process of its own that has no
//! thread but the body's, so `fork_with` (and anything else that forks or needs a process to
//! itself) holds there whatever tests the harness runs beside it.
//!
//! ```text
//!  run(entry), on libtest's test thread
//!   ├─ in the re-exec'd child running this test ──► the body, its outcome to the ring, _exit
//!   ├─ under nextest (a process per test) ────────► the body, in place
//!   ├─ the fork server is on ─► a worker forked from it runs worker_main: the body, the outcome
//!   └─ otherwise ─────────────► re-exec: this binary, `--exact <name> --test-threads=1`
//!  then, for a worker or a re-exec'd child: the relay prints each line of its output (fd 1 and 2,
//!  one pipe) into libtest's capture as it comes; at its end, the ring's outcome passes or fails
//!  the test with the body's own panic text and location
//! ```
//!
//! The server itself is forktools' `forkserver`; `cleantest`'s constructor starts it in a test
//! binary that holds an isolated test, through `wants_server`.

mod fault;
mod reexec;
mod relay;
mod worker;

use core::fmt;
use std::{env, ffi::OsStr, io, os::fd::AsFd as _, process::ExitStatus, string::String};

use forkserver::{ForkError, Server, StartError, server};
use thiserror::Error;

use self::relay::{Ending, Reported, Watch};
use crate::{RingFile, WORLD_VAR, death::Death};

/// An isolated test: libtest's name for it, its body, and what runs after the body on the
/// body's thread; linked into `TESTS` by `#[isolated_test]`.
pub struct Entry {
    name: &'static str,
    body: fn(),
    epilogue: fn(),
}

impl Entry {
    /// Returns the entry for the test libtest names `name` (its module path without the crate's
    /// name), whose body is `body`. `epilogue` runs on the body's thread once the body has
    /// returned, and once more, its own panic caught, when the body panicked: what the caller
    /// must settle before the process ends.
    #[must_use]
    pub const fn new(name: &'static str, body: fn(), epilogue: fn()) -> Self {
        Self { name, body, epilogue }
    }
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry").field("name", &self.name).finish_non_exhaustive()
    }
}

/// Every isolated test of the binary, one entry each.
#[linkme::distributed_slice]
pub static TESTS: [Entry];

/// The variable nextest sets to `process-per-test`: each test already has a process of its own.
const NEXTEST_MODE: &str = "NEXTEST_EXECUTION_MODE";

/// Returns whether this process wants a fork server; `cleantest`'s constructor asks it before `main`.
///
/// It does when it holds an isolated test and is none of the processes that run tests where they
/// stand: a world's child, an isolated test's re-exec'd child, a test under nextest.
#[must_use]
pub fn wants_server() -> bool {
    !TESTS.is_empty() && !is_under_nextest() && env::var_os(WORLD_VAR).is_none() && env::var_os(reexec::TEST_VAR).is_none()
}

/// Returns whether nextest runs this process, one test to a process.
fn is_under_nextest() -> bool {
    env::var_os(NEXTEST_MODE).as_deref() == Some(OsStr::new("process-per-test"))
}

/// Why an isolated test did not pass: it ran and failed, or it could not be run.
#[derive(Debug, Error)]
enum RunError {
    /// The body panicked: its text and location, as the panic gave them.
    #[error("{0}")]
    Panicked(String),
    /// The process could not be started or watched.
    #[error("isolated test `{name}` could not be run: {source}")]
    Run {
        /// The test.
        name: &'static str,
        /// What failed.
        source: io::Error,
    },
    /// A signal ended the process.
    #[error("isolated test `{name}` {death}")]
    Signalled {
        /// The test.
        name: &'static str,
        /// The signal, the core-dump path, and the fault it reported.
        death: Death,
    },
    /// The body returned, but the process then exited with a failing status.
    #[error("isolated test `{name}`'s body returned, but its process then exited with {status}: something after the body (a destructor, an `atexit` handler) ended it")]
    ExitedFailing {
        /// The test.
        name: &'static str,
        /// How its process ended.
        status: ExitStatus,
    },
    /// The process ended without an outcome.
    #[error("isolated test `{name}` ended ({status}) without an outcome: its body ended the process, or the re-exec'd binary ran no test of that name")]
    NoOutcome {
        /// The test.
        name: &'static str,
        /// How its process ended.
        status: ExitStatus,
    },
}

/// Why the fork server did not run a test: before a worker existed (the test may be re-executed)
/// or after (it may have run, so it is not run again).
enum Unserved {
    /// No worker was forked: nothing of the body ran.
    BeforeFork(ForkError),
    /// A worker was forked, or may have been: the test fails rather than run its body twice.
    AfterFork(io::Error),
}

impl From<ForkError> for Unserved {
    /// Sorts a refused fork by whether a worker may exist, as the server's own
    /// [`ForkError::may_have_run`] answers: only a request the server never took, or refused,
    /// leaves the body unrun.
    fn from(e: ForkError) -> Self {
        if e.may_have_run() { Self::AfterFork(io::Error::other(e)) } else { Self::BeforeFork(e) }
    }
}

/// A failure planted for the tests that need one after the request was sent, or none.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Planted {
    /// The run as it is.
    Nothing,
    /// The relay fails once the worker has ended, as a relay that lost its pidfd would.
    RelayFailure,
    /// The request is sent and its worker runs to its end, then the reply is taken as improper,
    /// as when a server ends mid-exchange after forking.
    Unanswered,
}

/// Runs an isolated test's body in a process of its own and fails the test as the body did: with
/// the body's panic text and location, or how its process ended. `#[isolated_test]` calls it.
///
/// # Panics
///
/// When the body panics (with its text and location), when its process ends by a signal or
/// without an outcome, or when the process cannot be started.
#[track_caller]
pub fn run(entry: &'static Entry) {
    run_with(entry, Planted::Nothing);
}

/// Runs an isolated test as [`run`] does, with the relay failing after the fork: the test must
/// fail, its body having run once, never re-executed.
///
/// # Panics
///
/// As [`run`], and always on the fork server's path.
#[doc(hidden)]
#[track_caller]
pub fn run_relay_failing(entry: &'static Entry) {
    run_with(entry, Planted::RelayFailure);
}

/// Runs an isolated test as [`run`] does, with the fork server's reply to the request taken as
/// improper once its worker has ended: the test must fail, never re-executed, so its body runs
/// once.
///
/// # Panics
///
/// As [`run`], and always on the fork server's path.
#[doc(hidden)]
#[track_caller]
pub fn run_unanswered(entry: &'static Entry) {
    run_with(entry, Planted::Unanswered);
}

#[track_caller]
fn run_with(entry: &'static Entry, planted: Planted) {
    if let Some(ring) = reexec::child_ring(entry.name) {
        worker::run_body(entry, &ring);
    }
    if is_under_nextest() {
        (entry.body)();
        (entry.epilogue)();
        return;
    }
    let finished = match server() {
        Ok(s) => match serve(s, entry, planted) {
            Ok(f) => Ok(f),
            Err(Unserved::BeforeFork(e)) => {
                relay::note(&format_args!("isolated test `{}`: re-executed, since the fork server could not fork it: {e}", entry.name));
                reexec::run(entry)
            }
            Err(Unserved::AfterFork(e)) => Err(e),
        },
        Err(off) => {
            if !matches!(off, StartError::NotEnabled) {
                relay::note(&format_args!("isolated test `{}`: re-executed, since there is no fork server: {off}", entry.name));
            }
            reexec::run(entry)
        }
    };
    let ended = finished.map_err(|source| RunError::Run { name: entry.name, source }).and_then(|f| conclude(entry.name, f));
    if let Err(f) = ended {
        panic!("{f}");
    }
}

/// Asks the server for a worker running `entry`, and relays it to its end.
fn serve(s: &Server, entry: &'static Entry, planted: Planted) -> Result<Ending, Unserved> {
    let (ring, file) = RingFile::create_anon().map_err(|e| Unserved::BeforeFork(ForkError::Pipe(e)))?;
    let forked = s.fork(worker::worker_main, entry.name.as_bytes(), &[file.as_fd()])?;
    // The worker holds its own copy.
    drop(file);
    let ended = relay::relay(Watch::Served(forked), &ring).map_err(Unserved::AfterFork)?;
    match planted {
        Planted::Nothing => Ok(ended),
        Planted::RelayFailure => Err(Unserved::AfterFork(io::Error::other("a failure planted in the relay, after the fork"))),
        Planted::Unanswered => Err(ForkError::Unanswered(io::Error::other("a reply planted improper, after the worker ran")).into()),
    }
}

/// Passes the test, or says why it failed.
fn conclude(name: &'static str, f: Ending) -> Result<(), RunError> {
    if let Some(death) = Death::of(f.status, f.fault) {
        return Err(RunError::Signalled { name, death });
    }
    match f.reported {
        Some(Reported::Returned) if f.status.success() => Ok(()),
        Some(Reported::Returned) => Err(RunError::ExitedFailing { name, status: f.status }),
        Some(Reported::Panicked(text)) => Err(RunError::Panicked(text)),
        None => Err(RunError::NoOutcome { name, status: f.status }),
    }
}

#[cfg(test)]
mod tests {
    use std::{io, os::unix::process::ExitStatusExt as _, process::ExitStatus, string::ToString as _};

    use forkserver::ForkError;

    use super::{Ending, Reported, Unserved, conclude};

    /// Whether `e` is sorted as forking nothing, so the test may be re-executed.
    fn before_fork(e: ForkError) -> bool {
        matches!(Unserved::from(e), Unserved::BeforeFork(_))
    }

    /// The server sorts every variant (`ForkError::may_have_run`, tested in forktools); this
    /// checks that the sort decides the re-execution, one variant of each kind.
    #[test]
    fn only_a_request_that_forked_nothing_may_be_re_executed() {
        let e = || io::Error::other("SPX");
        assert!(before_fork(ForkError::Refused(e())));
        assert!(!before_fork(ForkError::Unanswered(e())));
    }

    #[test]
    fn a_body_that_returned_in_a_process_that_exited_failing_says_so() {
        let ending = Ending {
            reported: Some(Reported::Returned),
            status: ExitStatus::from_raw(7 << 8),
            fault: None,
        };
        let said = conclude("isolated::book", ending).expect_err("a failing exit").to_string();
        assert_eq!(
            said,
            "isolated test `isolated::book`'s body returned, but its process then exited with exit status: 7: something after the body (a destructor, an `atexit` handler) ended it"
        );
    }
}
