//! The relay: on the test thread, one `poll` over the process's output pipe and its pidfd, each
//! line of output printed into libtest's capture as it comes (`print!` is the one way in), the
//! ring drained at every wake; at the process's end, its group killed and the pipe drained to its
//! end, for at most [`DRAIN`].
//!
//! Draining while the process runs is what lets it write more than a pipe holds (64 KiB): a relay
//! that read only at the end would leave a process that floods its output blocked for ever on a
//! full pipe.

use core::{fmt, time::Duration};
use std::{
    format,
    io::{self, PipeReader, Read as _},
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    print,
    process::ExitStatus,
    str,
    string::{String, ToString},
    time::Instant,
    vec,
    vec::Vec,
};

use forkserver::WorkerHandle;
use worldports::Signal;

use crate::{Record, RingFile, death::Fault, kernel as raw, ring::Consumer, sys};

/// How long the pipe may stay open once the process has ended and its group is killed: a process
/// outside the group (one that left it with `setsid`) may still hold the write end.
pub(super) const DRAIN: Duration = Duration::from_secs(5);

/// The bytes one read takes from the pipe.
const CHUNK: usize = 64 * 1024;

/// The process the relay watches, and how its end shows.
pub(super) enum Watch {
    /// A worker of the fork server, which kills the worker's group and reaps it: the pidfd hangs
    /// up at the reap, and the exit status is read from it.
    Served(WorkerHandle),
    /// A re-exec'd child of this process: its pidfd is readable at its exit; the relay kills its
    /// group, reads its status and reaps it.
    Spawned {
        /// The child's pidfd.
        pidfd: OwnedFd,
        /// The child's PID, also its group's id.
        pid: i32,
        /// The read end of its output.
        output: PipeReader,
    },
}

impl Watch {
    fn output(&self) -> &PipeReader {
        match self {
            Self::Served(f) => f.output(),
            Self::Spawned { output, .. } => output,
        }
    }
    fn pidfd(&self) -> BorrowedFd<'_> {
        match self {
            Self::Served(f) => f.pidfd(),
            Self::Spawned { pidfd, .. } => pidfd.as_fd(),
        }
    }
    /// What the pidfd is polled for: the reap (a hang-up, always reported) for a worker, the exit
    /// for a child of this process, which reaps it itself.
    fn events(&self) -> i16 {
        match self {
            Self::Served(_) => 0,
            Self::Spawned { .. } => libc::POLLIN,
        }
    }
    /// Kills the ended process's group and returns its exit status, reaping it if it is ours.
    fn end(&self) -> io::Result<ExitStatus> {
        match self {
            Self::Served(f) => f
                .exit_status()
                .map_err(io::Error::other)?
                .ok_or_else(|| io::Error::other("the worker's pidfd hung up before its exit status was set")),
            Self::Spawned { pidfd, pid, .. } => {
                // Before the reap: the zombie keeps the group's id from being given to anyone else.
                let _ = raw::kill_group(*pid, Signal::KILL);
                let status = sys::ended_status(pidfd.as_fd())?.ok_or_else(|| io::Error::other("the child's pidfd was readable before it ended"))?;
                sys::reap(pidfd.as_fd())?;
                Ok(status)
            }
        }
    }
}

/// What the process's ring held of its body's end.
pub(super) enum Reported {
    /// The body returned: an isolated body answers nothing, so the record carries no value.
    Returned,
    /// The body panicked with this text.
    Panicked(String),
}

/// How the process ended: what its ring reported, if anything, its exit status as the kernel
/// gave it (a signal's number included), and the fault handler's report, if it made one.
pub(super) struct Ending {
    pub(super) reported: Option<Reported>,
    pub(super) status: ExitStatus,
    pub(super) fault: Option<Fault>,
}

/// Relays `watch`'s output into libtest's capture until the process ends and its output closes
/// (or [`DRAIN`] passes), and returns how it ended.
pub(super) fn relay(watch: Watch, ring: &RingFile<Consumer>) -> io::Result<Ending> {
    let mut lines = Lines::default();
    let mut records = Records::default();
    let mut open = true;
    let mut chunk = vec![0; CHUNK];
    loop {
        let mut fds = Vec::with_capacity(2);
        fds.push(pollfd(watch.pidfd(), watch.events()));
        if open {
            fds.push(pollfd(watch.output().as_fd(), libc::POLLIN));
        }
        poll(&mut fds, None)?;
        let ended = fds[0].revents != 0;
        let readable = fds.get(1).is_some_and(|p| p.revents != 0);
        if readable {
            open = lines.read(watch.output(), &mut chunk)?;
        }
        ring.drain(|r| records.take(r));
        if ended {
            break;
        }
    }
    let status = watch.end()?;
    let deadline = Instant::now() + DRAIN;
    while open {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            lines.finish();
            note(&format_args!(
                "isolated test: its output was cut {} s after it ended: a process outside its group still holds it",
                DRAIN.as_secs()
            ));
            break;
        }
        let mut fds = [pollfd(watch.output().as_fd(), libc::POLLIN)];
        if poll(&mut fds, Some(left))? > 0 {
            open = lines.read(watch.output(), &mut chunk)?;
        }
    }
    lines.finish();
    ring.drain(|r| records.take(r));
    let reported = records.panicked.map(Reported::Panicked).or_else(|| records.returned.then_some(Reported::Returned));
    Ok(Ending {
        reported,
        status,
        fault: records.fault,
    })
}

/// A `pollfd` of `fd` for `events`; `fd` stays open for the poll, which borrows it.
fn pollfd(fd: BorrowedFd<'_>, events: i16) -> libc::pollfd {
    libc::pollfd {
        fd: fd.as_raw_fd(),
        events,
        revents: 0,
    }
}

/// `poll`, again after a signal interrupts it.
fn poll(fds: &mut [libc::pollfd], timeout: Option<Duration>) -> io::Result<usize> {
    loop {
        match raw::poll(fds, timeout) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            r => return r,
        }
    }
}

/// Prints one line of cleantest's own into libtest's capture, beside the test's output.
pub(super) fn note(text: &dyn fmt::Display) {
    emit(&format!("cleantest: {text}\n"));
}

/// Prints `text` into libtest's capture of this thread (or to standard output, uncaptured).
#[expect(clippy::print_stdout, reason = "libtest's capture is reached only through `print!`")]
fn emit(text: &str) {
    print!("{text}");
}

/// The output read so far that ends in no newline yet.
#[derive(Default)]
struct Lines {
    partial: Vec<u8>,
}

impl Lines {
    /// Reads what the pipe holds and prints each whole line; `false` at the pipe's end.
    fn read(&mut self, from: &PipeReader, chunk: &mut [u8]) -> io::Result<bool> {
        let n = loop {
            match (&*from).read(chunk) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                r => break r?,
            }
        };
        if n == 0 {
            return Ok(false);
        }
        self.partial.extend_from_slice(&chunk[..n]);
        if let Some(last) = self.partial.iter().rposition(|&b| b == b'\n') {
            let rest = self.partial.split_off(last + 1);
            emit(&String::from_utf8_lossy(&self.partial));
            self.partial = rest;
        }
        if self.partial.len() >= CHUNK {
            // A line this long is shown in pieces, so output with no newline never grows the
            // buffer without bound; a character cut at the chunk's end waits for its rest.
            let keep = match str::from_utf8(&self.partial) {
                Err(e) if e.error_len().is_none() => self.partial.len() - e.valid_up_to(),
                _ => 0,
            };
            let rest = self.partial.split_off(self.partial.len() - keep);
            emit(&String::from_utf8_lossy(&self.partial));
            self.partial = rest;
        }
        Ok(true)
    }
    /// Prints what is left, a line without its newline, with one.
    fn finish(&mut self) {
        if !self.partial.is_empty() {
            let mut text = String::from_utf8_lossy(&self.partial).into_owned();
            text.push('\n');
            emit(&text);
            self.partial.clear();
        }
    }
}

/// What the process's ring held: that its body returned, or its panic; and the fault handler's report.
#[derive(Default)]
struct Records {
    returned: bool,
    panicked: Option<String>,
    fault: Option<Fault>,
}

impl Records {
    fn take(&mut self, record: &[u8]) {
        let Some((&kind, rest)) = record.split_first() else { return };
        match Record::from_byte(kind) {
            Some(Record::Outcome) => self.returned = true,
            Some(Record::Panicked) => self.panicked = Some(String::from_utf8_lossy(rest).to_string()),
            Some(Record::Fault) => self.fault = Fault::from_record(rest),
            _ => {}
        }
    }
}
