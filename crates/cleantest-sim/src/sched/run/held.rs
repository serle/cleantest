//! The scheduler's state, held by one thread.

use core::ops::{Deref, DerefMut};
use std::sync::MutexGuard;

use crate::{alloc_depth::AllOpen, sched::core::Core};

/// The lock on a run's scheduler. While a thread has it every process's memory is open to it:
/// what any thread waits for is looked at here, and the parts' events move bytes here.
pub(super) struct Held<'a> {
    // Declared first: the lock is let go of before the memory closes.
    core: MutexGuard<'a, Core>,
    _open: AllOpen,
}

impl<'a> Held<'a> {
    pub(super) fn new(core: MutexGuard<'a, Core>) -> Self {
        Self { core, _open: AllOpen::new() }
    }
}

impl Deref for Held<'_> {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}

impl DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut Core {
        &mut self.core
    }
}
