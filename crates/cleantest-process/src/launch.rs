//! The one launcher: a program started with its arguments, its whole environment and its
//! descriptors stated in one value, by glibc's `pidfd_spawn`, so the pidfd names that child
//! whatever happens to its PID. An isolated test's re-exec, a child that joins a world and a
//! run process all start here.
//!
//! ```text
//!   Launch { args, env, stdin, stdout, stderr, keep, give, own_group, fixed_layout, .. }.start()
//!      │ this binary unless `program` names another; argv[0] is the program's path
//!      │ stdin/stdout/stderr: `None` is the parent's own stream
//!      │ keep: descriptors left open in the child at their own numbers
//!      │ give: descriptors the child has at numbers of its own
//!      │ own_group: the child leads a process group, so its group can be killed whole
//!      │ fixed_layout: the child's addresses are not randomised
//!      ▼
//!   Started { pid, pidfd }
//! ```

use std::{
    env,
    ffi::{CStr, CString, OsStr, OsString},
    io,
    os::{
        fd::{AsFd as _, BorrowedFd, OwnedFd, RawFd},
        unix::ffi::{OsStrExt as _, OsStringExt as _},
    },
    vec::Vec,
};

use crate::sys::{self, FileActions, SpawnAttr, Stream};

/// One start of a program, stated whole.
#[derive(Clone, Copy, Debug, Default)]
pub struct Launch<'a> {
    /// The program's path; `None` is this binary.
    pub program: Option<&'a CStr>,
    /// The arguments after the program's own name.
    pub args: &'a [&'a OsStr],
    /// The child's whole environment: nothing of this process's is added.
    pub env: &'a [(OsString, OsString)],
    /// The child's standard input; `None` is this process's.
    pub stdin: Option<BorrowedFd<'a>>,
    /// The child's standard output; `None` is this process's.
    pub stdout: Option<BorrowedFd<'a>>,
    /// The child's standard error; `None` is this process's.
    pub stderr: Option<BorrowedFd<'a>>,
    /// Descriptors the child keeps open, each at its own number.
    pub keep: &'a [BorrowedFd<'a>],
    /// Descriptors the child has at the numbers beside them. No number is the own number of a
    /// descriptor given or kept, which the child would lose before it is copied.
    pub give: &'a [(BorrowedFd<'a>, RawFd)],
    /// The child leads a process group of its own.
    pub own_group: bool,
    /// The child's addresses are not randomised (`ADDR_NO_RANDOMIZE`), so two starts of one
    /// binary with one environment lay their memory out alike.
    pub fixed_layout: bool,
}

/// A started process: its PID and the pidfd made with it.
#[derive(Debug)]
pub struct Started {
    /// The child's PID, read from its pidfd.
    pub pid: i32,
    /// The child's pidfd.
    pub pidfd: OwnedFd,
}

impl Launch<'_> {
    /// Starts the program.
    ///
    /// # Errors
    ///
    /// When this binary's path cannot be read, an argument or a variable holds a NUL, or the
    /// spawn fails.
    pub fn start(&self) -> io::Result<Started> {
        let program = match self.program {
            Some(p) => CString::from(p),
            None => CString::new(env::current_exe()?.into_os_string().into_vec())?,
        };
        let argv = [Ok(program.clone())]
            .into_iter()
            .chain(self.args.iter().map(|a| CString::new(a.as_bytes()).map_err(io::Error::from)))
            .collect::<io::Result<Vec<_>>>()?;
        let envp = self.env.iter().map(|(k, v)| variable(k, v)).collect::<io::Result<Vec<_>>>()?;
        let mut actions = FileActions::new()?;
        for (fd, to) in [(self.stdin, Stream::Stdin), (self.stdout, Stream::Stdout), (self.stderr, Stream::Stderr)] {
            if let Some(fd) = fd {
                actions.redirect(fd, to)?;
            }
        }
        for fd in self.keep {
            actions.keep(*fd)?;
        }
        for (fd, number) in self.give {
            actions.give(*fd, *number)?;
        }
        let mut attr = SpawnAttr::like_command()?;
        if self.own_group {
            attr = attr.in_own_group()?;
        }
        let pidfd = if self.fixed_layout {
            let _fixed = FixedLayout::enter()?;
            sys::spawn(&program, &argv, &envp, &actions, &attr)?
        } else {
            sys::spawn(&program, &argv, &envp, &actions, &attr)?
        };
        let pid = sys::pidfd_pid(pidfd.as_fd())?;
        Ok(Started { pid, pidfd })
    }
}

/// An environment entry, `k=v`, as a C string.
fn variable(k: &OsStr, v: &OsStr) -> io::Result<CString> {
    let mut kv = k.as_bytes().to_vec();
    kv.push(b'=');
    kv.extend_from_slice(v.as_bytes());
    Ok(CString::new(kv)?)
}

/// This thread's execution domain with `ADDR_NO_RANDOMIZE` added, until dropped: a child
/// spawned meanwhile inherits it, and the kernel lays out the program it executes without
/// randomising.
struct FixedLayout {
    /// The domain this thread had.
    before: libc::c_ulong,
}

/// `personality`'s query: no change, the current domain returned.
const QUERY: libc::c_ulong = 0xffff_ffff;

impl FixedLayout {
    fn enter() -> io::Result<Self> {
        // SAFETY: `personality` reads and sets an integer of the calling thread; the query
        // changes nothing.
        let before = unsafe { libc::personality(QUERY) };
        let before = libc::c_ulong::try_from(before).map_err(|_| io::Error::last_os_error())?;
        // SAFETY: as above; the flag changes how a program this thread executes is laid out,
        // and nothing of this process's own memory.
        if unsafe { libc::personality(before | libc::ADDR_NO_RANDOMIZE as libc::c_ulong) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { before })
    }
}

impl Drop for FixedLayout {
    fn drop(&mut self) {
        // SAFETY: as in `enter`: the thread's own domain, set back to what it was.
        unsafe { libc::personality(self.before) };
    }
}
