//! A fork whose child goes on with a copy of the world itself, as a program that forks does:
//! what the program holds is in the child too, and every handle the host refuses in a forked
//! child answers `Forked` there. The conformance suite's fork cases run through it; a test's own
//! child is `fork_with`'s, whose world is made for it.
//!
//! ```text
//!  parent: reserve the child's PID ─ take the process's locks and this world's
//!  fork()  ─► parent: release; bind the PID; wait for the child's end
//!             child:  the world moves on one fork (its guards read forked); it takes the
//!                     child's PID; signals start with no subscription; the libraries' state is
//!                     told it is a child's; release; run `f`; _exit with its answer
//! ```

use core::{panic::AssertUnwindSafe, sync::atomic::Ordering, time::Duration};
use std::{
    io,
    os::fd::{AsFd as _, AsRawFd as _},
    panic,
    time::Instant,
};

use worldports::{ExitStatus, Pid, Signal};

use super::{EXIT_PANICKED, hold_process_locks};
use crate::{SimWorld, os::children::exit_now, sched::run};
use cleantest_process::kernel as raw;

/// The longest a child's closure may take, in real time.
const LONGEST: Duration = Duration::from_secs(60);

impl SimWorld {
    /// Forks the process, runs `f` in the child on its copy of this world, and answers how the
    /// child ended: `f`'s value as its exit status, 101 for a panic. The calling thread waits.
    ///
    /// Other threads of the program may run, as in any fork: the child does not have them. One
    /// may wait in a call of this world; none may be inside a call that changes a ring, a socket
    /// or a poller, whose own lock the child would find taken.
    ///
    /// # Errors
    ///
    /// As `fork(2)`; `Unsupported` in a scheduled run and while the world has a plugged card or
    /// live device memory, which a child's copy would share; `TimedOut` for a child killed after
    /// a minute.
    #[doc(hidden)]
    pub fn fork_copy(&self, f: &mut dyn FnMut() -> i32) -> io::Result<ExitStatus> {
        let process = self.process();
        process.journal.guard().check("fork_copy");
        let refused = |why: &str| Err(io::Error::new(io::ErrorKind::Unsupported, why));
        if run::scheduled() || process.machine.clock.is_machine() {
            return refused("a scheduled run forks nothing: its threads are the scheduler's");
        }
        if process.machine.memories.live().is_some() || process.machine.cards.has_card() {
            return refused("a card and device memory are the machine's, not a process's to copy");
        }
        let model = process.machine.pid_reserve("a forked copy")?;
        let me = process.state().gettid();
        let pid = {
            let statics = hold_process_locks();
            let world = (
                process.children.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
                process.library.hold_for_fork(),
                process.signals.hold_for_fork(),
                process.model(),
                process.journal.hold_for_fork(),
                process.machine.clock.hold_for_fork(),
            );
            // SAFETY: glibc's `fork()`, so the child's TID and robust list are its own; the child
            // runs only `child` below and `_exit`s, never returning into the caller.
            let pid = unsafe { libc::fork() };
            if pid == 0 {
                drop((statics, world));
                self.child_of_copy(model, me, f);
            }
            pid
        };
        if pid < 0 {
            let failed = io::Error::last_os_error();
            process.machine.pid_exit(model);
            return Err(failed);
        }
        process.machine.pid_bind(model, pid);
        let ended = reaped(pid);
        process.machine.pid_exit(model);
        ended
    }
    /// The child: its copy of the world becomes a forked child's, then `f` runs.
    fn child_of_copy(&self, model: u32, me: Pid, f: &mut dyn FnMut() -> i32) -> ! {
        let process = self.process();
        process.forks.fetch_add(1, Ordering::AcqRel);
        process.machine.clock.fork_here();
        process.model().became(model, me);
        process.signals.fork_here(me.as_raw(), model.cast_signed());
        process.library.fork_here();
        process.started.clear();
        match panic::catch_unwind(AssertUnwindSafe(f)) {
            Ok(status) => exit_now(status & 0xFF),
            Err(_) => exit_now(EXIT_PANICKED),
        }
    }
}

/// Waits for `pid`, this process's own child, and reaps it.
fn reaped(pid: i32) -> io::Result<ExitStatus> {
    let pidfd = raw::pidfd_open(pid)?;
    let until = Instant::now() + LONGEST;
    loop {
        let mut one = [libc::pollfd {
            fd: pidfd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        }];
        let left = until.saturating_duration_since(Instant::now());
        match raw::poll(&mut one, Some(left)) {
            Ok(0) => break,
            Ok(_) => {
                return worldports_host::Kernel::waitid(&worldports_host::Linux, pidfd.as_fd())?.ok_or_else(|| io::Error::other("a child that ended has no status"));
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    raw::kill(pid, Signal::KILL)?;
    Err(io::Error::new(io::ErrorKind::TimedOut, "the forked child ran past a minute and was killed"))
}
