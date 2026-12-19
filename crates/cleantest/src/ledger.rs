//! The checks a test made, and `skip(why)` with its ledger.

use core::cell::{Cell, RefCell};
use std::{env, fmt, fs, fs::OpenOptions, io::Write as _, os::unix::process::parent_id, path::PathBuf};

use crate::{failure::binary_id, support::test_or_thread};

thread_local! {
    /// Checks cleantest made on this thread (a matcher of an `expect` chain, a polled check, a
    /// table row): a scenario that declares no check of its own reads it.
    static CHECKS: Cell<u64> = const { Cell::new(0) };
}

/// Counts one check made on this thread.
pub(crate) fn note_check() {
    CHECKS.with(|c| c.set(c.get() + 1));
}

/// The checks made on this thread so far.
pub(crate) fn checks_made() -> u64 {
    // A parked scenario end may run as the thread ends, after this ledger is gone.
    CHECKS.try_with(Cell::get).unwrap_or(0)
}

thread_local! {
    /// The test that called `skip` on this thread (a test's own thread under libtest and nextest).
    static SKIPPED: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Whether this test called `skip`: a scenario is then disarmed, and any later call on one fails.
pub(crate) fn skipped() -> bool {
    let name = test_or_thread();
    SKIPPED.try_with(|s| s.borrow().as_deref() == Some(name.as_str())).unwrap_or(false)
}

/// Skips this test on this host, with the reason: `return cleantest::skip("no 2M huge pages");`.
///
/// `skip` is `#[must_use]`: a call whose `()` is not returned warns, and any scenario call after
/// it fails ("`skip()` was called without `return`"). Live scenarios are disarmed. libtest and
/// nextest have no run-time skipped state, so the test reports `ok`; the skip is written to the
/// ledger, `<target>/cleantest/skips/<run>.tsv` (binary, test, kind, reason), which the skips lane reads,
/// and `CLEANTEST_SKIPS=fail` makes a skip a failure.
///
/// ```
/// fn needs_huge_pages() {
///     if std::env::var_os("CLEANTEST_DOC_HAS_2M_PAGES").is_none() {
///         return cleantest::skip("no 2M huge pages");
///     }
///     // … the test body
/// }
/// # needs_huge_pages();
/// ```
///
/// # Panics
///
/// Under `CLEANTEST_SKIPS=fail`: the skip fails the test.
#[track_caller]
#[expect(clippy::must_use_unit, reason = "the `()` is returned from the test, so a forgotten `return` warns")]
#[must_use = "`return` it: `return cleantest::skip(\"why\");`, or the test goes on and fails at its next scenario call"]
pub fn skip(why: impl fmt::Display) {
    SKIPPED.with(|s| *s.borrow_mut() = Some(test_or_thread()));
    record_skip("skip", &why.to_string());
}

/// Writes a skip to the ledger (or fail under `CLEANTEST_SKIPS=fail`).
pub(crate) fn record_skip(kind: &str, why: &str) {
    if env::var("CLEANTEST_SKIPS").as_deref() == Ok("fail") {
        panic!("{}: skipped ({why}), and CLEANTEST_SKIPS=fail", test_or_thread());
    }
    record_line(kind, why);
}

/// Writes one line of `kind` to the run's ledger: a skip, or a run-level signal that is no skip
/// (a generated batch's `labels`), which `CLEANTEST_SKIPS=fail` leaves alone.
pub(crate) fn record_line(kind: &str, why: &str) {
    let name = test_or_thread();
    if let Some(dir) = ledger_dir() {
        let run = env::var("NEXTEST_RUN_ID").unwrap_or_else(|_| format!("cargo-test-{}", parent_id()));
        // The ledger is best-effort: when the directory cannot be made, the open below fails
        // too and the line is not written, and the skips lane reports the missing ledger.
        let _ = fs::create_dir_all(&dir);
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(dir.join(format!("{run}.tsv"))) {
            // One write of the whole line: tests of one binary append to one file at once, and
            // an O_APPEND write of a line is not interleaved with another's. A failed write is
            // dropped for the reason the directory's is.
            let _ = f.write_all(format!("{}\t{name}\t{kind}\t{why}\n", binary_id()).as_bytes());
        }
    }
}

/// `<target>/cleantest/skips`: the target directory is the nearest ancestor of the test binary
/// holding cargo's `CACHEDIR.TAG`.
pub(super) fn ledger_dir() -> Option<PathBuf> {
    let exe = env::current_exe().ok()?;
    let target = exe.ancestors().find(|d| d.join("CACHEDIR.TAG").is_file())?;
    Some(target.join("cleantest").join("skips"))
}
