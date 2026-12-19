//! A child that runs a plain function: one that takes no world and needs no `#[verb]`.

use cleantest_process::plain::request;

use super::{Child, ChildBuilder, side::plain_host};
use crate::sched::run;

/// What stands for a verb's entry where a child runs a plain function: no test has the name, so
/// the harness would run none.
const PLAIN: &str = "plain function";

impl ChildBuilder<'_> {
    /// Starts the child running the plain function `f`, which is given no world and needs no
    /// attribute, and returns its handle: for a function that only needs a process of its own.
    /// The child is a child of this world in everything else; its outcome is `exited: null` once
    /// `f` returns, or its panic.
    ///
    /// `f` runs before the binary's `main` would, on the process's first thread, with the
    /// binary's other constructors done. A closure that captures nothing is a plain function too.
    ///
    /// ```ignore
    /// fn fill_the_book() {
    ///     desk::book::open("/dev/shm/spx").expect("the book").fill(4800);
    /// }
    /// let child = w.child("filler").run(fill_the_book);
    /// expect(&child.wait()).is("exited: null");
    /// ```
    ///
    /// # Panics
    ///
    /// As [`spawn`](Self::spawn), but for an armed point: a function with no world arrives at none;
    /// and in a seeded run.
    #[track_caller]
    pub fn run(mut self, f: fn()) -> Child {
        let name = self.name.clone();
        if let Some((point, _)) = &self.arm {
            panic!("child `{name}`: it is armed to park at `{point}`, and a plain function has no world to arrive there in: run a `#[verb]` with `spawn`");
        }
        assert!(
            !run::simulated(),
            "child `{name}`: a plain function has no world, so the seed could order nothing it does: run a `#[verb]` with `spawn`"
        );
        self.start(PLAIN, Some(request(plain_host, f))).unwrap_or_else(|e| panic!("child `{name}`: {e}")).into()
    }
}
