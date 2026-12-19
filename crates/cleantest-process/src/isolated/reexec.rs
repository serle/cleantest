//! The fallback when there is no fork server: this test binary re-executed to run the one test,
//! `--exact <name> --test-threads=1`, its output into one pipe, the ring kept open across the
//! `exec` at a number the environment names, in a process group of its own. The body runs as in
//! a worker: on a thread named after the test, with libtest's stack, whose only sibling is
//! libtest's main thread parked in its wait; at the cost of a program start. std's own overflow
//! handler is in it, so an overflow there ends in `SIGABRT` after std's message.

use std::{
    env,
    ffi::{OsStr, OsString},
    io,
    os::fd::{AsFd as _, AsRawFd as _, BorrowedFd, RawFd},
    string::ToString,
    vec::Vec,
};

use super::{
    Entry,
    relay::{self, Ending, Watch},
};
use crate::{
    RingFile, exit_now, kernel as raw,
    launch::{Launch, Started},
    ring::Producer,
    sys,
};

/// The variable naming the test a re-exec'd child runs: set, the process is that child.
pub(super) const TEST_VAR: &str = "CLEANTEST_ISOLATED_TEST";
/// The variable naming the number the child's ring is kept open at.
const RING_VAR: &str = "CLEANTEST_ISOLATED_RING";
/// The variable naming the test process's PID, which the child checks is still its parent.
const PARENT_VAR: &str = "CLEANTEST_ISOLATED_PARENT";

/// A re-exec'd child's status when its parent was gone before it could ask to die with it.
const EXIT_ORPHANED: i32 = 125;
/// A re-exec'd child's status when its ring was not where the environment says.
const EXIT_BROKEN: i32 = 126;

/// Runs `entry` in a re-exec'd child of this test binary, and relays it to its end.
pub(super) fn run(entry: &Entry) -> io::Result<Ending> {
    let (ring, file) = RingFile::create_anon()?;
    let (output, write) = io::pipe()?;
    let own = [(TEST_VAR, entry.name.to_string()), (RING_VAR, file.as_raw_fd().to_string()), (PARENT_VAR, raw::getpid().to_string())];
    let env: Vec<(OsString, OsString)> = env::vars_os()
        .filter(|(k, _)| own.iter().all(|(o, _)| k != o))
        .chain(own.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))))
        .collect();
    let args = [entry.name, "--exact", "--include-ignored", "--nocapture", "--quiet", "--test-threads=1"].map(OsStr::new);
    let Started { pid, pidfd } = Launch {
        args: &args,
        env: &env,
        stdout: Some(write.as_fd()),
        stderr: Some(write.as_fd()),
        keep: &[file.as_fd()],
        own_group: true,
        ..Launch::default()
    }
    .start()?;
    // The child holds its own copies; these would keep the pipe open after it ends.
    drop(write);
    drop(file);
    relay::relay(Watch::Spawned { pidfd, pid, output }, &ring)
}

/// In the re-exec'd child running the test `name`, its ring; `None` in any other process. A child
/// whose parent is gone, or whose ring is not where the environment says, ends here.
pub(super) fn child_ring(name: &str) -> Option<RingFile<Producer>> {
    if env::var_os(TEST_VAR).as_deref() != Some(OsStr::new(name)) {
        return None;
    }
    let parent = env::var(PARENT_VAR).ok().and_then(|p| p.parse::<i32>().ok());
    // Asked first: a parent that dies from here on takes the child with it.
    if sys::die_with_parent().is_err() || parent != Some(raw::getppid()) {
        exit_now(EXIT_ORPHANED);
    }
    let Some(fd) = env::var(RING_VAR).ok().and_then(|v| v.parse::<RawFd>().ok()).filter(|fd| *fd >= 0) else {
        exit_now(EXIT_BROKEN);
    };
    // SAFETY: `F_GETFD` reads the descriptor's flags and nothing else, for any number.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        exit_now(EXIT_BROKEN);
    }
    // SAFETY: `fd` is open (checked just above): the spawn's file actions kept the ring's memfd at
    // that number across the `exec`, and nothing in this process closes it; it is only mapped.
    let fd = unsafe { BorrowedFd::borrow_raw(fd) };
    match RingFile::join_fd(fd) {
        Ok(ring) => Some(ring),
        Err(_) => exit_now(EXIT_BROKEN),
    }
}
