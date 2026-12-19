//! The kernel's rows for the children `Processes` starts: the pipes are real, the children are
//! the world's scripts, and each has a descriptor that turns readable when it ends.

use std::{
    format, io,
    os::fd::{AsFd as _, BorrowedFd, OwnedFd},
    sync::Arc,
};

use worldports::{ExitStatus, Pgid, Pid, ProcessGroup, Signal, SocketKind, Timestamp};
use worldports_host::SpawnPlan;

use super::{SimKernel, objects::Object};
use crate::{
    os::children::{ChildOutcome, Resident},
    processes::scripts::{NoRun, Start},
};
use cleantest_process::kernel as raw;

macro_rules! process_rows {
    () => {
        #[track_caller]
        fn pipe2(&self) -> io::Result<(OwnedFd, OwnedFd)> {
            let (read, write) = Linux.pipe2()?;
            Ok((self.hold(read, "pipe"), self.hold(write, "pipe")))
        }
        #[track_caller]
        fn pwritev2(&self, fd: BorrowedFd<'_>, bufs: &[io::IoSlice<'_>], at: Option<u64>, flags: worldports::RwFlags) -> io::Result<usize> {
            Linux.pwritev2(fd, bufs, at, flags)
        }
        #[track_caller]
        fn pidfd_spawn(&self, plan: &worldports_host::SpawnPlan<'_>) -> io::Result<(OwnedFd, Option<Pid>)> {
            self.child_started(plan).map(|(fd, pid)| (fd, Some(pid)))
        }
        #[track_caller]
        fn pidfd_getpid(&self, pidfd: BorrowedFd<'_>) -> io::Result<Pid> {
            self.pid_of(pidfd)
        }
        #[track_caller]
        fn waitid(&self, pidfd: BorrowedFd<'_>) -> io::Result<Option<ExitStatus>> {
            self.child_reaped(pidfd)
        }
        #[track_caller]
        fn pidfd_get_info(&self, pidfd: BorrowedFd<'_>) -> io::Result<Option<ExitStatus>> {
            self.child_reaped(pidfd)
        }
        #[track_caller]
        fn getpgrp(&self) -> Pgid {
            self.own_group()
        }
        #[track_caller]
        fn getpgid(&self, pid: Pid) -> io::Result<Pgid> {
            self.group_of(pid)
        }
        #[track_caller]
        fn setpgid(&self, pid: Pid, pgid: Pgid) -> io::Result<()> {
            self.group_changed(pid, pgid)
        }
    };
}
pub(super) use process_rows;

/// How a process inside the run ended, as `waitid` tells it: 101 is a panic's status.
fn status(how: ChildOutcome) -> ExitStatus {
    match how {
        ChildOutcome::Exited(_) => ExitStatus::Exited(0),
        ChildOutcome::Panicked(_) => ExitStatus::Exited(101),
        ChildOutcome::Signalled(signal) => ExitStatus::Signalled(signal),
    }
}

fn gone() -> io::Error {
    io::Error::from_raw_os_error(libc::ESRCH)
}

impl SimKernel {
    /// The process inside the run whose model PID is `pid`, until the test has seen its end.
    pub(super) fn resident(&self, pid: i32) -> Option<Arc<Resident>> {
        self.process().machine.process(pid)?.participant.as_resident().filter(|r| !r.is_reaped())
    }
    /// A pidfd of `resident`.
    #[track_caller]
    pub(super) fn pidfd_of(&self, resident: &Arc<Resident>) -> io::Result<OwnedFd> {
        let fd = resident.pidfd()?;
        if self.objects().find(fd.as_fd()).is_none() {
            self.objects().add(&fd, Object::Resident(Arc::clone(resident)))?;
        }
        Ok(self.hold(fd, "pidfd"))
    }
    /// Moves the world's scripted children up to its time; the next instant at which one moves
    /// on its own.
    pub(crate) fn children_told(&self) -> Option<Timestamp> {
        let (next, ended) = self.process().started.pump(self.process().machine.clock.now_unobserved());
        for _ in 0..ended {
            self.child_ended();
        }
        next
    }
    /// A scripted child ended: its parent is sent `SIGCHLD`, which does nothing unless the
    /// program arranged otherwise.
    fn child_ended(&self) {
        let _ = self.send_self(Signal::from_raw(libc::SIGCHLD));
    }
    /// The scripted child `fd` is the descriptor of.
    pub(crate) fn child_behind(&self, fd: BorrowedFd<'_>) -> Option<i32> {
        match self.objects().find(fd) {
            Some(Object::Child(pid)) => Some(pid),
            _ => None,
        }
    }
    /// `pidfd_spawn`: the run the command's arguments pick, started now.
    #[track_caller]
    pub(super) fn child_started(&self, plan: &SpawnPlan<'_>) -> io::Result<(OwnedFd, Pid)> {
        let name = format!("{}", plan.path.display());
        if !self.host().authority {
            return self.decline(format!("spawn {name}"), "a child process starts none of its own: only the test process's world has commands".into());
        }
        let run = match self.process().machine.commands.run(&plan.path, &plan.command.args) {
            Ok(run) => run,
            Err(NoRun::Command) => return Err(io::Error::from_raw_os_error(libc::ENOENT)),
            Err(NoRun::Arguments) => {
                return self.decline(
                    format!("spawn {name} {:?}", plan.command.args),
                    format!("`world.host.commands` declares no run of `{name}` for these arguments: add one, or one with no `args:`"),
                );
            }
        };
        let mut streams = [None, None, None];
        for (fd, number) in plan.fds {
            if let Some(slot) = streams.get_mut(usize::try_from(*number).unwrap_or(usize::MAX)) {
                *slot = Some(raw::dup_cloexec(*fd)?);
            }
        }
        let (fd, shown) = raw::socketpair(SocketKind::Stream)?;
        let pidfd = raw::dup_cloexec(fd.as_fd())?;
        let model = self.process().machine.pid_reserve(&name)?;
        let pid = Pid::from_raw(model.cast_signed()).expect("invariant: a model PID is positive");
        let fd = self.enter_object(fd, Object::Child(pid.as_raw()), "pidfd")?;
        let group = match plan.command.process_group {
            ProcessGroup::New => Pgid::led_by(pid),
            ProcessGroup::Join(group) => group,
            _ => self.own_group(),
        };
        self.process().started.start(Start {
            pid,
            group,
            run,
            now: self.process().machine.clock.now_unobserved(),
            streams,
            pidfd,
            shown,
        });
        self.children_told();
        Ok((fd, pid))
    }
    /// The process behind `pidfd`, by its model PID.
    pub(super) fn pid_of(&self, pidfd: BorrowedFd<'_>) -> io::Result<Pid> {
        if let Some(pid) = self.child_behind(pidfd) {
            return Pid::from_raw(pid).filter(|_| self.process().started.holds(pid)).ok_or_else(gone);
        }
        if let Some(Object::Resident(resident)) = self.objects().find(pidfd) {
            return if resident.is_reaped() { Err(gone()) } else { Ok(resident.pid()) };
        }
        let real = worldports_host::Kernel::pidfd_getpid(&worldports_host::Linux, pidfd)?;
        self.process().model_pid(real.as_raw().cast_unsigned()).ok_or_else(gone)
    }
    /// `waitid` of a scripted child. It answers again what it answered once: the handle keeps a
    /// status only when its own call was the one that reaped.
    pub(super) fn child_reaped(&self, pidfd: BorrowedFd<'_>) -> io::Result<Option<ExitStatus>> {
        self.children_told();
        if let Some(Object::Resident(resident)) = self.objects().find(pidfd) {
            return Ok(resident.ended().map(status));
        }
        let pid = self.child_behind(pidfd).ok_or_else(|| io::Error::from_raw_os_error(libc::ECHILD))?;
        Ok(self.process().started.reap(pid).map(|(how, first)| {
            if first {
                self.process().machine.pid_exit(pid.cast_unsigned());
            }
            how
        }))
    }
    /// Sends `signal` to scripted child `pid`; `None` when it is none.
    pub(super) fn child_signalled(&self, pid: i32, signal: Signal) -> Option<()> {
        self.children_told();
        if self.process().started.signal(pid, signal)? {
            self.child_ended();
        }
        Some(())
    }
    /// The test process's own group: the one it leads until it changes it.
    pub(super) fn own_group(&self) -> Pgid {
        let m = self.process().state();
        m.group.unwrap_or_else(|| Pgid::led_by(m.getpid()))
    }
    /// `getpgid`.
    pub(super) fn group_of(&self, pid: Pid) -> io::Result<Pgid> {
        if pid == self.process().state().getpid() {
            return Ok(self.own_group());
        }
        if let Some(g) = self.process().started.group(pid.as_raw()) {
            return Ok(g);
        }
        // A participant leads a group of its own.
        if self.process().machine.process(pid.as_raw()).is_some() {
            return Ok(Pgid::led_by(pid));
        }
        self.process().real_pid(pid).map(|_| Pgid::led_by(pid))
    }
    /// `setpgid` of the caller, to a group it leads or one a child is in. A scripted child runs
    /// its command from its start, so its group is past changing.
    pub(super) fn group_changed(&self, pid: Pid, group: Pgid) -> io::Result<()> {
        let refused = |errno| Err(io::Error::from_raw_os_error(errno));
        if pid != self.process().state().getpid() {
            return refused(if self.process().started.holds(pid.as_raw()) { libc::EACCES } else { libc::ESRCH });
        }
        if group != Pgid::led_by(pid) && self.process().started.members(group).is_empty() {
            return refused(libc::EPERM);
        }
        self.process().state().group = Some(group);
        Ok(())
    }
}
