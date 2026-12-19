//! The words a thread waits on by name, and what it read there.

use core::{
    mem,
    sync::atomic::{AtomicU32, AtomicU64, Ordering},
};
use std::vec::Vec;

use worldports::Watched;

/// A word, and the value a thread saw in it.
#[derive(Debug)]
enum Seen<'a> {
    U32(&'a AtomicU32, u32),
    U64(&'a AtomicU64, u64),
}

/// What a thread saw in the words it waits on.
#[derive(Debug)]
pub(crate) struct Words<'a>(Vec<Seen<'a>>);

impl<'a> Words<'a> {
    /// Reads `watched`. `None` when there is none, or one of them is a device's register: a read of
    /// that may do something, so only the thread that waits on it reads it.
    pub(crate) fn read(watched: &[Watched<'a>]) -> Option<Self> {
        if watched.is_empty() {
            return None;
        }
        let read = |word: &Watched<'a>| match *word {
            Watched::U32(w) => Some(Seen::U32(w, w.load(Ordering::Acquire))),
            Watched::U64(w) => Some(Seen::U64(w, w.load(Ordering::Acquire))),
            _ => None,
        };
        watched.iter().map(read).collect::<Option<_>>().map(Self)
    }
    /// Whether any of the words holds another value now.
    pub(super) fn differ(&self) -> bool {
        self.0.iter().any(|seen| match seen {
            Seen::U32(w, was) => w.load(Ordering::Acquire) != *was,
            Seen::U64(w, was) => w.load(Ordering::Acquire) != *was,
        })
    }
    /// The same words, for the scheduler to keep while their thread is blocked.
    ///
    /// # Safety
    ///
    /// What this returns is dropped before the words' borrow ends.
    pub(super) unsafe fn kept(self) -> Words<'static> {
        // SAFETY: the two types differ in the lifetime alone, which the caller answers for.
        unsafe { mem::transmute::<Self, Words<'static>>(self) }
    }
}
