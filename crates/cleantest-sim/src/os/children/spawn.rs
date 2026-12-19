//! Starting a child: the test binary re-executed with libtest's arguments selecting the verb's
//! entry, from one long-lived world thread of the test process, by glibc's `pidfd_spawn`, with the
//! parent's pidfd inherited at the number `CLEANTEST_PARENT_FD` names and an environment built
//! from the world.

use std::{
    boxed::Box,
    env,
    ffi::{CStr, OsStr, OsString},
    format,
    fs::File,
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd},
    path::{Path, PathBuf},
    string::{String, ToString},
    sync::{
        Mutex, OnceLock, PoisonError,
        mpsc::{self, Sender},
    },
    thread,
    vec::Vec,
};

use super::side::PARENT_FD_VAR;
use cleantest_process::{
    WORLD_VAR, kernel as raw,
    launch::{Launch, Started},
    plain::PLAIN_VAR,
};

/// The run variables a child inherits from the test process, by prefix or by name: what cargo
/// and nextest set, and what finds the binary's libraries.
const RUN_PREFIXES: &[&str] = &["CARGO_", "NEXTEST_", "CLEANTEST_"];
const RUN_NAMES: &[&str] = &["PATH", "LD_LIBRARY_PATH", "RUST_BACKTRACE", "RUST_MIN_STACK", "HOME", "TMPDIR", "XDG_RUNTIME_DIR"];

/// What the world thread is asked to start.
pub(crate) struct Request {
    /// Libtest's name of the verb's test; of no test, for a plain function.
    pub(crate) entry: String,
    /// What `PLAIN_VAR` says, for a plain function.
    pub(crate) plain: Option<String>,
    pub(crate) descriptor: PathBuf,
    pub(crate) log: PathBuf,
    /// The world's `env:` map, which wins over a run variable of the same name.
    pub(crate) world_env: Vec<(String, String)>,
    /// The descriptors the child is handed, each with its number there.
    pub(crate) inherit: Vec<(OwnedFd, RawFd)>,
}

type Job = Box<dyn FnOnce() + Send>;

/// The world thread's queue: every child is forked from that one thread, so the kernel's
/// parent-death signal, tied to the forking thread, fires only when the process ends.
static WORLD_THREAD: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();

/// The test process's own pidfd, opened once; each child inherits a copy.
static PARENT: OnceLock<OwnedFd> = OnceLock::new();

fn world_thread() -> io::Result<Sender<Job>> {
    if let Some(s) = WORLD_THREAD.get() {
        return Ok(s.lock().unwrap_or_else(PoisonError::into_inner).clone());
    }
    let (tx, rx) = mpsc::channel::<Job>();
    thread::Builder::new().name("cleantest-world".into()).spawn(move || {
        for job in rx {
            job();
        }
    })?;
    let s = WORLD_THREAD.get_or_init(|| Mutex::new(tx));
    Ok(s.lock().unwrap_or_else(PoisonError::into_inner).clone())
}

/// Starts the child `req` describes, from the world thread.
pub(crate) fn start(req: Request) -> io::Result<Started> {
    let (tx, rx) = mpsc::channel();
    let job: Job = Box::new(move || {
        let _ = tx.send(exec(&req));
    });
    world_thread()?.send(job).map_err(|_| io::Error::other("the world thread has ended"))?;
    rx.recv().map_err(|_| io::Error::other("the world thread has ended"))?
}

/// The environment a child starts with: the run variables, then the world's map over them, then
/// `CLEANTEST_WORLD` and `CLEANTEST_PARENT_FD` (the number its parent's pidfd is inherited at).
fn child_env(req: &Request, parent: &OwnedFd) -> Vec<(OsString, OsString)> {
    let mut vars: Vec<(OsString, OsString)> = env::vars_os()
        .filter(|(k, _)| k.to_str().is_some_and(|k| RUN_NAMES.contains(&k) || RUN_PREFIXES.iter().any(|p| k.starts_with(p))))
        .collect();
    for (k, v) in &req.world_env {
        vars.retain(|(n, _)| n.to_str() != Some(k));
        vars.push((k.into(), v.into()));
    }
    // The spawn's own, whatever the test process or the world's map holds under those names.
    vars.retain(|(n, _)| n != WORLD_VAR && n != PARENT_FD_VAR && n != PLAIN_VAR);
    vars.extend(req.plain.iter().map(|said| (PLAIN_VAR.into(), said.into())));
    vars.push((WORLD_VAR.into(), req.descriptor.clone().into_os_string()));
    vars.push((PARENT_FD_VAR.into(), parent.as_raw_fd().to_string().into()));
    vars
}

/// The test process's own pidfd, opened at the first spawn.
fn parent() -> io::Result<&'static OwnedFd> {
    if let Some(p) = PARENT.get() {
        return Ok(p);
    }
    let p = raw::pidfd_open(raw::getpid())?;
    Ok(PARENT.get_or_init(|| p))
}

fn exec(req: &Request) -> io::Result<Started> {
    // What is handed over sits above every number handed out while it is copied, so that no copy
    // lands on one still to be made.
    let floor = req.inherit.iter().map(|(_, number)| number + 1).max().unwrap_or(0);
    let above;
    let parent = if req.inherit.is_empty() {
        parent()?
    } else {
        above = raw::dup_cloexec_from(parent()?.as_fd(), floor)?;
        &above
    };
    let copies = req.inherit.iter().map(|(fd, number)| Ok((raw::dup_cloexec_from(fd.as_fd(), floor)?, *number)));
    let copies = copies.collect::<io::Result<Vec<_>>>()?;
    let give: Vec<_> = copies.iter().map(|(fd, number)| (fd.as_fd(), *number)).collect();
    let log = File::create(&req.log)?;
    let args = ["--exact", &req.entry, "--include-ignored", "--nocapture", "--test-threads=1"].map(OsStr::new);
    launch(None, &args, &child_env(req, parent), parent, &give, &log)
}

/// Starts `program` (this binary when `None`) with `args` and the environment `env`: its
/// standard input `/dev/null`, its output and errors to `log`, and `parent` kept open at its own
/// number, and what `give` lists at the numbers there. The spawn's pidfd is made with the child, so the PID read from it names that child:
/// never a later process given its PID after a reap (a test process that ignores `SIGCHLD` has
/// its children reaped as they exit).
fn launch(program: Option<&CStr>, args: &[&OsStr], env: &[(OsString, OsString)], parent: &OwnedFd, give: &[(BorrowedFd<'_>, RawFd)], log: &File) -> io::Result<Started> {
    let null = File::open("/dev/null")?;
    Launch {
        program,
        args,
        env,
        stdin: Some(null.as_fd()),
        stdout: Some(log.as_fd()),
        stderr: Some(log.as_fd()),
        keep: &[parent.as_fd()],
        give,
        ..Launch::default()
    }
    .start()
}

/// The descriptor and log paths of child `name` in the world directory `dir`.
pub(crate) fn paths(dir: &Path, name: &str) -> (PathBuf, PathBuf, PathBuf) {
    (
        dir.join("peers").join(format!("{name}.yaml")),
        dir.join("logs").join(format!("{name}.log")),
        dir.join("rings").join(format!("{name}.out")),
    )
}

#[cfg(test)]
mod tests {
    use std::{
        ffi::{OsStr, OsString},
        format, fs,
        fs::File,
        os::{
            fd::{AsFd, AsRawFd},
            unix::fs::FileExt,
        },
        string::{String, ToString},
        vec,
        vec::Vec,
    };

    use super::{Started, launch, parent};
    use crate::os::children::sys::{self, Ended};
    use cleantest_process::kernel as raw;

    /// Starts `script` under `/bin/sh` as a child is started, with `env` (and a `PATH`), and
    /// waits for it to end, unreaped; returns it, how it ended, and what it wrote.
    fn run_sh(script: &str, env: &[(&str, &str)]) -> (Started, Ended, String) {
        let log = File::from(raw::memfd_create(c"cleantest-spawn-log", libc::MFD_CLOEXEC).expect("memfd_create"));
        let args = ["-c", script].map(OsStr::new);
        let env: Vec<(OsString, OsString)> = [("PATH", "/usr/bin:/bin")].iter().chain(env).map(|(k, v)| (k.into(), v.into())).collect();
        let started = launch(Some(c"/bin/sh"), &args, &env, parent().expect("the test process's pidfd"), &[], &log).expect("the spawn");
        let ended = loop {
            if let Some(e) = sys::ended(started.pidfd.as_fd()).expect("waitid on the pidfd") {
                break e;
            }
            let _ = sys::readable(started.pidfd.as_fd(), 100);
        };
        let mut out = vec![0; 4096];
        let n = log.read_at(&mut out, 0).expect("the log");
        out.truncate(n);
        (started, ended, String::from_utf8(out).expect("text"))
    }

    #[test]
    #[cfg_attr(miri, ignore = "spawns a process")]
    fn a_child_finds_its_parents_pidfd_at_the_number_the_environment_names_and_reads_dev_null() {
        let p = parent().expect("the test process's pidfd");
        let script = "readlink /proc/self/fd/0; grep '^Pid:' /proc/self/fdinfo/$CLEANTEST_PARENT_FD";
        let (started, ended, out) = run_sh(script, &[("CLEANTEST_PARENT_FD", &p.as_raw_fd().to_string())]);
        sys::reap(started.pidfd.as_fd()).expect("reaped");
        assert_eq!((ended, out), (Ended::Exited(0), format!("/dev/null\nPid:\t{}\n", raw::getpid())));
        let flags = raw::fcntl(p.as_fd(), raw::Fcntl::GetFd).expect("F_GETFD");
        assert_eq!(flags & libc::FD_CLOEXEC, libc::FD_CLOEXEC, "the parent's own copy keeps close-on-exec");
    }

    #[test]
    #[cfg_attr(miri, ignore = "spawns a process")]
    fn a_child_that_exits_at_once_is_reported_through_the_pidfd_made_with_it() {
        let (started, ended, _) = run_sh("exit 7", &[]);
        assert_eq!(ended, Ended::Exited(7));
        // Unreaped, the PID read from the pidfd still names the child: a zombie.
        let stat = fs::read_to_string(format!("/proc/{}/stat", started.pid)).expect("the zombie's stat");
        assert!(stat.contains(") Z "), "{stat}");
        sys::reap(started.pidfd.as_fd()).expect("reaped");
    }
}
