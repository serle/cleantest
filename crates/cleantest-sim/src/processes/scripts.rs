//! The children `Processes` starts: each follows a declared run, its output and its end events
//! on the world's clock. Nothing is executed. A child moves whenever a call looks at it, up to
//! the world's time then.

use core::time::Duration;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::{self, IoSlice, IoSliceMut},
    os::{
        fd::{AsFd as _, BorrowedFd, OwnedFd},
        unix::ffi::OsStrExt as _,
    },
    path::{Path, PathBuf},
    string::String,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    vec,
    vec::Vec,
};

use worldports::{ExitStatus, Pgid, Pid, RwFlags, Signal, Timestamp};
use worldports_host::{Kernel as _, Linux};

use cleantest_process::kernel as raw;

/// What ends a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Until {
    /// Its output, written.
    Output,
    /// A signal.
    Killed,
    /// The end of its standard input, which it copies to its output.
    StdinEnds,
}

/// One declared run of a command.
#[derive(Clone, Debug)]
pub(crate) struct Run {
    pub(crate) args: Option<Vec<String>>,
    pub(crate) after: Duration,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) until: Until,
    pub(crate) end: ExitStatus,
    pub(crate) ignores: Vec<Signal>,
}

/// One output stream of a child: its write end, while it holds it, and what is still to write.
#[derive(Default)]
struct Stream {
    end: Option<OwnedFd>,
    left: Vec<u8>,
}

impl Stream {
    /// Writes what fits. `Err` once the reader has gone.
    fn pump(&mut self) -> Result<(), ()> {
        let Some(end) = &self.end else {
            self.left.clear();
            return Ok(());
        };
        while !self.left.is_empty() {
            match Linux.pwritev2(end.as_fd(), &[IoSlice::new(&self.left)], None, RwFlags::NOWAIT) {
                Ok(n) => drop(self.left.drain(..n)),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => return Err(()),
            }
        }
        Ok(())
    }
}

/// One child.
struct Child {
    group: Pgid,
    run: Run,
    due: Timestamp,
    /// Whether its output's instant has come.
    spoke: bool,
    stdin: Option<OwnedFd>,
    out: Stream,
    err: Stream,
    /// The program's descriptor of it, for a `pidfd_open` of its PID.
    pidfd: OwnedFd,
    /// The world's end of that descriptor: a byte sent on it makes the program's readable.
    shown: OwnedFd,
    ended: Option<ExitStatus>,
    reaped: bool,
}

/// A child to start.
pub(crate) struct Start {
    pub(crate) pid: Pid,
    pub(crate) group: Pgid,
    pub(crate) run: Run,
    pub(crate) now: Timestamp,
    /// Its standard streams, by number; one it inherits is absent.
    pub(crate) streams: [Option<OwnedFd>; 3],
    pub(crate) pidfd: OwnedFd,
    pub(crate) shown: OwnedFd,
}

impl Child {
    /// Moves the child up to `now`; whether it ended in this call.
    fn pump(&mut self, now: Timestamp) -> bool {
        if self.ended.is_some() {
            return false;
        }
        if !self.spoke && now >= self.due {
            self.spoke = true;
            self.out.left.extend_from_slice(&self.run.stdout);
            self.err.left.extend_from_slice(&self.run.stderr);
        }
        let mut input_ended = false;
        if self.spoke && self.run.until == Until::StdinEnds {
            input_ended = self.copies();
        }
        if self.out.pump().is_err() || self.err.pump().is_err() {
            return self.end(ExitStatus::Signalled(Signal::from_raw(libc::SIGPIPE)));
        }
        let written = self.spoke && self.out.left.is_empty() && self.err.left.is_empty();
        match self.run.until {
            Until::Output if written => self.end(self.run.end),
            Until::StdinEnds if written && input_ended => self.end(self.run.end),
            _ => false,
        }
    }
    /// Reads what its standard input holds, one block at a time, so a full output stops it as it
    /// stops `cat`; whether the input has ended.
    fn copies(&mut self) -> bool {
        const BLOCK: usize = 64 * 1024;
        let Some(input) = &self.stdin else { return true };
        loop {
            if self.out.pump().is_err() || !self.out.left.is_empty() {
                return false;
            }
            let mut block = vec![0; BLOCK];
            match Linux.preadv2(input.as_fd(), &mut [IoSliceMut::new(&mut block)], None, RwFlags::NOWAIT) {
                Ok(0) => return true,
                Ok(n) => self.out.left.extend_from_slice(&block[..n]),
                Err(_) => return false,
            }
        }
    }
    /// Ends the child: its streams close, and its descriptor turns readable for good.
    fn end(&mut self, how: ExitStatus) -> bool {
        self.ended = Some(how);
        self.stdin = None;
        (self.out, self.err) = (Stream::default(), Stream::default());
        raw::nudge(self.shown.as_fd());
        true
    }
    /// Delivers `signal`; whether it ended the child.
    fn signal(&mut self, signal: Signal) -> bool {
        let harmless = [0, libc::SIGCHLD, libc::SIGCONT, libc::SIGURG, libc::SIGWINCH];
        if self.ended.is_some() || harmless.contains(&signal.raw()) || self.run.ignores.contains(&signal) {
            return false;
        }
        self.end(ExitStatus::Signalled(signal))
    }
}

/// The commands a machine has, each with the runs declared for it.
#[derive(Default)]
pub(crate) struct Commands(BTreeMap<PathBuf, Vec<Run>>);

/// The children a process started from its machine's commands, by PID.
#[derive(Clone, Default)]
pub(crate) struct Children(Arc<Mutex<BTreeMap<i32, Child>>>);

impl Children {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<i32, Child>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// The next instant past `seen` at which a child moves on its own.
    pub(crate) fn turns(&self, seen: Timestamp) -> Option<Timestamp> {
        self.lock().values().filter(|c| !c.spoke && c.ended.is_none() && c.due > seen).map(|c| c.due).min()
    }
    /// Starts a child.
    pub(crate) fn start(&self, s: Start) {
        let [stdin, out, err] = s.streams;
        let child = Child {
            group: s.group,
            due: s.now + s.run.after,
            run: s.run,
            spoke: false,
            stdin,
            out: Stream { end: out, left: Vec::new() },
            err: Stream { end: err, left: Vec::new() },
            pidfd: s.pidfd,
            shown: s.shown,
            ended: None,
            reaped: false,
        };
        self.lock().insert(s.pid.as_raw(), child);
    }
    /// Moves every child up to `now`: the next instant at which one moves on its own, and how
    /// many ended.
    pub(crate) fn pump(&self, now: Timestamp) -> (Option<Timestamp>, usize) {
        let mut children = self.lock();
        let ended = children.values_mut().map(|c| usize::from(c.pump(now))).sum();
        (children.values().filter(|c| !c.spoke && c.ended.is_none()).map(|c| c.due).min(), ended)
    }
    /// Forgets every child: a forked process has none of its parent's, and a machine without power
    /// none at all.
    pub(crate) fn clear(&self) {
        self.lock().clear();
    }
    /// Whether `pid` is a child of this process, reaped or not.
    pub(crate) fn knows(&self, pid: i32) -> bool {
        self.lock().contains_key(&pid)
    }
    /// Whether `pid` is a child not yet reaped.
    pub(crate) fn holds(&self, pid: i32) -> bool {
        self.lock().get(&pid).is_some_and(|c| !c.reaped)
    }
    /// Sends `signal` to child `pid`: `None` when it is none, or reaped; else whether it ended it.
    pub(crate) fn signal(&self, pid: i32, signal: Signal) -> Option<bool> {
        self.lock().get_mut(&pid).filter(|c| !c.reaped).map(|c| c.signal(signal))
    }
    /// The children of `group` not yet reaped.
    pub(crate) fn members(&self, group: Pgid) -> Vec<i32> {
        self.lock().iter().filter(|(_, c)| c.group == group && !c.reaped).map(|(pid, _)| *pid).collect()
    }
    /// The group of child `pid`.
    pub(crate) fn group(&self, pid: i32) -> Option<Pgid> {
        self.lock().get(&pid).filter(|c| !c.reaped).map(|c| c.group)
    }
    /// How child `pid` ended, if it has, and whether this call reaped it: asked again, it
    /// answers the same.
    pub(crate) fn reap(&self, pid: i32) -> Option<(ExitStatus, bool)> {
        let mut children = self.lock();
        let c = children.get_mut(&pid)?;
        let how = c.ended?;
        let first = !core::mem::replace(&mut c.reaped, true);
        Some((how, first))
    }
    /// A copy of the descriptor of child `pid`, for a `pidfd_open` of it.
    pub(crate) fn pidfd(&self, pid: i32) -> Option<io::Result<OwnedFd>> {
        let children = self.lock();
        let c = children.get(&pid).filter(|c| !c.reaped)?;
        let fd: BorrowedFd<'_> = c.pidfd.as_fd();
        Some(raw::dup_cloexec(fd))
    }
}

/// Why a command has no run to follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoRun {
    /// No command is at the path.
    Command,
    /// The command has no run for the arguments.
    Arguments,
}

impl Commands {
    pub(crate) const fn new(declared: BTreeMap<PathBuf, Vec<Run>>) -> Self {
        Self(declared)
    }
    /// The command at `path`; `/bin` is `/usr/bin`, as on every distribution.
    fn at(&self, path: &Path) -> Option<&Vec<Run>> {
        self.0.get(path).or_else(|| self.0.get(&Path::new("/usr").join(path.strip_prefix("/").ok()?)))
    }
    /// Whether a command is at `path`.
    pub(crate) fn has(&self, path: &Path) -> bool {
        self.at(path).is_some()
    }
    /// The first run of the command at `path` for `args`.
    pub(crate) fn run(&self, path: &Path, args: &[OsString]) -> Result<Run, NoRun> {
        let runs = self.at(path).ok_or(NoRun::Command)?;
        let matches = |want: &Vec<String>| want.len() == args.len() && want.iter().zip(args).all(|(w, a)| w.as_bytes() == a.as_bytes());
        runs.iter().find(|r| r.args.as_ref().is_none_or(matches)).cloned().ok_or(NoRun::Arguments)
    }
}
