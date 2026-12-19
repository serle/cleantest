//! How a started process ended, as the test compares it.

use std::{format, string::String};

use cleantest_report::{Report, Sink};
use worldports::Signal;

use super::wire::ChildValue;

/// How a child ended: what `child.wait()` returns, compared in a test as
/// `exited: { Ok: .. }`, `panicked: <message>` or `signalled: SIGKILL`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChildOutcome {
    /// Its verb returned this value.
    Exited(ChildValue),
    /// Its verb panicked with this message.
    Panicked(String),
    /// This signal ended it.
    Signalled(Signal),
}

impl Report for ChildOutcome {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            match self {
                Self::Exited(v) => m.entry("exited", v),
                Self::Panicked(msg) => m.entry("panicked", msg),
                Self::Signalled(s) => m.entry("signalled", &signal_name(*s)),
            };
        });
    }
}

/// A signal's name as a report shows it: `SIGKILL`.
pub(crate) fn signal_name(s: Signal) -> String {
    match s.raw() {
        libc::SIGKILL => "SIGKILL".into(),
        libc::SIGTERM => "SIGTERM".into(),
        libc::SIGABRT => "SIGABRT".into(),
        libc::SIGSEGV => "SIGSEGV".into(),
        libc::SIGBUS => "SIGBUS".into(),
        libc::SIGUSR1 => "SIGUSR1".into(),
        libc::SIGUSR2 => "SIGUSR2".into(),
        n => format!("signal {n}"),
    }
}
