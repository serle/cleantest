//! `DeclinedCall`: a call the test's world would not make, kept in the world until a test takes it.

use core::{fmt, panic::Location};
use std::{borrow::ToOwned, format, path::Path, string::String, thread};

use crate::fs::{AFTER_END, is_view, model_path, parts};
use cleantest_report::{Report, Sink};

/// A call the test's world refused (an undeclared endpoint, a system call, a `/proc` read): which
/// part, which call, where the SUT made it and on which thread, and why.
///
/// Not a step's refusal (`Sut::Refusal`, a verb's `Err`, checked by `expect_error:`): a declined
/// call is the world declining an outside call the SUT made. The world records it when the call is
/// made, before the call's panic can be caught by the SUT's fallback, a spawned task or a
/// `catch_unwind`; the world's end fails the test with every declined call no test took
/// (`expect_declined:` or `s.expect_declined()` in a scenario, `w.take_declined()` on a world built
/// in code).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclinedCall {
    part: &'static str,
    call: String,
    message: String,
    site: &'static Location<'static>,
    thread: String,
    /// The process that made the call, when it has a name.
    process: Option<String>,
}

impl DeclinedCall {
    pub(crate) fn new(part: &'static str, call: String, message: String, site: &'static Location<'static>) -> Self {
        let t = thread::current();
        let thread = t.name().map_or_else(|| format!("{:?}", t.id()), str::to_owned);
        Self {
            part,
            call,
            message,
            site,
            thread,
            process: None,
        }
    }
    /// The same call, made by the process `name`; by the test's own when it is empty.
    pub(crate) fn made_by(mut self, name: &str) -> Self {
        self.process = (!name.is_empty()).then(|| name.to_owned());
        self
    }
    /// The order declined calls are taken in: part, call, site, message.
    pub(crate) fn order_key(&self) -> (&str, &str, &str, u32, &str) {
        (self.part, &self.call, self.site.file(), self.site.line(), &self.message)
    }
    /// The part that declined: `fs`, `os`, `shm`, or the port or table's name for an endpoint
    /// or a store.
    #[must_use]
    pub fn part(&self) -> &str {
        self.part
    }
    /// The call, as the journal writes it: `read /proc/meminfo`.
    #[must_use]
    pub fn call(&self) -> &str {
        &self.call
    }
    /// The reason the world declined the call, naming what the test needs instead.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
    /// Returns whether the host model is what would answer this call: such a declined call is
    /// never taken, so no test depends on its being declined. A call on an ended world is always
    /// declined, whatever it is.
    pub(crate) fn is_answered_later(&self) -> bool {
        self.message != AFTER_END && is_answered_later(self.part, &self.call)
    }
}

/// The file calls that read: on a `/proc`, `/sys` or `/dev` path, the host model's projection
/// answers them, or they stay declined until it projects the path.
const READS: &[&str] = &[
    "open",
    "open_at",
    "open_dir",
    "read",
    "read_to_string",
    "read_dir",
    "read_link",
    "metadata",
    "symlink_metadata",
    "stat_at",
    "statfs",
    "statx",
    "real_path",
    "xattr_get",
];

/// Returns whether a declined call on `part` written `call` is one the host model would answer
/// once it describes that part of the machine, so no door takes it: an `ioctl` or `io_uring` opcode on `os` (until the host model
/// covers it), or a read of a `/proc`, `/sys` or `/dev` path on `fs` (answered by the host
/// model's projection, or declined until it projects the path). An empty `part` (a pattern
/// naming no part) is either. The loader declines no lookup: `world.libraries` answers each.
/// Every other declined call is always declined (an undeclared endpoint or store, a
/// stop signal aimed at a participant, a call on an ended world), and a test may take it.
#[doc(hidden)]
#[must_use]
pub fn is_answered_later(part: &str, call: &str) -> bool {
    let call = call.trim();
    let (verb, _) = call.split_once(char::is_whitespace).map_or((call, ""), |(v, r)| (v, r.trim()));
    let opcode = || verb == "ioctl" || verb.starts_with("io_uring");
    let host_read = || (READS.contains(&verb) || is_host_path(verb)) && call.split(|c: char| c.is_whitespace() || c == '"' || c == '\'').any(is_host_path);
    match part {
        "os" => opcode(),
        "fs" => host_read(),
        "" => opcode() || host_read(),
        _ => false,
    }
}

/// Returns whether `t`, an absolute path, names `/proc`, `/sys` or `/dev` once `.` and `..` are
/// read (`/etc/../proc/self/status` does), outside `/dev/shm`, the model tmpfs whose files are the
/// world's own.
fn is_host_path(t: &str) -> bool {
    if !t.starts_with('/') {
        return false;
    }
    let p = parts(Path::new(t));
    let model = model_path(&p);
    is_view(&p) && model != "/dev/shm" && !model.starts_with("/dev/shm/")
}

/// Why a declined call of the host model is never taken: how much of the machine the model
/// describes is cleantest's matter, and a test that expected the call to be declined would fail
/// for a reason its program has no part in.
#[doc(hidden)]
pub const ANSWERED_LATER: &str = "may not be expected to be declined (`expect_declined:`, `s.expect_declined()`, `w.take_declined()`): it asks the machine something (an `ioctl`, an `io_uring` opcode, a read of `/proc`, `/sys` or `/dev`) that cleantest's simulated machine does not describe; declare the file it reads under `world.fs.files:`, or keep the call out of the test";

impl fmt::Display for DeclinedCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.process {
            Some(name) => write!(f, "`{name}`'s")?,
            None => f.write_str("the SUT's")?,
        }
        write!(
            f,
            " call `{}.{}` (at {}:{}, thread {}) was declined: {}",
            self.part,
            self.call,
            self.site.file(),
            self.site.line(),
            self.thread,
            self.message
        )
    }
}

/// `{ part: fs, call: read /proc/meminfo, participant: sut, at: src/desk.rs:12, thread: main,
/// message: … }`. The participant is the process that made the call: `sut` for the test's own,
/// else the process's name.
impl Report for DeclinedCall {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("part", self.part);
            m.entry("call", self.call.as_str());
            m.entry("participant", self.process.as_deref().unwrap_or("sut"));
            m.entry_with("at", |o: Sink<'_>| o.text(format_args!("{}:{}", self.site.file(), self.site.line())));
            m.entry("thread", self.thread.as_str());
            m.entry("message", self.message.as_str());
        });
    }
}

#[cfg(test)]
mod tests {
    use core::panic::Location;
    use std::{borrow::ToOwned, vec};

    use super::{AFTER_END, is_answered_later};
    use crate::{Journal, SimClock};

    #[test]
    fn only_the_listed_calls_are_answered_later() {
        for (part, call) in [
            ("os", "ioctl 3 PAGEMAP_SCAN"),
            ("os", "io_uring_enter IORING_OP_URING_CMD"),
            ("fs", "read /proc/self/smaps"),
            ("fs", "/sys/kernel"),
            ("", "read_to_string /dev/nvidia0"),
        ] {
            assert!(is_answered_later(part, call), "{part} {call}");
        }
        for (part, call) in [
            ("os", "kill 1 STOP"),
            ("os", ""),
            ("loader", "symbol"),
            ("loader", "open libtoy.so.1"),
            ("loader", "symbol toy_init"),
            ("fs", "write /sys/kernel/mm/transparent_hugepage/enabled"),
            ("fs", "read /etc/desk.toml"),
            ("fs", "read /dev/shm/orders"),
            ("quotes", "call \"/proc/meminfo\""),
            ("", "kill 1 STOP"),
        ] {
            assert!(!is_answered_later(part, call), "{part} {call}");
        }
    }

    #[test]
    fn a_take_leaves_a_call_answered_later_in_the_world() {
        let j = Journal::new(SimClock::at_zero());
        let at = Location::caller();
        j.decline("os", "ioctl 3 PAGEMAP_SCAN".to_owned(), "no inventory entry models it".to_owned(), at);
        j.decline("os", "kill 1 Stop".to_owned(), "a stop signal aimed at a participant".to_owned(), at);
        j.decline("os", "ioctl 4 PAGEMAP_SCAN".to_owned(), AFTER_END.to_owned(), at);
        let taken: vec::Vec<_> = j.take_takeable().iter().map(|r| r.call().to_owned()).collect();
        assert_eq!(taken, ["ioctl 4 PAGEMAP_SCAN", "kill 1 Stop"]);
        let left = j.answered_later();
        assert_eq!(left.len(), 1);
        assert!(left[0].contains("`os.ioctl 3 PAGEMAP_SCAN`"), "{left:?}");
        assert_eq!(j.declined_count(), 1);
    }
}
