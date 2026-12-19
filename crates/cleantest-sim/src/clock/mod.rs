//! The test's clock: [`SimClock`], which moves only when the test moves it. The clock traits
//! and `Timestamp` are worldports' (`worldports::{Clock, Timestamp}`), and the process
//! clocks a production world reads are worldports-host's.

pub(crate) mod machine;
mod real;
pub(crate) mod sim;

pub use self::real::RealClock;
pub use self::sim::{ClockJoin, SimClock};
pub(crate) use self::sim::{
    Counted, Joined,
    pace::{OnMachine, RunTime},
};

/// `clock`'s timers, as a scheduled run's events.
pub(crate) fn scheduled_events(clock: SimClock) -> std::boxed::Box<dyn crate::sched::core::Events> {
    std::boxed::Box::new(sim::scheduled::ClockEvents(clock))
}
