//! The end of one process of a run: each of its threads stops where it stands and is gone, with
//! no destructor run, as `SIGKILL` and `exit_group` stop a process's threads.
//!
//! ```text
//!   the holder kills process 2 ─► Core: its threads have ended ─► their gates are posted
//!   each of them               ─► passes its gate, sees that, and leaves by a raw `exit`
//!   the holder                 ─► goes on once all have left: none runs program code again
//! ```
//!
//! What a thread held on its stack and its heap stays in memory until the test process ends.

use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::{sync::Arc, thread};

use cleantest_process::exit_thread;

use super::{Next, Shared, Tid, here, with_core};
use crate::world::keys;

/// What a run of several processes asks of its threads.
#[derive(Default)]
pub(super) struct Several {
    /// Whether it ever had a second: all that a run of one looks at.
    are: AtomicBool,
    /// The killed threads that have left.
    left: AtomicUsize,
}

impl Shared {
    /// The calling thread `me` was let through its gate: it leaves for good if it was killed as it
    /// waited, and else keeps to its own process's memory, which may be told apart only now.
    pub(super) fn let_through(&self, me: Tid) {
        if !self.several.are.load(Ordering::Acquire) {
            return;
        }
        if self.core().has_ended(me) {
            self.several.left.fetch_add(1, Ordering::Release);
            exit_thread();
        }
        keys::keep_to_own();
    }
}

/// Tells the run that it has a second process.
pub(crate) fn now_several() {
    if let Some((shared, _)) = here() {
        shared.several.are.store(true, Ordering::Release);
        keys::keep_to_own();
    }
}

/// Stops every thread at home in process `home` but the calling one, and waits until each has
/// left. Nothing off a run, or once the run is over: its threads unwind then.
///
/// The wait is short. A process is part of a run on simulated time alone, where a thread gives the
/// token up only at its gate; one that blocks outside the world holds it, so nobody runs to kill
/// its process, and the watchdog stops the run and names it.
pub(crate) fn kill_process(home: u64) {
    let Some((shared, me)) = here() else { return };
    if shared.over.load(Ordering::Acquire) {
        return;
    }
    let killed = shared.core().kill(home, me);
    if killed.is_empty() {
        return;
    }
    let all = shared.several.left.load(Ordering::Acquire) + killed.len();
    for t in killed {
        shared.gate(t).post();
    }
    while shared.several.left.load(Ordering::Acquire) < all {
        thread::yield_now();
    }
}

/// Ends the calling thread where it stands and gives the token on. Returns only off a run, or
/// once the run is over.
pub(crate) fn leave() {
    let Some((shared, me)) = here() else { return };
    if shared.over.load(Ordering::Acquire) {
        return;
    }
    let next = shared.core().end(me);
    match next {
        Next::Run(t) => shared.gate(t).post(),
        Next::Idle => shared.idled(),
        Next::Stop => shared.stop(),
    }
    drop::<Arc<Shared>>(shared);
    exit_thread()
}

/// Dooms process `home`: at the `nth` scheduling point its threads pass from here (from 1),
/// `act` runs on the thread that passes it, before the point.
pub(crate) fn doom(home: u64, nth: u64, act: Arc<dyn Fn() + Send + Sync>) {
    with_core(|core, _| core.doom(home, nth, act));
}
