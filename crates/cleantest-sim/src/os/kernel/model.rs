//! `SimKernel`'s process calls: identities from the PID map, signals and pidfds real to the
//! process a model PID names, the rest (limits, scheduling, `prctl`, devices) answered by the
//! host model and never made.

use std::{format, io, string::String, sync::MutexGuard};

use worldports::{ExitStatus, Pid, Signal};
use worldports_host::{Kernel as _, Linux, Prctl};

use super::{SimKernel, frame};
use crate::os::{host::State, process::Model};
use cleantest_process::kernel as raw;

impl SimKernel {
    /// The machine's model, locked.
    pub(super) fn host(&self) -> MutexGuard<'_, State> {
        self.process().machine.host.lock()
    }
    /// The process and its machine, locked.
    pub(super) fn model(&self) -> Model<'_> {
        self.process().model()
    }
    /// Notes `answer` for the journal line when the open call is `entry` itself, not a call that
    /// asked on its way (`setpriority`'s `gettid`).
    pub(super) fn answer(&self, entry: &'static str, answer: String) {
        if frame::entry() == Some(entry) {
            frame::note(|n| n.answer = Some(answer));
        }
    }
    /// A PID this call may name: the test process (the only participant a single-process world
    /// has); any other is `ESRCH`, as for a process outside the namespace.
    pub(super) fn own(&self, pid: Option<Pid>) -> io::Result<()> {
        match pid {
            Some(p) if p != self.process().state().getpid() => Err(io::Error::from_raw_os_error(libc::ESRCH)),
            _ => Ok(()),
        }
    }
    /// A thread this call may name: the process, or the calling thread by its model TID.
    pub(super) fn own_thread(&self, pid: Pid) -> io::Result<()> {
        let mut m = self.process().state();
        if pid == m.getpid() || pid == m.gettid() {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(libc::ESRCH))
        }
    }
    /// `prctl`: the process's flags, held by the model.
    pub(super) fn process_control(&self, option: Prctl) -> io::Result<i32> {
        let mut m = self.model();
        Ok(match option {
            Prctl::SetMemoryMerge(on) => {
                m.own.memory_merge = on;
                m.own.changed.get_or_insert("os.prctl(PR_SET_MEMORY_MERGE)");
                0
            }
            Prctl::GetMemoryMerge => i32::from(m.own.memory_merge),
            Prctl::SetThpDisable(on) => {
                m.own.thp_disable = on;
                m.own.changed.get_or_insert("os.prctl(PR_SET_THP_DISABLE)");
                0
            }
            Prctl::GetThpDisable => i32::from(m.own.thp_disable),
            // The test process's parent is the harness: whose death it hears of is not the program's.
            Prctl::SetPdeathsig(_) => 0,
            // The calling thread's own name, which nothing else reads.
            name @ Prctl::SetName(_) => return Linux.prctl(name),
            _ => return Err(io::Error::from_raw_os_error(libc::EINVAL)),
        })
    }
    /// `wait4`: real; a helper a signal ended is journaled by its signal
    /// (`os.clone_vm helper signalled SIGBUS`), after the wait's own line.
    pub(super) fn wait_helper(&self, pid: Pid) -> io::Result<Option<ExitStatus>> {
        let r = raw::wait4(pid);
        if let Ok(Some(ExitStatus::Signalled(s))) = r {
            frame::note(|n| n.after.push(("clone_vm", format!("helper signalled {}", signal_name(s)))));
        }
        r
    }
    /// A device control call no inventory entry models yet: declined, failing the test
    /// naming the request and the entry that would answer it. A fault declared for it fired at
    /// `enter`, as for any call.
    #[track_caller]
    pub(super) fn unmodelled_device<T>(&self, call: &'static str, request: &str) -> io::Result<T> {
        let shown = frame::note(|n| n.shown.clone()).flatten().unwrap_or_default();
        let why = format!("{request}: an ioctl no inventory entry models (the device inventory's IOMMU and FPGA port entries answer it once modelled)");
        self.decline(format!("{call} {shown}"), why)
    }
}

/// The name a journal line gives signal `s`.
pub(crate) fn signal_name(s: Signal) -> String {
    match s.raw() {
        libc::SIGBUS => "SIGBUS".into(),
        libc::SIGSEGV => "SIGSEGV".into(),
        libc::SIGKILL => "SIGKILL".into(),
        libc::SIGABRT => "SIGABRT".into(),
        libc::SIGTERM => "SIGTERM".into(),
        n => format!("signal {n}"),
    }
}
