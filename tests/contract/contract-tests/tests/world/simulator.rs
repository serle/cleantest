//! worldports' simulator-only cases, run on the test world as a simulator (`SimSeam`): each
//! case runs a program under many seeds, replays schedules, and reads how each run ended.
//!
//! A run here is in the test's own process. The cases that need a run in a process of its own
//! (a call the trap stops, a fault, a fork, a thread blocked outside the world that must be
//! passed over) are listed with the reason.

use cleantest_contract::scheduled::{SimSeam, TimeRule};
use worldports::conformance as cases;

/// One test per case the simulator serves in this process: each sweeps its own seeds.
macro_rules! served {
    ($($case:ident),* $(,)?) => { served! { SimSeam::new() => $($case),* } };
    ($sim:expr => $($case:ident),* $(,)?) => {$(
        #[test]
        #[cfg_attr(miri, ignore = "real files, threads and system calls")]
        fn $case() {
            if let Err(breach) = cases::$case(&$sim) {
                panic!("{breach}");
            }
        }
    )*};
}

served! {
    threads_sim_deadlock,
    sim_replay,
    threads_sim_cycle_backoff,
    threads_sim_lost_wake_timeout,
    threads_sim_spin_fair,
    threads_sim_handshake,
    threads_sim_tas_spinner,
    threads_sim_cached_wait,
    threads_sim_event,
}

// Their programs poll for ever, so each seed costs the whole of the bound that ends it, twice with
// its replay: a thread that hints is reported after `stuck_after` spin points, one that does not
// after `max_unyielding` points of any kind. Both are counts, so the report comes as soon on a busy
// machine; left at its default, the second would let the watchdog's real time end the run first.
served! {
    SimSeam::with_rule(TimeRule { stuck_after: 20_000, max_unyielding: 200_000, ..TimeRule::default() }) =>
    sim_bounded_report,
    threads_sim_livelock,
}

/// Slow by design: 200 seeds, each a wait of 1 ms beside a blocked thread that reads the clock,
/// which the timing rule passes in 49 steps of 10,000 polls each.
mod slow {
    use super::{SimSeam, cases};

    served! { threads_sim_second_look }
}

/// The cases that need a run in a process of its own, each with what it needs.
const NEEDS_A_RUN_PROCESS: [(&str, &str); 6] = [
    (
        "threads_sim_blocked_outside",
        "a thread blocked outside the world on a lock another of the run's threads holds must be passed over, so the holder runs on; here it is reported after the watchdog's bound",
    ),
    ("threads_sim_fork_refused", "a fork is refused by the trap of a run process"),
    ("sim_trap", "a call the world does not own is stopped by the trap of a run process"),
    ("sim_trap_answers", "the identity calls are answered by the trap's listener"),
    ("sim_trap_fault", "a fault ends a run process, and its parent reads the signal"),
    ("sim_inputs_replay", "the inputs a run reads from outside (the time-stamp counter, the vDSO) fault to the trap"),
];

/// The cases left are the ones listed with their reason: eighteen in all with the twelve served.
#[test]
fn the_cases_not_run_are_listed_with_what_each_needs() {
    assert_eq!(NEEDS_A_RUN_PROCESS.len() + 12, 18);
    for (name, why) in NEEDS_A_RUN_PROCESS {
        println!("  {name}: not run: {why}");
    }
}
