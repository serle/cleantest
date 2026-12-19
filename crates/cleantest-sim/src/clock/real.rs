//! `RealClock`: the machine's clock, as a scheduled world over a real library shows it.

use core::fmt;

use worldports::{Clock, Timestamp};

use super::SimClock;

/// The clock of a [`RealClockWorld`](crate::RealClockWorld): the machine's, which nothing in a
/// test moves. A world makes it; a test names it, in `Scenario::on_clock::<RealClock>()`.
///
/// It has no `advance`: a test on it sleeps instead.
#[derive(Clone)]
pub struct RealClock(SimClock);

impl RealClock {
    /// The clock of a world whose timeline is `clock`, the machine's.
    pub(crate) const fn of(clock: SimClock) -> Self {
        Self(clock)
    }
}

impl fmt::Debug for RealClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RealClock({})", self.0.now_unobserved())
    }
}

impl Clock for RealClock {
    fn now(&self) -> Timestamp {
        Clock::now(&self.0)
    }
    fn sleep_by(&self, deadline: Timestamp) {
        Clock::sleep_by(&self.0, deadline);
    }
    fn sleep_by_async(&self, deadline: Timestamp) -> impl Future<Output = ()> + Send + use<> {
        Clock::sleep_by_async(&self.0, deadline)
    }
    fn at_monotonic(&self, nanos: u64) -> Option<Timestamp> {
        Clock::at_monotonic(&self.0, nanos)
    }
}
