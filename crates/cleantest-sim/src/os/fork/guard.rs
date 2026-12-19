//! The parent's world in a forked child: refused at its first use, before any of its locks.
//!
//! A child `fork_with` forked has a copy of every lock of the parent's world, each in whatever
//! state another parent thread left it at the fork: one held there is held for ever. The child
//! runs on the world prepared for it, so it never needs the parent's; each world records the
//! process's fork generation it belongs to, and every door, arrival and journal write compares
//! it with the process's own, which the child moves on as its first step.

use core::{
    panic::Location,
    sync::atomic::{AtomicU32, Ordering},
};
use std::sync::Arc;

use worldports::ForkGuard;

use super::ending;
use crate::Process;

/// The forks this process is removed from its test process by: 0 in the test process, moved on
/// by one in a forked child, first thing.
static FORK_GENERATION: AtomicU32 = AtomicU32::new(0);

/// The fork generations a world may be used in: one atomic load and a compare at each use.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WorldGeneration {
    generation: u32,
    /// The child's generation too, for the world a fork prepares: the parent builds and drops
    /// it, the child runs on it. For every other world, `generation` again.
    or_child: u32,
}

/// The use of a world in a process it does not belong to: the parent's world, reached in a
/// child `fork_with` forked.
#[derive(Debug, thiserror::Error)]
#[error(
    "`{door}` on the parent's world, in a child `fork_with` forked: the child runs on the world its closure is given (`|w| ..`), never on the parent's, whose locks another thread may have held at the fork"
)]
pub(crate) struct ParentWorldInChild {
    /// The door or call the child used.
    pub(crate) door: &'static str,
}

impl WorldGeneration {
    /// A guard for a world this process uses.
    pub(crate) fn here() -> Self {
        let generation = FORK_GENERATION.load(Ordering::Relaxed);
        Self { generation, or_child: generation }
    }
    /// A guard for the world a fork prepares for its child: this process's generation, where the
    /// parent builds and drops its copy, and the one the child moves to.
    pub(crate) fn for_child() -> Self {
        let generation = FORK_GENERATION.load(Ordering::Relaxed);
        Self {
            generation,
            or_child: generation.wrapping_add(1),
        }
    }
    /// The forked child's first step: from here, a world of the parent's generation is refused.
    pub(crate) fn forked() {
        FORK_GENERATION.fetch_add(1, Ordering::Relaxed);
    }
    /// Whether the guarded world is this process's.
    pub(crate) fn is_here(self) -> bool {
        // Relaxed: as in `check`.
        let now = FORK_GENERATION.load(Ordering::Relaxed);
        now == self.generation || now == self.or_child
    }
    /// Refuses a world of another fork generation, naming `door`.
    ///
    /// # Panics
    ///
    /// In a forked child, on the parent's world, with [`ParentWorldInChild`].
    #[track_caller]
    #[inline]
    pub(crate) fn check(self, door: &'static str) {
        // Relaxed: the generation changes only in the one thread a fork leaves in the child,
        // before it runs anything else, so every later load in that thread sees it.
        let now = FORK_GENERATION.load(Ordering::Relaxed);
        if now != self.generation && now != self.or_child {
            refuse(door);
        }
    }
}

/// A test world's fork guard, reading forked in a forked copy of the process that made it.
///
/// It reads forked in a child that goes on with a copy of this world, or once this process is a
/// child `fork_with` forked, the way the production guard reads a real fork: an object the system
/// under test built in the parent and moved into a `fork_with` closure reads forked in the child.
#[derive(Clone, Debug)]
pub struct SimForkGuard {
    world: Arc<AtomicU32>,
    born_world: u32,
    born_process: u32,
}

impl SimForkGuard {
    pub(crate) fn new(process: &Process) -> Self {
        Self::of(&process.forks)
    }
    /// A guard of the process now running the world that `forks` counts the forks of.
    pub(crate) fn of(forks: &Arc<AtomicU32>) -> Self {
        Self {
            world: Arc::clone(forks),
            born_world: forks.load(Ordering::Acquire),
            born_process: FORK_GENERATION.load(Ordering::Relaxed),
        }
    }
}

impl ForkGuard for SimForkGuard {
    #[inline]
    fn is_forked(&self) -> bool {
        // Relaxed on the process generation: as `WorldGeneration::check`, it changes only in the
        // one thread a fork leaves in the child, before that thread runs anything else.
        self.world.load(Ordering::Acquire) != self.born_world || FORK_GENERATION.load(Ordering::Relaxed) != self.born_process
    }
}

/// Returns whether this process is a child `fork_with` forked.
pub(crate) fn in_forked_child() -> bool {
    FORK_GENERATION.load(Ordering::Relaxed) > 0
}

/// In a forked child (the only process where a world's generation can differ from the
/// process's), the refusal ends the child down its ring, with no unwind and no std hook; in any
/// other, it panics.
#[cold]
#[track_caller]
fn refuse(door: &'static str) -> ! {
    if in_forked_child() {
        ending::refuse(format_args!("{}", ParentWorldInChild { door }), Location::caller());
    }
    panic!("{}", ParentWorldInChild { door })
}
