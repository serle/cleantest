//! Children: the test's own verbs in a second process, joined to the same world.
//!
//! ```text
//!  test process                                   child (the same test binary, exec'd)
//!  w.child("creator").park_at(SITE).spawn(create)
//!    reserve a clock slot (Free → Running, gen+1)
//!    write its arm word (epoch 1, or 0)
//!    make rings/creator.out, peers/creator.yaml
//!    exec from the world thread  ───────────────►  PR_SET_PDEATHSIG; the parent's pidfd
//!                                                   joins: clock, waits, host, its ring
//!                                                   runs create(w); each world call an arrival
//!  returns, parked at SITE  ◄──── P record ───────  parks on its own record at SITE
//!  creator.kill()  ─── SIGKILL through the pidfd ─► dies; the slot goes Gone
//! ```
//!
//! In a seeded run the child is a [`Resident`]: a process inside the run, with a world of its own
//! on the same machine. The same handle, [`Child`], serves both.
//!
//! A model checker tried parks, releases, re-arms and kills in every order: time never moves while
//! a child runs, a parked thread stays parked until it is released, the test's release and kill
//! always return, and a park fires at exactly the arrival it was armed for.

use crate::SimWorld;
use cleantest_report::Report;

mod blocks;
mod builder;
mod child;
mod faults;
mod handle;
mod limits;
mod outcome;
mod plain;
mod resident;
mod side;
mod spawn;
pub(crate) mod waits;
mod wire;

pub(crate) use cleantest_process::{Record, RingFile, exit_now, kill_self, sys};

pub(crate) use self::blocks::Blocks;
pub use self::builder::{ChildBuilder, IntoPoint};
pub use self::child::{Child, ChildState};
pub(crate) use self::handle::{Handle, model_pid};
pub(crate) use self::limits::{clock_refusal, no_slot, wait_refusal};
pub use self::outcome::ChildOutcome;
pub(crate) use self::outcome::signal_name;
pub(crate) use self::resident::Resident;
pub(crate) use self::side::{ChildSide, Descriptor, ParkAt, verb_entry};
pub use self::wire::ChildValue;
pub use self::wire::encode as report_bytes;
pub(crate) use self::wire::encode as wire_encode;

/// A child's entry: a free function marked `#[verb]`, `fn name(w: SimWorld) -> R`, which
/// `w.child(..).spawn(name)` runs in a second process joined to the same world.
///
/// `#[verb]` writes the implementation: a closure cannot be one, since a closure cannot cross an
/// `exec`.
///
/// ```ignore
/// use cleantest::prelude::*;
///
/// #[verb]
/// fn publish(w: SimWorld) -> Result<(), std::io::Error> {
///     w.fs().write("/book/spx", "4800")
/// }
///
/// let w = SimWorld::new();
/// let child = w.child("publisher").spawn(publish);
/// expect(&child.wait()).is("exited: { Ok: null }");
/// ```
pub trait Verb: Copy + 'static {
    /// libtest's name of the verb's hidden test: the module path without the crate's name, then
    /// `__verb_<fn>` (`scenarios::__verb_create`; `__verb_create` at a test crate's root).
    const ENTRY: &'static str;
    /// What the verb returns, reported back to the test.
    type Out: Report;
    /// Runs the verb on the child's world.
    fn run(world: SimWorld) -> Self::Out;
}

/// Returns libtest's name of a verb's test from its full path (`board::scenarios::__verb_create`
/// gives `scenarios::__verb_create`): the path without its first segment, the crate's name.
#[doc(hidden)]
#[must_use]
pub const fn verb_test_name(full: &'static str) -> &'static str {
    let b = full.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b':' && b[i + 1] == b':' {
            return full.split_at(i + 2).1;
        }
        i += 1;
    }
    full
}
