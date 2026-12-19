//! A program of a machine: its start, its end, and what it said when it failed.

use core::fmt;
use std::{
    boxed::Box,
    format, io,
    panic::{self, AssertUnwindSafe},
    sync::{Arc, PoisonError, atomic::Ordering},
};

use cleantest_report::Report;
use worldports::{Pid, Signal};

use super::{SimCluster, last_words};
use crate::{
    ChildOutcome, ChildValue, SimWorld, WorldError,
    os::children::{Resident, report_bytes},
    sched::run::Unwound,
};

impl SimCluster {
    /// Starts `main` as the program `program` on `machine`: a process of its own, whose world is
    /// the machine's and whose main thread runs `main`.
    ///
    /// `main` is a function or a closure, and returns whatever reports itself, as a `#[verb]` does:
    /// nothing, a number, a `Result`. [`Program::wait`] hands it over. The run fails if `main`
    /// panics or returns an `Err`, whether or not anybody waits for it.
    ///
    /// # Panics
    ///
    /// When there is no such machine, and for what [`try_start`](Self::try_start) refuses.
    #[track_caller]
    pub fn start<R: Report>(&self, machine: &str, program: &str, main: impl FnOnce(SimWorld) -> R + Send + 'static) -> Program {
        match self.try_start(machine, program, main) {
            Ok(program) => program,
            Err(e) => panic!("{e}"),
        }
    }

    /// As [`start`](Self::start), and returns what it refuses.
    ///
    /// # Errors
    ///
    /// When a program of that name still runs there, when the machine is down or has no PID left, or
    /// when the host starts no thread.
    ///
    /// # Panics
    ///
    /// When there is no such machine.
    #[track_caller]
    pub fn try_start<R: Report>(&self, machine: &str, program: &str, main: impl FnOnce(SimWorld) -> R + Send + 'static) -> Result<Program, WorldError> {
        assert!(self.attached.load(Ordering::Relaxed), "`{program}` starts in a run, and the machines have joined none");
        let world = self.machine(machine).world();
        let its = &world.process().machine;
        let started = if its.clock.off_since().is_some() {
            Err(io::Error::other("the machine is down"))
        } else {
            its.starts(program);
            let failures = Arc::clone(&self.failures);
            let whole = format!("{machine}/{program}");
            let fails = move |how: &str| {
                let told = format!("the program `{whole}` {how}");
                failures.lock().unwrap_or_else(PoisonError::into_inner).push(told);
            };
            let body = move |w| {
                last_words::listen();
                match panic::catch_unwind(AssertUnwindSafe(|| report_bytes(&main(w)))) {
                    Ok(bytes) => {
                        last_words::print_unused();
                        if let Some(e) = ChildValue::decode(bytes.clone()).and_then(|v| v.err()) {
                            fails(&format!("returned Err: {e:?}"));
                        }
                        bytes
                    }
                    Err(payload) => {
                        if !payload.is::<Unwound>() {
                            fails(&last_words::of(&*payload));
                        }
                        // The panic was told, so no hook runs again.
                        panic::resume_unwind(payload)
                    }
                }
            };
            Resident::start(world.child(program), program, Box::new(body))
        };
        if let Ok(program) = &started {
            let programs = &self.programs[self.place(machine)];
            programs.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::clone(program));
        }
        started.map(Program).map_err(|error| WorldError::Io {
            what: format!("the program `{program}` on machine `{machine}`"),
            error,
        })
    }
}

/// A program of a machine: one process, from its start to its end. A clone is the same program, and
/// letting go of it ends nothing.
#[derive(Clone)]
pub struct Program(Arc<Resident>);

impl fmt::Debug for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Program").field(&self.name()).finish()
    }
}

impl Program {
    /// Returns its name on its machine.
    #[must_use]
    pub fn name(&self) -> &str {
        self.0.name()
    }
    /// Waits until it has ended and returns how it did. A panic of its is not the caller's: the
    /// sweep fails the run for it.
    ///
    /// # Panics
    ///
    /// When its world's end checks found something.
    #[track_caller]
    pub fn wait(&self) -> ChildOutcome {
        self.0.wait()
    }
    /// Waits until it has ended, and returns what its `main` returned.
    ///
    /// # Panics
    ///
    /// As [`wait`](Self::wait), and when it did not return: it panicked or was killed.
    #[track_caller]
    pub fn value(&self) -> ChildValue {
        match self.wait() {
            ChildOutcome::Exited(value) => value,
            other => panic!("`value()` of the program `{}`, which did not return: {:?}", self.name(), other),
        }
    }
    /// Returns how it ended, if it has.
    #[must_use]
    pub fn ended(&self) -> Option<ChildOutcome> {
        self.0.ended()
    }
    /// Returns its PID on its machine.
    #[must_use]
    pub fn pid(&self) -> Pid {
        self.0.pid()
    }
    /// Kills it with `SIGKILL`, where it stands: no destructor of its runs. Nothing, once it has
    /// ended.
    pub fn kill(&self) {
        self.signal(Signal::KILL);
    }
    /// Sends it `signal`. Nothing, once it has ended.
    ///
    /// # Panics
    ///
    /// For a stop signal: a stopped program would hold the world's clock.
    #[track_caller]
    pub fn signal(&self, signal: Signal) {
        self.0.signal(signal);
    }
}
