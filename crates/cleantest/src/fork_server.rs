//! The fork server's start, in every test binary that links `cleantest` and holds an
//! `#[isolated_test]`: a constructor that runs before `main`, while the binary has one thread.
//! It declines in a process that runs tests where they stand: a world's child, an isolated test's
//! re-exec'd child, and a test under nextest. Declining starts no server, but `enable!` installs
//! childsafe's fork handlers either way, so every `fork` in a test binary that links `cleantest`
//! runs them.
//!
//! `cleantest` is a dev-dependency only, so no production binary holds this constructor.

use cleantest_contract::__private::{isolated::wants_server, name_command};

use crate::failure::reproduce;

/// What the constructor asks first, so the runner's one other start is made here: it names the
/// command a sweep's failure replays with, for a sweep of worlds that names no scenario.
fn at_start() -> bool {
    name_command(|test| reproduce(test).0);
    wants_server()
}

cleantest_contract::__private::forkserver::enable!(when = at_start);
