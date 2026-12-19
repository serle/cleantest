//! The machine's clock as a test world shows it: nanoseconds since this process first asked, so
//! a report's times are short and every world of the process agrees on them.

use std::sync::OnceLock;

use worldports::WallTime;

/// A reading of one of the kernel's clocks, in nanoseconds.
#[expect(unsafe_code, reason = "the one read of the machine's clock a test world makes")]
fn read(clock: libc::clockid_t) -> i128 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the call writes one `timespec` through a live, writable pointer, and Linux has
    // both clocks this module names.
    unsafe { libc::clock_gettime(clock, &raw mut ts) };
    i128::from(ts.tv_sec) * 1_000_000_000 + i128::from(ts.tv_nsec)
}

/// `CLOCK_MONOTONIC` at time zero.
fn zero() -> i128 {
    static ZERO: OnceLock<i128> = OnceLock::new();
    *ZERO.get_or_init(|| read(libc::CLOCK_MONOTONIC))
}

/// The time.
pub(crate) fn now() -> u64 {
    let zero = zero();
    at_monotonic(read(libc::CLOCK_MONOTONIC), zero)
}

fn at_monotonic(nanos: i128, zero: i128) -> u64 {
    u64::try_from(nanos - zero).unwrap_or(0)
}

/// The time at which `CLOCK_MONOTONIC` reads `nanos`; zero for an instant before time zero.
pub(crate) fn of_monotonic(nanos: u64) -> u64 {
    at_monotonic(i128::from(nanos), zero())
}

/// The calendar time at time zero.
pub(crate) fn wall_at_zero() -> WallTime {
    let nanos = read(libc::CLOCK_REALTIME) - i128::from(now());
    WallTime::from_unix_nanos(i64::try_from(nanos).unwrap_or(i64::MAX))
}
