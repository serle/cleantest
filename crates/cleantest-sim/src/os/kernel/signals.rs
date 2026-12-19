//! The kernel's rows for signals. One sent to the test process stays in the world: it counts for
//! a subscription, waits behind a mask, or runs the program's handler on the thread that sent
//! it, after the call. One sent to a child the test started is real.

use core::{cell::RefCell, ffi::c_void, mem, ptr};
use std::{
    format, io,
    os::{fd::BorrowedFd, unix::process::parent_id},
    process,
    vec::Vec,
};

use worldports::{AltStack, MaskHow, Pgid, Pid, SigAction, SigActionFlags, SigHandler, Signal, SignalSet};
use worldports_host::{Kernel as _, Linux};

use super::{SimKernel, objects::Object};
use crate::{
    Process,
    sched::run,
    signals::state::{Effect, Target},
};
use cleantest_process::kernel as raw;

/// The smallest alternate stack the kernel takes (`MINSIGSTKSZ`).
const LEAST_STACK: usize = 2048;

/// A handler of the program's still to run: the signal, its action, and whether it was sent to
/// one thread.
type Due = (Signal, SigAction, bool);

std::thread_local! {
    /// The handlers this thread's call let through, run once the call has ended.
    static DUE: RefCell<Vec<Due>> = const { RefCell::new(Vec::new()) };
}

macro_rules! signal_rows {
    () => {
        #[track_caller]
        fn kill(&self, pid: Pid, signal: Signal) -> io::Result<()> {
            self.signal(pid, signal)
        }
        #[track_caller]
        fn killpg(&self, pgid: worldports::Pgid, signal: Signal) -> io::Result<()> {
            self.signal_group(pgid, signal)
        }
        #[track_caller]
        fn tgkill(&self, pid: Pid, tid: Tid, signal: Signal) -> io::Result<()> {
            self.own(Some(pid))?;
            self.signal_thread(tid.as_raw(), signal)
        }
        #[track_caller]
        fn pidfd_send_signal(&self, pidfd: BorrowedFd<'_>, signal: Signal) -> io::Result<()> {
            self.signal_pidfd(pidfd, signal)
        }
        #[track_caller]
        fn pthread_sigmask(&self, how: worldports::MaskHow, set: worldports::SignalSet) -> io::Result<worldports::SignalSet> {
            self.masked(how, set)
        }
        #[track_caller]
        unsafe fn sigaction(&self, signal: Signal, action: Option<worldports::SigAction>) -> io::Result<worldports::SigAction> {
            Ok(self.process().signals.action(signal, action))
        }
        #[track_caller]
        unsafe fn sigaltstack(&self, stack: Option<worldports::AltStack<'_>>) -> io::Result<()> {
            signals::stack_taken(stack)
        }
    };
}
pub(super) use signal_rows;

/// Takes an alternate stack: a handler runs as a call of the thread that let it through, so the
/// stack is checked and not used.
pub(super) fn stack_taken(stack: Option<AltStack<'_>>) -> io::Result<()> {
    match stack {
        Some(mut s) => {
            if s.as_mut_slice().len() < LEAST_STACK {
                return Err(io::Error::from_raw_os_error(libc::ENOMEM));
            }
            Ok(())
        }
        None => Ok(()),
    }
}

/// `EINVAL` for a number past the last signal's.
fn numbered(signal: Signal) -> io::Result<()> {
    if (0..=64).contains(&signal.raw()) {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(libc::EINVAL))
    }
}

impl SimKernel {
    /// The calling thread, by its model TID.
    fn me(&self) -> i32 {
        self.process().state().gettid().as_raw()
    }
    /// `kill`: to this process, the world's own delivery; to another, real.
    #[track_caller]
    pub(super) fn signal(&self, pid: Pid, signal: Signal) -> io::Result<()> {
        numbered(signal)?;
        if signal.stops() {
            return self.frozen(pid.as_raw(), signal);
        }
        if pid == Pid::INIT {
            return Err(io::Error::from_raw_os_error(libc::EPERM));
        }
        if self.child_signalled(pid.as_raw(), signal).is_some() {
            return Ok(());
        }
        if pid == self.process().state().getpid() {
            return self.deliver(signal, Target::Process);
        }
        if let Some(resident) = self.resident(pid.as_raw()) {
            resident.receives(signal);
            return Ok(());
        }
        if let Some(process) = self.process().machine.process(pid.as_raw()) {
            return self.signal_test(&process, signal);
        }
        self.signal_real(self.process().real_pid(pid)?, signal)
    }
    /// Sends `signal`, from a process inside the run, to the test's own, `process`.
    #[track_caller]
    fn signal_test(&self, process: &Process, signal: Signal) -> io::Result<()> {
        if signal.raw() == 0 {
            return Ok(());
        }
        let main = process.state().getpid().as_raw();
        match process.signals.send(signal, Target::Process, main) {
            Effect::Runs(action) => process.signals.post(signal, action),
            effect => self.carry(signal, effect, false)?,
        }
        run::with_core(|core, me| core.changed(Some(me), true));
        Ok(())
    }
    /// Runs the handlers of the signals other processes sent this one since its last call.
    #[track_caller]
    pub(super) fn answer_posted(&self) -> io::Result<()> {
        let posted = self.process().signals.take_posted();
        if posted.is_empty() {
            return Ok(());
        }
        DUE.with_borrow_mut(|due| due.extend(posted.into_iter().map(|(signal, action)| (signal, action, false))));
        self.run_handlers()
    }
    /// Declines a stop signal: the world does not freeze a participant from outside.
    #[track_caller]
    fn frozen<T>(&self, id: i32, signal: Signal) -> io::Result<T> {
        self.decline(
            format!("kill {id} {signal:?}"),
            "a stop signal aimed at a participant: the world does not freeze a participant from outside; park it at a point instead".into(),
        )
    }
    /// Sends `signal` to process `real`, a participant that is not the caller. One from a child
    /// to the test process is declined: its world would not see it.
    #[track_caller]
    fn signal_real(&self, real: i32, signal: Signal) -> io::Result<()> {
        if !self.host().authority && u32::try_from(real) == Ok(parent_id()) && signal.raw() != 0 {
            return self.decline(
                format!("{signal} to the test process"),
                "a child's signal to the test process is not carried to the test's world: have the test send it (`w.signals().kill(w.os().getpid(), ..)`)".into(),
            );
        }
        raw::kill(real, signal)
    }
    /// `tgkill` to a thread of this process.
    #[track_caller]
    pub(super) fn signal_thread(&self, tid: i32, signal: Signal) -> io::Result<()> {
        numbered(signal)?;
        if signal.stops() {
            return self.frozen(tid, signal);
        }
        if tid != self.me() && !self.process().state().has_thread(tid) {
            return Err(io::Error::from_raw_os_error(libc::ESRCH));
        }
        self.deliver(signal, Target::Thread(tid))
    }
    /// `pidfd_send_signal`: whose the pidfd is decides, as for a PID.
    #[track_caller]
    pub(super) fn signal_pidfd(&self, pidfd: BorrowedFd<'_>, signal: Signal) -> io::Result<()> {
        numbered(signal)?;
        if signal.stops() {
            return self.frozen(self.pid_of(pidfd)?.as_raw(), signal);
        }
        if let Some(pid) = self.child_behind(pidfd) {
            return self.child_signalled(pid, signal).ok_or_else(|| io::Error::from_raw_os_error(libc::ESRCH));
        }
        if let Some(Object::Resident(resident)) = self.objects().find(pidfd) {
            if resident.is_reaped() {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            resident.receives(signal);
            return Ok(());
        }
        let real = Linux.pidfd_getpid(pidfd)?.as_raw();
        if real.cast_unsigned() == process::id() {
            let test = self.process().participant.as_resident().and_then(|_| self.process().machine.leader());
            return test.map_or_else(|| self.deliver(signal, Target::Process), |test| self.signal_test(&test, signal));
        }
        self.signal_real(real, signal)
    }
    /// `killpg`: the scripted children in the group, and the test process when it is its own;
    /// every other participant leads a group of its own.
    #[track_caller]
    pub(super) fn signal_group(&self, pgid: Pgid, signal: Signal) -> io::Result<()> {
        numbered(signal)?;
        let members = self.process().started.members(pgid);
        for pid in &members {
            self.child_signalled(*pid, signal);
        }
        if pgid == self.own_group() {
            let own = self.process().state().getpid();
            return self.signal(own, signal);
        }
        if !members.is_empty() {
            return Ok(());
        }
        let leader = Pid::from_raw(pgid.as_raw()).ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
        self.signal(leader, signal)
    }
    /// `pthread_sigmask`: the new mask lets through what waited behind the old one.
    #[track_caller]
    pub(super) fn masked(&self, how: MaskHow, set: SignalSet) -> io::Result<SignalSet> {
        let (before, freed) = self.process().signals.mask(how, set, self.me());
        for signal in freed {
            let effect = self.process().signals.arrives(signal);
            self.carry(signal, effect, true)?;
        }
        Ok(before)
    }
    /// Delivers a signal of the world's own making to this process.
    #[track_caller]
    pub(super) fn send_self(&self, signal: Signal) -> io::Result<()> {
        self.deliver(signal, Target::Process)
    }
    /// Delivers `signal` to this process or a thread of it.
    #[track_caller]
    fn deliver(&self, signal: Signal, to: Target) -> io::Result<()> {
        if signal.raw() == 0 {
            return Ok(());
        }
        let me = self.me();
        let effect = self.process().signals.send(signal, to, me);
        if let (Effect::Runs(_), Target::Thread(t)) = (effect, to)
            && t != me
        {
            return self.decline(
                format!("{signal} to thread {t}"),
                "its handler would run in the middle of another thread's code, which the world does not do: send it from that thread, or subscribe to it".into(),
            );
        }
        self.carry(signal, effect, matches!(to, Target::Thread(_)))
    }
    /// Carries out what a delivery does: a handler runs once the call ends.
    #[track_caller]
    fn carry(&self, signal: Signal, effect: Effect, to_thread: bool) -> io::Result<()> {
        match effect {
            Effect::Nothing => Ok(()),
            Effect::Runs(action) => {
                DUE.with_borrow_mut(|due| due.push((signal, action, to_thread)));
                Ok(())
            }
            Effect::Default => self.decline(
                format!("{signal} at its default action"),
                "it would end or stop the test process, which the world does not do: the program subscribes to the signal, ignores it or handles it first".into(),
            ),
        }
    }
    /// Runs the handlers the call just ended let through, each with its signal and its action's
    /// mask blocked, and then what those masks held back.
    #[track_caller]
    pub(crate) fn run_handlers(&self) -> io::Result<()> {
        while let Some((signal, action, to_thread)) = DUE.with_borrow_mut(|due| (!due.is_empty()).then(|| due.remove(0))) {
            let held = if action.flags.contains(SigActionFlags::NODEFER) { action.mask } else { action.mask.with(signal) };
            let (before, _) = self.process().signals.mask(MaskHow::Block, held, self.me());
            match action.handler {
                SigHandler::Handler(f) => f(signal.raw()),
                SigHandler::Action(f) => {
                    let (mut info, mut context) = self.told(signal, to_thread);
                    f(signal.raw(), ptr::from_mut(&mut info).cast::<c_void>(), ptr::from_mut(&mut context).cast::<c_void>());
                }
                SigHandler::Default | SigHandler::Ignore => {}
            }
            self.masked(MaskHow::Set, before)?;
        }
        Ok(())
    }
    /// What an `SA_SIGINFO` handler is given: the number, how it was sent and by whom; the
    /// machine's registers are not modelled, and read zero.
    fn told(&self, signal: Signal, to_thread: bool) -> (libc::siginfo_t, libc::ucontext_t) {
        /// `siginfo_t`'s fields for a signal a process sent.
        #[repr(C)]
        struct Sent {
            signo: i32,
            errno: i32,
            code: i32,
            _pad: i32,
            pid: i32,
            uid: u32,
        }
        const { assert!(size_of::<Sent>() <= size_of::<libc::siginfo_t>() && align_of::<Sent>() <= align_of::<libc::siginfo_t>()) };
        let (pid, uid) = {
            let m = self.model();
            (m.own.getpid().as_raw(), m.uid())
        };
        // SAFETY: a C struct of integers, for which all zeros is a value.
        let mut info: libc::siginfo_t = unsafe { mem::zeroed() };
        // SAFETY: a C struct of integers and pointers, for which all zeros is a value.
        let context: libc::ucontext_t = unsafe { mem::zeroed() };
        let sent = Sent {
            signo: signal.raw(),
            errno: 0,
            code: if to_thread { libc::SI_TKILL } else { libc::SI_USER },
            _pad: 0,
            pid,
            uid,
        };
        // SAFETY: `info` is writable, large enough and aligned for a `Sent` (asserted above).
        unsafe { ptr::from_mut(&mut info).cast::<Sent>().write(sent) };
        (info, context)
    }
}
