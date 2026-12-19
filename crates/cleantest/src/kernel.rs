//! The runner's kernel rule: a test runs on Linux 7.0 or later, or is refused before it checks
//! anything.

/// Refuses the test when the running kernel is older than Linux 7.0. Every door a test enters
/// by (`expect`, `s.expect`, a polled check, `table`, a scenario's load, `Sim::run`) calls it
/// first. The host reads `uname(2)` once per process (a `OnceLock`), so every later call is a
/// load of that result.
///
/// # Panics
///
/// When the kernel is older than Linux 7.0, or its release names no version: the test fails
/// with [`KernelTooOld`]'s message.
use worldports::KernelTooOld;
use worldports_host::running_kernel;

#[track_caller]
pub(crate) fn require_kernel() {
    refuse_older(&running_kernel().map(drop));
}

/// Fails the test with the refusal, if there is one.
#[track_caller]
fn refuse_older(checked: &Result<(), KernelTooOld>) {
    if let Err(e) = checked {
        panic!("cleantest: {e}");
    }
}

#[cfg(test)]
mod tests {
    use worldports::KernelVersion;

    use super::{refuse_older, require_kernel};

    #[test]
    #[should_panic(expected = "cleantest: the kernel is `6.8.0-31-generic`, and worldports needs Linux 7.0 or later")]
    fn an_older_kernel_is_refused_with_the_typed_error() {
        refuse_older(&KernelVersion::check_release("6.8.0-31-generic").map(drop));
    }

    #[test]
    fn the_running_kernel_passes() {
        require_kernel();
    }
}
