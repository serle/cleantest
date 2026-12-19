//! What the test's thread waits for, on the run's own time: it is on no machine, so it has no
//! machine's clock.

use core::{net::SocketAddr, time::Duration};
use std::{
    format,
    panic::Location,
    string::String,
    sync::{Arc, PoisonError},
    vec::Vec,
};

use super::{SimCluster, now, sweep::fail_steps};
use crate::{clock::RunTime, os::children::Resident, sched::run};

impl SimCluster {
    /// Lets `time` pass for all machines: the test's thread sleeps, and the programs run.
    ///
    /// The time is the run's own. A machine whose clock drifts measures a little more or less.
    ///
    /// # Panics
    ///
    /// On a thread of no run.
    pub fn sleep(&self, time: Duration) {
        run::block_until(after(time), "cluster.sleep", &|| false);
    }

    /// Waits until a program takes calls at `at`: until a TCP socket listens there, or a UDP one is
    /// bound there. A socket of `0.0.0.0` takes them at every address of its machine.
    ///
    /// # Panics
    ///
    /// When none does `within` that time, which is the run's own: the test fails, and the report
    /// says what runs on the machine that has the address.
    #[track_caller]
    pub fn wait_until_listening(&self, at: SocketAddr, within: Duration) {
        let heard = || self.worlds.iter().any(|w| w.kernel().network().listens(at));
        if !run::block_until(after(within), "cluster.wait_until_listening", &heard) {
            let why = format!("nothing listens on {at} after {within:?}: {}", self.who_runs(at));
            fail_steps(Location::caller(), &why);
        }
    }

    /// What runs on the machine with the address of `at`.
    fn who_runs(&self, at: SocketAddr) -> String {
        let Some(machine) = self.addresses.iter().position(|all| all.iter().any(|a| a.0 == at.ip())) else {
            return format!("no machine has the address {}", at.ip());
        };
        let name = &self.names[machine];
        let programs = self.programs[machine].lock().unwrap_or_else(PoisonError::into_inner);
        let shown = |p: &Arc<Resident>| match p.ended() {
            None => format!("`{}` runs", p.name()),
            Some(how) => format!("`{}` has ended: {how:?}", p.name()),
        };
        match programs.is_empty() {
            true => format!("no program was started on `{name}`"),
            false => format!("on `{name}` {}", programs.iter().map(shown).collect::<Vec<_>>().join(", ")),
        }
    }
}

/// The run's instant `time` from now.
fn after(time: Duration) -> RunTime {
    RunTime::at(now().saturating_add(u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)))
}
