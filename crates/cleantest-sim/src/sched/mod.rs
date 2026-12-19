//! The scheduler of a scheduled test world: real threads that run one at a time, the next one
//! drawn from the run's seed at every scheduling point, on a clock the scheduler moves.

pub(crate) mod core;
pub(crate) mod place;
pub(crate) mod rule;
pub(crate) mod run;
pub(crate) mod schedule;
pub(crate) mod signal;
mod tids;
pub(crate) mod timing;
pub(crate) mod words;
