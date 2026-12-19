//! Fences and sync files: a fence is signalled once, and whatever waits on it runs then; a sync
//! file is a set of fences whose descriptor reads as ready once every one is signalled.
//!
//! A sync file's descriptor is the read end of a pipe the world keeps the write end of: one byte
//! is written when its fences have all signalled, so `poll` answers it readable from then on, as
//! the kernel's sync file does. The program never reads it.

use core::{
    mem,
    sync::atomic::{AtomicUsize, Ordering},
};
use std::{
    boxed::Box,
    io,
    os::fd::{AsFd, OwnedFd},
    string::String,
    sync::{Arc, Mutex, PoisonError},
    vec::Vec,
};

use cleantest_process::kernel as raw;

/// What runs when a fence signals.
pub(crate) type Then = Box<dyn FnOnce() + Send>;

/// One fence: unsignalled until a device (or the world, for a fence no device holds) signals
/// it, and signalled for good after.
pub(crate) struct Fence {
    state: Mutex<FenceState>,
}

/// A fence's state under its lock.
struct FenceState {
    signalled: bool,
    then: Vec<Then>,
}

impl Fence {
    /// A fence already signalled: what a buffer no device touched exports.
    pub(crate) fn signalled() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FenceState { signalled: true, then: Vec::new() }),
        })
    }

    /// A fence a device will signal.
    pub(crate) fn pending() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FenceState { signalled: false, then: Vec::new() }),
        })
    }

    /// A fence that signals once every one of `fences` has: signalled now when they all are.
    pub(crate) fn all(fences: &[Arc<Self>]) -> Arc<Self> {
        if fences.iter().all(|f| f.is_signalled()) {
            return Self::signalled();
        }
        let joined = Self::pending();
        let left = Arc::new(AtomicUsize::new(fences.len()));
        for f in fences {
            let (joined, left) = (Arc::clone(&joined), Arc::clone(&left));
            f.then(move || {
                if left.fetch_sub(1, Ordering::AcqRel) == 1 {
                    joined.signal();
                }
            });
        }
        joined
    }

    /// Whether the fence has signalled.
    pub(crate) fn is_signalled(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).signalled
    }

    /// Signals the fence and runs what waited on it, outside the lock; a second signal does
    /// nothing.
    pub(crate) fn signal(&self) {
        let then = {
            let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if s.signalled {
                return;
            }
            s.signalled = true;
            mem::take(&mut s.then)
        };
        for f in then {
            f();
        }
    }

    /// Runs `f` when the fence signals, or now if it has.
    pub(crate) fn then(&self, f: impl FnOnce() + Send + 'static) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if s.signalled {
            drop(s);
            f();
        } else {
            s.then.push(Box::new(f));
        }
    }
}

/// A sync file: its name, its fences, and the pipe its readiness is shown on.
pub(crate) struct SyncFile {
    pub(crate) name: String,
    pub(crate) fences: Vec<Arc<Fence>>,
    /// Every fence of the file, joined: signalled when the file is.
    pub(crate) all: Arc<Fence>,
    /// The pipe's write end, kept open while the file lives so its reader sees no hang-up.
    _wake: Arc<OwnedFd>,
}

impl SyncFile {
    /// A sync file named `name` of `fences` (each kept once), and its descriptor: the pipe's read
    /// end, made readable when the fences have all signalled.
    pub(crate) fn new(name: String, fences: Vec<Arc<Fence>>) -> io::Result<(Arc<Self>, OwnedFd)> {
        let mut kept: Vec<Arc<Fence>> = Vec::with_capacity(fences.len());
        for f in fences {
            if !kept.iter().any(|k| Arc::ptr_eq(k, &f)) {
                kept.push(f);
            }
        }
        let (read, write) = raw::pipe()?;
        let wake = Arc::new(write);
        let all = Fence::all(&kept);
        let waker = Arc::clone(&wake);
        all.then(move || {
            // A pipe with room for a byte takes it; a full one is readable already.
            let _ = raw::write(waker.as_fd(), &[1]);
        });
        Ok((Arc::new(Self { name, fences: kept, all, _wake: wake }), read))
    }

    /// `SYNC_IOC_FILE_INFO`'s answer: the name, 1 when signalled (else 0), and the fence count.
    pub(crate) fn info(&self) -> (String, i32, u32) {
        let status = i32::from(self.all.is_signalled());
        (self.name.clone(), status, u32::try_from(self.fences.len()).unwrap_or(u32::MAX))
    }
}
