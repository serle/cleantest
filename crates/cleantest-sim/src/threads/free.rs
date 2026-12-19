//! A test world's threads off a scheduled run. Each is a real thread, `Host`'s own (`LibcThreads`)
//! over [`SimKernel`], which the world's clock counts from before it runs: an `advance` waits
//! for it to park on the clock or finish, and its joiner parks on the clock while it waits. The
//! locks, the condition variables and the barriers are `Host`'s, unchanged.

use core::{fmt, num::NonZeroUsize};
use std::{io, string::String, sync::Arc, thread};

use worldports::{Leak, Threads, Timestamp};
use worldports_host::{LibcJoinHandle, LibcThreads};

use crate::{
    SimClock,
    clock::Joined,
    os::{SimKernel, SimOs},
};

/// The threads under a test world's `Threads`: `Host`'s, over the world's kernel.
pub(super) type Inner = LibcThreads<SimClock, SimKernel>;

/// A test's threads off a scheduled run: real ones, each counted by the world's clock from its
/// start.
#[derive(Clone)]
pub(crate) struct FreeThreads {
    inner: Inner,
    clock: SimClock,
}

impl FreeThreads {
    pub(crate) fn new(os: &SimOs) -> Self {
        Self {
            inner: LibcThreads::with_kernel(os.clock().clone(), os.kernel().clone()),
            clock: os.clock().clone(),
        }
    }
}

/// A thread [`FreeThreads`] started, to be joined: its joiner parks on the world's clock until
/// the thread has finished, so an `advance` does not wait for the joiner.
pub(crate) struct FreeJoinHandle<R> {
    inner: LibcJoinHandle<R, SimKernel>,
    done: Arc<Joined>,
    label: String,
}

impl<R> fmt::Debug for FreeJoinHandle<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimJoinHandle").field("thread", &self.label).finish_non_exhaustive()
    }
}

impl<R> Leak for FreeJoinHandle<R> {
    fn leak(self) {
        self.inner.leak();
    }
}

impl Threads for FreeThreads {
    type JoinHandle<R: Send + 'static> = FreeJoinHandle<R>;
    type Thread = <Inner as Threads>::Thread;
    type Atomic<V: worldports::Word> = <Inner as Threads>::Atomic<V>;
    type AtomicBool = <Inner as Threads>::AtomicBool;
    type AtomicPtr<T: 'static> = <Inner as Threads>::AtomicPtr<T>;
    type Mutex<T: Send> = <Inner as Threads>::Mutex<T>;
    type MutexGuard<'a, T: Send + 'a> = <Inner as Threads>::MutexGuard<'a, T>;
    type Condvar = <Inner as Threads>::Condvar;
    type Barrier = <Inner as Threads>::Barrier;

    #[track_caller]
    fn spawn<F, R>(&self, name: &str, f: F) -> io::Result<FreeJoinHandle<R>>
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        let counted = self.clock.count_thread();
        let done = counted.joined();
        let label = counted.label((!name.is_empty()).then_some(name));
        // The body holds the count: dropped unrun (the thread never started), it gives it up.
        struct Unstarted(Option<crate::clock::Counted>);
        impl Drop for Unstarted {
            fn drop(&mut self) {
                if let Some(counted) = self.0.take() {
                    counted.abandon();
                }
            }
        }
        let mut body = Unstarted(Some(counted));
        let inner = self.inner.spawn(name, move || match body.0.take() {
            Some(counted) => counted.run(f),
            None => unreachable!("a thread's body runs once"),
        })?;
        Ok(FreeJoinHandle { inner, done, label })
    }
    fn thread_of<R: Send + 'static>(&self, h: &FreeJoinHandle<R>) -> Self::Thread {
        self.inner.thread_of(&h.inner)
    }
    fn current(&self) -> Self::Thread {
        self.inner.current()
    }
    #[track_caller]
    fn join<R: Send + 'static>(&self, h: &mut FreeJoinHandle<R>) -> io::Result<Option<thread::Result<R>>> {
        if !self.clock.join_wait(&h.done, &h.label, Some(Timestamp::ZERO)) {
            return Ok(None);
        }
        // Its body has ended: what is left of the thread ends without the clock.
        self.inner.join_by(&mut h.inner, Timestamp::MAX)
    }
    #[track_caller]
    fn join_by<R: Send + 'static>(&self, h: &mut FreeJoinHandle<R>, deadline: Timestamp) -> io::Result<Option<thread::Result<R>>> {
        let deadline = (deadline != Timestamp::MAX).then_some(deadline);
        if !self.clock.join_wait(&h.done, &h.label, deadline) {
            return Ok(None);
        }
        // Its body has ended: what is left of the thread ends without the clock.
        self.inner.join_by(&mut h.inner, Timestamp::MAX)
    }
    #[track_caller]
    fn park_by(&self, deadline: Timestamp) -> Option<()> {
        self.inner.park_by(deadline)
    }
    #[track_caller]
    fn unpark(&self, t: &Self::Thread) {
        self.inner.unpark(t);
    }
    #[track_caller]
    fn yield_now(&self) {
        self.inner.yield_now();
    }
    fn spin_hint(&self) {
        self.inner.spin_hint();
    }
    fn idle_hint(&self) {
        self.inner.idle_hint();
    }
    fn mutex<T: Send>(&self, value: T) -> Self::Mutex<T> {
        self.inner.mutex(value)
    }
    #[track_caller]
    fn lock<'a, T: Send + 'a>(&self, m: &'a Self::Mutex<T>) -> Option<Self::MutexGuard<'a, T>> {
        self.inner.lock(m)
    }
    #[track_caller]
    fn lock_by<'a, T: Send + 'a>(&self, m: &'a Self::Mutex<T>, deadline: Timestamp) -> Option<Self::MutexGuard<'a, T>> {
        self.inner.lock_by(m, deadline)
    }
    fn condvar(&self) -> Self::Condvar {
        self.inner.condvar()
    }
    #[track_caller]
    fn condvar_wait_by<'a, T: Send + 'a>(&self, cv: &Self::Condvar, guard: Self::MutexGuard<'a, T>, deadline: Timestamp) -> Option<Self::MutexGuard<'a, T>> {
        self.inner.condvar_wait_by(cv, guard, deadline)
    }
    #[track_caller]
    fn condvar_notify_one(&self, cv: &Self::Condvar) {
        self.inner.condvar_notify_one(cv);
    }
    #[track_caller]
    fn condvar_notify_all(&self, cv: &Self::Condvar) {
        self.inner.condvar_notify_all(cv);
    }
    fn barrier(&self, n: NonZeroUsize) -> Self::Barrier {
        self.inner.barrier(n)
    }
    #[track_caller]
    fn barrier_wait_by(&self, b: &Self::Barrier, deadline: Timestamp) -> Option<bool> {
        self.inner.barrier_wait_by(b, deadline)
    }
}
