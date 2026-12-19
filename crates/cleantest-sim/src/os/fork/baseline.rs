//! `fork_with`'s precondition: no thread runs beside the caller but the main thread.
//!
//! A forked child is a copy of its process with one thread, the caller's: every lock another
//! thread held at the fork stays held in the child for ever (std's thread registry and output
//! locks, a `OnceLock` mid-`init`, the SUT's own mutexes). A harness runs a test on a thread of
//! its own while its main thread waits holding nothing (libtest at one test at a time, nextest),
//! so the caller and the main thread are the baseline every test has; any other thread is one
//! the test, the SUT or a sibling test started, and the fork is refused before it is made.

#[cfg(test)]
use core::cell::Cell;
use core::{fmt, time::Duration};
#[cfg(test)]
use std::thread_local;
use std::{thread, time::Instant, vec::Vec};

use forkserver::{CensusError, Thread, other_threads};
use thiserror::Error;

/// Why `fork_with` refused to fork.
#[derive(Debug, Error)]
pub(crate) enum BaselineError {
    /// Threads other than the caller and the main thread run.
    #[error(
        "`fork_with` refused: {} other thread(s) run beside the caller and the main thread ({}); a forked child would keep whatever lock each held at the fork, for ever. Run the test as `#[isolated_test]` (or under nextest, a process per test), and start no thread before the fork",
        .threads.len(),
        Names(.threads)
    )]
    Threads {
        /// The other threads, by id and name.
        threads: Vec<Thread>,
    },
    /// The threads could not be listed.
    #[error("`fork_with` could not check this process's threads: {0}")]
    Census(#[source] CensusError),
}

/// Threads as `1234 "spx-quoter", 1235 ""`, the first [`NAMED`] of them, then how many more.
struct Names<'a>(&'a [Thread]);

/// The most threads a refusal names one by one.
const NAMED: usize = 8;

impl fmt::Display for Names<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, t) in self.0.iter().take(NAMED).enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{} {:?}", t.tid, t.name)?;
        }
        if self.0.len() > NAMED {
            write!(f, " and {} more", self.0.len() - NAMED)?;
        }
        Ok(())
    }
}

/// How long a refusal waits for the other threads to be gone: a thread the test has just joined
/// has woken its joiner but may still be listed until the kernel has finished its exit.
const SETTLE: Duration = Duration::from_millis(100);

/// Checks that no thread runs beside the caller but the main thread.
pub(crate) fn check() -> Result<(), BaselineError> {
    #[cfg(test)]
    if ANY_THREADS.with(Cell::get) {
        return Ok(());
    }
    let deadline = Instant::now() + SETTLE;
    loop {
        let threads = other_threads().map_err(BaselineError::Census)?;
        if threads.is_empty() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(BaselineError::Threads { threads });
        }
        thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(test)]
thread_local! {
    /// Set, this thread's forks skip the check: the crate's tests of the locks a fork holds,
    /// which need a sibling thread holding one at the fork.
    pub(crate) static ANY_THREADS: Cell<bool> = const { Cell::new(false) };
}
