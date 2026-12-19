//! A plain function run in a second process of this binary: the child is this binary started
//! again with the function's place in its environment, and a constructor runs it before `main`.
//!
//! ```text
//!   parent: PLAIN_VAR = request(host, body)      child: .init_array ─► entry
//!                                                   no such variable ─► return: an ordinary start
//!                                                   run the constructors after this one
//!                                                   forget the variable; SIGPIPE ignored
//!                                                   host(body), which ends the process
//! ```
//!
//! A function needs no attribute and no test of its own for this, as a closure could not cross
//! the `exec`: its place in the binary is the same in both processes. A binary that holds
//! the constructor looks through its environment once more at its start, and does nothing else there.

use core::{
    ffi::{CStr, c_char, c_int},
    mem,
};
use std::{ffi::CString, format, string::String};

use crate::run::{Constructor, anchor, later_constructors, variable};

/// The variable that says what to run: three places, in hexadecimal.
pub const PLAIN_VAR: &str = "CLEANTEST_PLAIN";

/// What a child runs its function through: it ends the process, having said how the function
/// ended.
pub type Host = fn(fn()) -> !;

/// The entry, among the binary's constructors. Not `#[used]`: [`request`] names it, which
/// brings it into every binary that can start such a child. Not under Miri, which has no
/// process to start.
#[cfg(not(miri))]
#[unsafe(link_section = ".init_array")]
static ENTRY: Constructor = entry;

#[cfg(not(miri))]
fn entry_slot() -> usize {
    (&raw const ENTRY).addr()
}
#[cfg(miri)]
fn entry_slot() -> usize {
    anchor()
}

/// Returns the value of [`PLAIN_VAR`] that has a child of this binary run `body` through `host`.
#[must_use]
pub fn request(host: Host, body: fn()) -> String {
    let place = |addr: usize| addr.wrapping_sub(anchor());
    format!("{:016x}{:016x}{:016x}", place(entry_slot()), place(host as usize), place(body as usize))
}

/// The addresses a request names in this process; `None` for a request of another binary.
fn read(value: &[u8]) -> Option<(usize, usize)> {
    let place = |i: usize| usize::from_str_radix(str::from_utf8(value.get(i * 16..(i + 1) * 16)?).ok()?, 16).ok().map(|p| p.wrapping_add(anchor()));
    (value.len() == 48 && place(0)? == entry_slot()).then_some((place(1)?, place(2)?))
}

/// The constructor: an ordinary start returns at once.
///
/// # Safety
///
/// Called by the C library's start-up with the process's own `argv` and `envp`.
#[cfg_attr(miri, expect(dead_code, reason = "Miri starts no process"))]
unsafe extern "C" fn entry(argc: c_int, argv: *const *const c_char, envp: *const *const c_char) {
    // SAFETY: `envp` is the process's environment (this fn's `# Safety`).
    let Some(value) = (unsafe { variable(envp, PLAIN_VAR) }) else { return };
    let Some((host, body)) = read(value) else {
        for part in ["cleantest: ", PLAIN_VAR, " names a function of another build of this binary\n"] {
            // SAFETY: `write` reads `part.len()` bytes of a live string.
            unsafe { libc::write(2, part.as_ptr().cast(), part.len()) };
        }
        crate::exit_now(70);
    };
    // SAFETY: `request` wrote the place of a `Host` of this binary (its entry's place, checked
    // above, says it is this binary), and a function is at one place in every process of it.
    let host = unsafe { mem::transmute::<usize, Host>(host) };
    // SAFETY: as above, of a `fn()`.
    let body = unsafe { mem::transmute::<usize, fn()>(body) };
    // SAFETY: the constructors after this one have not run, and nothing else calls them: `host`
    // never returns to the C library's loop.
    unsafe { later_constructors(entry_slot(), argc, argv, envp) };
    let name = CString::new(PLAIN_VAR).unwrap_or_default();
    // SAFETY: the process has the threads its constructors started and no other, and they read
    // no environment of ours; `value` is not used after this.
    unsafe { libc::unsetenv(CStr::as_ptr(&name)) };
    // SAFETY: `signal` sets one disposition; ignoring `SIGPIPE` is what the Rust runtime does
    // before `main`, which never runs here.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
    host(body)
}

#[cfg(test)]
mod tests {
    use super::{read, request};

    fn host(_: fn()) -> ! {
        panic!("not called")
    }
    fn body() {}

    #[test]
    #[cfg_attr(miri, ignore = "Miri gives a function a new address each time it is named")]
    fn a_request_reads_back_in_the_binary_that_made_it_and_in_no_other() {
        let said = request(host, body);
        assert_eq!(read(said.as_bytes()), Some((host as *const () as usize, body as *const () as usize)));
        let other = std::format!("{:016x}{}", 1, &said[16..]);
        assert_eq!([read(other.as_bytes()), read(b""), read(&said.as_bytes()[1..])], [None; 3]);
    }
}
