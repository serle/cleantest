//! The real time a thread of a run had for itself: what it ran, and what it was blocked for, but
//! not what it waited for a processor. The watchdog ends a run by it, so that on a machine with
//! more work than processors a thread that gets no turn is not taken for one that is stuck.
//!
//! ```text
//!   the wall   ├── runs ──┼── waits for a processor ──┼── runs ──┼── blocked in the kernel ──┤
//!   its own    ├──────────┤                           ├──────────┴───────────────────────────┤
//! ```

use core::time::Duration;
use std::{
    format, fs,
    sync::{MutexGuard, PoisonError},
    time::Instant,
    vec::Vec,
};

use super::{Shared, Tid};
use crate::sched::core::Core;
use cleantest_process::kernel::gettid;

/// How much time of its own a thread that passed no point for the watchdog's bound is given
/// before it is said to be stuck.
const CONFIRMED: Duration = Duration::from_millis(300);

/// A thread that has passed no point for the watchdog's bound, from the moment that was seen.
pub(super) struct Suspect {
    thread: Option<i32>,
    since: Instant,
    queued: Duration,
}

impl Suspect {
    fn new(thread: Option<i32>) -> Self {
        Self {
            thread,
            since: Instant::now(),
            queued: queued(thread),
        }
    }
    /// The time of its own it had since.
    fn had(&self) -> Duration {
        let waited = queued(self.thread).saturating_sub(self.queued);
        self.since.elapsed().saturating_sub(waited)
    }
}

/// How long `thread` of this process has waited for a processor in its life; nothing where the
/// kernel does not say, so that its own time is the wall's.
fn queued(thread: Option<i32>) -> Duration {
    let said = thread.and_then(|tid| fs::read_to_string(format!("/proc/self/task/{tid}/schedstat")).ok());
    // Nanoseconds run, nanoseconds waited for a processor, turns on one.
    let waited = said.and_then(|text| text.split_whitespace().nth(1)?.parse().ok());
    Duration::from_nanos(waited.unwrap_or(0))
}

impl Shared {
    fn kernel_ids(&self) -> MutexGuard<'_, Vec<(Tid, i32)>> {
        self.kernel_ids.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// The calling thread is the run's thread `me`: the watchdog finds its times by its number in
    /// the kernel.
    pub(super) fn runs_as(&self, me: Tid) {
        self.kernel_ids().push((me, gettid()));
    }
    /// Whether the token's holder, which passed no point for `bound`, is stuck: it had time of
    /// its own since `suspect` was first noted here, and still passed none.
    pub(super) fn is_stuck(&self, core: &Core, suspect: &mut Option<Suspect>, bound: Duration) -> bool {
        let holder = core.runs();
        let thread = self.kernel_ids().iter().find(|(t, _)| Some(*t) == holder).map(|(_, tid)| *tid);
        suspect.get_or_insert_with(|| Suspect::new(thread)).had() >= bound.min(CONFIRMED)
    }
}

#[cfg(test)]
mod tests {
    use core::{hint, mem, time::Duration};
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread,
        time::Instant,
    };

    use super::{Suspect, gettid};

    /// Keeps the calling thread on processor `cpu`.
    fn stay_on(cpu: usize) {
        // SAFETY: an all-zero set is the empty one.
        let mut set: libc::cpu_set_t = unsafe { mem::zeroed() };
        // SAFETY: the number came from the kernel, and is inside the set.
        unsafe { libc::CPU_SET(cpu, &mut set) };
        // SAFETY: the set lives through the call, and its size is given.
        assert_eq!(unsafe { libc::sched_setaffinity(0, size_of::<libc::cpu_set_t>(), &raw const set) }, 0);
    }

    /// A blocked thread's time is its own; of two that share one processor, each waits for the
    /// other, and that is no time of its own.
    #[test]
    #[cfg_attr(miri, ignore = "reads /proc and places threads")]
    fn time_blocked_is_a_threads_own_and_time_queued_is_not() {
        let (tell, told) = mpsc::channel();
        let (end, ended) = mpsc::channel::<()>();
        let blocked = thread::spawn({
            let tell = tell.clone();
            move || {
                tell.send(gettid()).expect("heard");
                let _ = ended.recv();
            }
        });
        let blocked_one = Suspect::new(Some(told.recv().expect("told")));
        // SAFETY: the call takes nothing and changes nothing.
        let cpu = usize::try_from(unsafe { libc::sched_getcpu() }).expect("a processor");
        let over = Arc::new(AtomicBool::new(false));
        let pair = [(); 2].map(|()| {
            let (tell, over) = (tell.clone(), Arc::clone(&over));
            thread::spawn(move || {
                stay_on(cpu);
                tell.send(gettid()).expect("heard");
                while !over.load(Ordering::Relaxed) {
                    hint::spin_loop();
                }
            })
        });
        let one = Suspect::new(Some(told.recv().expect("told")));
        let until = Instant::now() + Duration::from_secs(20);
        while one.since.elapsed().saturating_sub(one.had()) < Duration::from_millis(5) {
            assert!(Instant::now() < until, "two threads on one processor never waited for each other");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(blocked_one.had() >= Duration::from_millis(5), "the blocked thread had {:?}", blocked_one.had());
        over.store(true, Ordering::Relaxed);
        drop(end);
        for thread in pair.into_iter().chain([blocked]) {
            thread.join().expect("joined");
        }
    }
}
