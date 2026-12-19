//! A `SimClock` on a scheduled run: the scheduler moves time, and the clock follows it.
//!
//! The run's threads wait in the scheduler, never on the clock; what stays on the clock is the
//! timers of async tasks, which the scheduler asks for and fires as time reaches them.

use std::sync::atomic::Ordering;

use worldports::Timestamp;

use super::{SimClock, timeline::Kind};
use crate::sched::{
    core::Events,
    place::{Fired, MachineId},
    run,
};

/// A clock's timers, as a scheduled run's events.
pub(crate) struct ClockEvents(pub(crate) SimClock);

impl Events for ClockEvents {
    fn next(&self) -> Option<u64> {
        self.0.lock().timers.iter().map(|t| t.at.as_nanos()).min()
    }
    fn fire(&mut self, now: u64) -> Fired {
        let now = Timestamp::from_nanos(now);
        let mut fired = 0;
        loop {
            let mut tl = self.0.lock();
            if now > tl.now {
                tl.now = now;
            }
            let Some(i) = tl.timers.iter().enumerate().filter(|(_, t)| t.at <= now).min_by_key(|(_, t)| t.key()).map(|(i, _)| i) else {
                return Fired::on(MachineId::NONE, fired);
            };
            let timer = tl.timers.remove(i);
            timer.fired.store(true, Ordering::Release);
            drop(tl);
            if let Kind::Task(Some(waker), _) = timer.kind {
                run::firing(|| waker.wake());
            }
            self.0.0.cv.notify_all();
            fired += 1;
        }
    }
}
