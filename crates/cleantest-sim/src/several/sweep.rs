//! The same machines under many seeds, as a test of one machine has.

use core::sync::atomic::{AtomicU64, Ordering};
use std::{
    boxed::Box,
    format,
    io::{self, Write as _},
    mem,
    panic::{self, AssertUnwindSafe, Location},
    string::String,
    sync::{Arc, PoisonError},
    thread,
    vec::Vec,
};

use cleantest_process::panic_text;
use worldports::Signal;

use super::{ClusterDecl, SimCluster};
use crate::{
    TestId, WorldError,
    sched::run::{self, Unwound},
    scheduled::{Sweep, made, sweep_over, test_name},
};

/// The machines of one run, which end with it.
struct Ending {
    cluster: SimCluster,
    seed: Arc<AtomicU64>,
}

impl Drop for Ending {
    fn drop(&mut self) {
        let failed = thread::panicking();
        // A run that was stopped has told of its threads, and not of the program that left them
        // waiting.
        for untold in self.cluster.failures() {
            drop(writeln!(io::stderr(), "cleantest: {untold}"));
        }
        let late = self.cluster.end(failed);
        let seed = self.seed.load(Ordering::Relaxed);
        assert!(failed || late.is_empty(), "cleantest: seed {seed:#x}: the end checks found, by machine: {late:#?}");
    }
}

/// Runs `steps` over the machines that `declare` declares, once for each of `seeds` seeds.
///
/// Each run has new machines. The test fails at the first that does not finish, as in
/// [`SimWorld::each_seed`](crate::SimWorld::each_seed): with the seed and the command that replays
/// it, and under the same variables. A program that panicked or returned an `Err` fails its run,
/// whether or not the steps waited for it, and so does what the end of a machine finds. The programs
/// that still run when the steps return are killed.
///
/// Both are functions that capture nothing: what a run needs it makes itself.
///
/// ```
/// use std::time::Duration;
///
/// use cleantest_sim::several::{ClusterDecl, LinkDecl, MachineDecl, each_seed};
/// use worldports::{Net, World};
///
/// fn pair() -> ClusterDecl {
///     ClusterDecl {
///         machines: vec![MachineDecl::named("feed"), MachineDecl::named("desk")],
///         links: vec![LinkDecl::cable("feed", "desk")],
///         ..ClusterDecl::default()
///     }
/// }
///
/// each_seed(20, pair, |c| {
///     let desk = c.machine("desk").at(7000);
///     c.start("desk", "main", move |w| w.net().udp_bind(desk, &[]).map(drop));
///     c.start("feed", "main", move |w| {
///         let socket = w.net().udp_bind("0.0.0.0:0".parse().expect("an address"), &[])?;
///         w.net().send_to(&socket, b"SPX 6000", desk).map(drop)
///     });
///     c.sleep(Duration::from_millis(1));
/// });
/// ```
///
/// # Panics
///
/// When the machines are refused; and as [`SimWorld::each_seed`](crate::SimWorld::each_seed).
#[track_caller]
pub fn each_seed(seeds: u64, declare: fn() -> ClusterDecl, steps: fn(SimCluster)) {
    sweep(&Sweep::seeds(seeds), declare, steps);
}

/// As [`each_seed`], with the sweep's settings.
///
/// # Panics
///
/// As [`each_seed`].
#[track_caller]
pub fn sweep(sweep: &Sweep, declare: impl Fn() -> ClusterDecl, steps: fn(SimCluster)) {
    if let Err(e) = try_sweep(sweep, declare, steps) {
        panic!("the machines are refused: {e}");
    }
}

/// As [`sweep`], and returns why the machines cannot be built, before a seed runs.
///
/// # Errors
///
/// The refusal of the declaration.
#[track_caller]
pub(crate) fn try_sweep(sweep: &Sweep, declare: impl Fn() -> ClusterDecl, steps: fn(SimCluster)) -> Result<(), WorldError> {
    let id = TestId::new(&test_name().unwrap_or_else(|| String::from("several")), None);
    let build = || SimCluster::build(declare(), &id);
    let first = made(&mut || build())?;
    let names = first.names().to_vec();
    let mut first = Some(first);
    sweep_over(sweep, &names, steps as usize, || {
        let cluster = first.take().map_or_else(build, Ok);
        let cluster = cluster.unwrap_or_else(|e| panic!("the machines of one seed were built, and the next ones' are refused: {e}"));
        let seed = Arc::new(AtomicU64::new(0));
        let ending = Ending {
            cluster: cluster.clone(),
            seed: Arc::clone(&seed),
        };
        let body: Box<dyn FnOnce() + Send> = Box::new(move || {
            seed.store(run::with_core(|core, _| core.seed()).unwrap_or(0), Ordering::Relaxed);
            cluster.attach();
            cluster.take_steps(steps);
        });
        (ending, body)
    });
    Ok(())
}

impl SimCluster {
    /// Takes the steps, kills what they leave running, and fails if they or a program failed.
    fn take_steps(&self, steps: fn(Self)) {
        let ended = panic::catch_unwind(AssertUnwindSafe(|| steps(self.clone())));
        if ended.as_ref().is_err_and(|e| e.is::<Unwound>()) {
            panic::resume_unwind(Box::new(Unwound));
        }
        let mut failed = self.failures().join("\n");
        match ended {
            Ok(()) if failed.is_empty() => return self.stop_programs(),
            Err(own) if failed.is_empty() => panic::resume_unwind(own),
            Err(own) => failed.push_str(&format!("\nand the steps then failed: {}", panic_text(&*own))),
            Ok(()) => {}
        }
        // The sweep prints it.
        panic::resume_unwind(Box::new(failed));
    }

    /// Takes out how each program that failed did.
    fn failures(&self) -> Vec<String> {
        mem::take(&mut *self.failures.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Kills every program that still runs: a server's has no end of its own.
    fn stop_programs(&self) {
        for programs in &*self.programs {
            // A kill is a step of the run, at which another thread may ask for the lock.
            let running = programs.lock().unwrap_or_else(PoisonError::into_inner).clone();
            running.iter().filter(|p| p.ended().is_none()).for_each(|p| p.signal(Signal::KILL));
        }
    }
}

/// Fails the steps at `at`, whose sweep prints `why`.
pub(super) fn fail_steps(at: &Location<'_>, why: &str) -> ! {
    panic::resume_unwind(Box::new(format!("failed at {at}:\n{why}")))
}
