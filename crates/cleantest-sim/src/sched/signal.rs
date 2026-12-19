//! What a thread that sleeps until it is wanted looks at: a wake, a stop, the world's end.

use core::sync::atomic::{AtomicBool, Ordering};

/// Why such a thread went on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wanted {
    /// It was woken, once or several times since it last looked.
    Woken,
    /// It was stopped.
    Stopped,
    /// The world ended; whether a wake it never answered had come.
    Ended { woken: bool },
}

/// The flags of one such thread, set by whoever wants it.
#[derive(Debug, Default)]
pub(crate) struct Signal {
    woken: AtomicBool,
    stopped: AtomicBool,
    ended: AtomicBool,
    /// It is parked on a clock that does not count it running: who raises it counts it again.
    pub(crate) parked: AtomicBool,
}

impl Signal {
    pub(crate) fn wake(&self) {
        self.woken.store(true, Ordering::Release);
    }
    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }
    pub(crate) fn end(&self) {
        self.ended.store(true, Ordering::Release);
    }
    /// Whether no wake is answered any more.
    pub(crate) fn is_over(&self) -> bool {
        self.stopped.load(Ordering::Acquire) || self.ended.load(Ordering::Acquire)
    }
    /// Whether the thread has something to look at.
    pub(crate) fn is_up(&self) -> bool {
        self.woken.load(Ordering::Acquire) || self.is_over()
    }
    /// Takes what the thread was raised for; `None` when nothing has come.
    pub(crate) fn take(&self) -> Option<Wanted> {
        if self.stopped.load(Ordering::Acquire) {
            return Some(Wanted::Stopped);
        }
        let ended = self.ended.load(Ordering::Acquire);
        let woken = self.woken.swap(false, Ordering::AcqRel);
        match (ended, woken) {
            (true, woken) => Some(Wanted::Ended { woken }),
            (false, true) => Some(Wanted::Woken),
            (false, false) => None,
        }
    }
}
