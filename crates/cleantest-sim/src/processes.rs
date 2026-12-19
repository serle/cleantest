//! `SimProcesses`: a test world's child processes. None is a real one: a command the world
//! declares (`host.commands`) follows a script, and its output and its end are events on the
//! world's clock. The calls are `Host`'s typed ones (`LibcProcesses`) over [`SimKernel`], but the
//! search for a command, which is the world's, and the waits, which are on its clock.

pub(crate) mod scripts;

pub(crate) use self::scripts::Children;

use core::fmt;
use std::{
    env, format,
    io::{self, IoSlice, IoSliceMut},
    os::fd::{AsFd as _, AsRawFd as _, BorrowedFd},
    path::{Path, PathBuf},
    string::String,
    vec::Vec,
};

use worldports::{ChildFd, ChildPipes, Command, Env as _, ExitStatus, Forked, Pid, Processes, RwFlags, Timestamp, WorkerError, WorkerMain, WorkerRequest};
use worldports_host::{Kernel as _, LibcChild, LibcFd, LibcPipeReader, LibcPipeWriter, LibcProcesses};

use crate::{
    SimClock, SimEnv,
    descriptor::InnerDescriptorOf,
    os::{SimKernel, SimOs, announce},
    sched::run,
    shm::errno_name,
};

/// `Host`'s processes over the world's kernel and environment.
pub(crate) type InnerProcesses = LibcProcesses<SimClock, SimKernel, SimEnv>;

/// The `PATH` a child with none searches, as `execvp(3)`'s default.
const DEFAULT_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// A test's child processes: commands the world declares, each call journaled and a point a
/// fault may fire on.
#[derive(Clone)]
pub struct SimProcesses {
    inner: InnerProcesses,
    env: SimEnv,
    os: SimOs,
}

impl fmt::Debug for SimProcesses {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimProcesses").finish_non_exhaustive()
    }
}

impl SimProcesses {
    pub(crate) fn new(os: &SimOs, env: &SimEnv) -> Self {
        Self {
            inner: LibcProcesses::with_kernel(os.clock().clone(), os.kernel().clone()).with_env(env.clone()),
            env: env.clone(),
            os: os.clone(),
        }
    }
    fn kernel(&self) -> &SimKernel {
        self.os.kernel()
    }
    /// The path of the command `cmd` names, searched on the `PATH` of the child's environment
    /// among the commands the world declares.
    fn found(&self, cmd: &Command) -> io::Result<PathBuf> {
        let commands = &self.kernel().process().machine.commands;
        let name = Path::new(&cmd.program);
        let found = if cmd.program.as_encoded_bytes().contains(&b'/') {
            commands.has(name).then(|| name.to_path_buf())
        } else {
            let vars = cmd.env.resolve(self.env.vars());
            let path = vars.get(std::ffi::OsStr::new("PATH")).cloned().unwrap_or_else(|| DEFAULT_PATH.into());
            env::split_paths(&path).map(|dir| dir.join(name)).find(|p| !cmd.program.is_empty() && commands.has(p))
        };
        found.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("the world has no command `{}`: `world.host.commands` declares the ones it has", name.display()),
            )
        })
    }
    /// A wait of `processes.<call>`: `look` until it answers, or until `deadline`, the thread
    /// waiting for `events` on the descriptor between looks.
    #[track_caller]
    fn waits<T>(&self, call: &'static str, fd: BorrowedFd<'_>, events: i16, deadline: Timestamp, look: &mut dyn FnMut() -> io::Result<Option<T>>, shown: fn(&T) -> String) -> io::Result<Option<T>> {
        self.os.enter_of("processes", call, String::new)?;
        let mut one = [libc::pollfd {
            fd: fd.as_raw_fd(),
            events,
            revents: 0,
        }];
        let answer = loop {
            self.kernel().children_told();
            match look() {
                Ok(None) => {}
                other => break other,
            }
            match self.os.ppoll(&mut one, Some(deadline)) {
                Ok(0) => break Ok(None),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => break Err(e),
            }
        };
        let line = match &answer {
            Ok(Some(v)) => shown(v),
            Ok(None) => "nothing yet".into(),
            Err(e) => errno_name(e),
        };
        self.kernel().process().journal.record_text("processes", call, line);
        answer
    }
}

/// `n`, or `None` for a call that would have waited.
fn or_none(answer: io::Result<usize>) -> io::Result<Option<usize>> {
    match answer {
        Ok(n) => Ok(Some(n)),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(e) => Err(e),
    }
}

fn unsupported<T>() -> io::Result<T> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

impl Processes for SimProcesses {
    type Child = LibcChild<SimKernel>;
    type PipeReader = LibcPipeReader<SimKernel>;
    type PipeWriter = LibcPipeWriter<SimKernel>;
    type InheritedFd = LibcFd<SimKernel>;

    #[track_caller]
    fn spawn(&self, cmd: &Command, pass: &[ChildFd<'_, Self>]) -> io::Result<(Self::Child, ChildPipes<Self>)> {
        let found = self.found(cmd);
        let mut cmd = cmd.clone();
        // The search is done: a command the world lacks is named by a path no world has.
        let missing = found.as_ref().err().map(|e| io::Error::new(e.kind(), format!("{e}")));
        cmd.program = found.unwrap_or_else(|_| Path::new("/").join(&cmd.program)).into_os_string();
        let named: Vec<_> = pass.iter().map(|p| (InnerDescriptorOf::of(p.fd), p.number)).collect();
        let inner: Vec<ChildFd<'_, InnerProcesses>> = named.iter().map(|(fd, number)| ChildFd { fd, number: *number }).collect();
        let _call = announce("processes.spawn", || format!("{} {:?}", Path::new(&cmd.program).display(), cmd.args));
        let (child, pipes) = match (self.inner.spawn(&cmd, &inner), missing) {
            (Err(e), Some(missing)) if e.raw_os_error() == Some(libc::ENOENT) => return Err(missing),
            (answer, _) => answer?,
        };
        let pipes = ChildPipes {
            stdin: pipes.stdin,
            stdout: pipes.stdout,
            stderr: pipes.stderr,
        };
        Ok((child, pipes))
    }
    #[track_caller]
    fn wait(&self, child: &Self::Child) -> io::Result<Option<ExitStatus>> {
        let _call = announce("processes.wait", String::new);
        run::answered(self.inner.wait(child))
    }
    #[track_caller]
    fn wait_by(&self, child: &Self::Child, deadline: Timestamp) -> io::Result<Option<ExitStatus>> {
        let mut look = || {
            if !self.kernel().child_behind(child.as_fd()).is_some_and(|pid| self.kernel().process().started.knows(pid)) {
                return Err(io::Error::other(Forked));
            }
            self.kernel().waitid(child.as_fd())
        };
        self.waits("wait_by", child.as_fd(), libc::POLLIN, deadline, &mut look, |s| format!("{s:?}"))
    }
    #[track_caller]
    fn pid(&self, child: &Self::Child) -> io::Result<Pid> {
        let _call = announce("processes.pid", String::new);
        self.inner.pid(child)
    }
    #[track_caller]
    fn read(&self, r: &Self::PipeReader, buf: &mut [u8]) -> io::Result<Option<usize>> {
        self.kernel().children_told();
        let _call = announce("processes.read", || format!("{} bytes", buf.len()));
        run::answered(self.inner.read(r, buf))
    }
    #[track_caller]
    fn read_by(&self, r: &Self::PipeReader, buf: &mut [u8], deadline: Timestamp) -> io::Result<Option<usize>> {
        let mut look = || or_none(self.kernel().preadv2(r.as_fd(), &mut [IoSliceMut::new(buf)], None, RwFlags::NOWAIT));
        self.waits("read_by", r.as_fd(), libc::POLLIN, deadline, &mut look, |n| format!("{n} bytes"))
    }
    fn stdin(&self) -> io::Result<Self::PipeReader> {
        unsupported()
    }
    #[track_caller]
    fn write(&self, w: &Self::PipeWriter, buf: &[u8]) -> io::Result<Option<usize>> {
        self.kernel().children_told();
        let _call = announce("processes.write", || format!("{} bytes", buf.len()));
        run::answered(self.inner.write(w, buf))
    }
    #[track_caller]
    fn write_by(&self, w: &Self::PipeWriter, buf: &[u8], deadline: Timestamp) -> io::Result<Option<usize>> {
        let mut look = || or_none(self.kernel().pwritev2(w.as_fd(), &[IoSlice::new(buf)], None, RwFlags::NOWAIT));
        self.waits("write_by", w.as_fd(), libc::POLLOUT, deadline, &mut look, |n| format!("{n} bytes"))
    }
    #[track_caller]
    fn exit(&self, code: u8) -> ! {
        let why = "it would end the test process, and the test with it: the program returns its status to its `main` instead";
        let _: io::Result<()> = self.kernel().decline(format!("processes.exit({code})"), why.into());
        panic!("`processes.exit({code})`: {why}")
    }
    fn fork_worker_by<M: WorkerMain<Self>>(&self, _req: &WorkerRequest<'_, Self>, _deadline: Timestamp) -> Result<Option<(Self::Child, ChildPipes<Self>)>, WorkerError> {
        Err(WorkerError::Unavailable(io::Error::from(io::ErrorKind::Unsupported)))
    }
}
