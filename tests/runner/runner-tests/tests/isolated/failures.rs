//! How an isolated test fails: a panic in its body fails it with the panic's own text and location;
//! a body ended by a signal fails it naming the signal, what it means, and the fault the worker's
//! handler reported.

use std::{
    io::{self, Write as _},
    mem, process, ptr, thread,
    time::Duration,
};

use cleantest::isolated_test;

use super::second_run;

/// The body panics: the test fails with the body's message, which `should_panic` matches.
#[isolated_test]
#[should_panic(expected = "the SPX book is crossed")]
fn a_panic_in_the_body_fails_the_test_with_its_message() {
    panic!("the SPX book is crossed");
}

/// The line of `crosses_the_book`'s panic, for its outer case.
const PANIC_LINE: u32 = line!() + 5;

#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn crosses_the_book() {
    panic!("bid 4801 over ask 4800");
}

/// The failure names where the body panicked, not where the test process re-raised it.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn the_failure_names_where_the_body_panicked() {
    let run = second_run("crosses_the_book", &["isolated::failures::crosses_the_book", "--exact", "--ignored"], &[], Duration::from_secs(60));
    assert!(!run.status.success(), "the test passed:\n{}", run.stdout);
    let at = format!("bid 4801 over ask 4800 (at tests/runner/runner-tests/tests/isolated/failures.rs:{PANIC_LINE}:5)");
    assert!(run.stdout.contains(&at) || run.stderr.contains(&at), "no `{at}` in:\n{}\n{}", run.stdout, run.stderr);
}

/// Turns core files off for this process, so the crashing cases leave nothing on disk.
fn no_core_files() {
    let zero = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: a valid `rlimit` for `RLIMIT_CORE`.
    unsafe { libc::setrlimit(libc::RLIMIT_CORE, &raw const zero) };
}

#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn aborts() {
    no_core_files();
    process::abort();
}

#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn writes_through_a_null_pointer() {
    no_core_files();
    // SAFETY: deliberately not safe: a write to an unmapped low address, to fault.
    unsafe { ptr::write_volatile(ptr::without_provenance_mut::<u8>(0x10), 1) };
}

/// An address no x86-64 page can have: its upper bits do not repeat bit 47, so the CPU raises a
/// general-protection fault and the kernel gives no address.
#[cfg(target_arch = "x86_64")]
const NON_CANONICAL: usize = 0x8000_0000_0000_0000;

#[cfg(target_arch = "x86_64")]
#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn writes_through_a_non_canonical_pointer() {
    no_core_files();
    // SAFETY: deliberately not safe: a write through an address no mapping can have, to fault.
    unsafe { ptr::write_volatile(ptr::without_provenance_mut::<u8>(NON_CANONICAL), 1) };
}

#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn raises_sigsegv() {
    no_core_files();
    // SAFETY: a signal number; the fault handler reports it and the process ends by it.
    unsafe { libc::raise(libc::SIGSEGV) };
}

#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn is_sent_sigsegv_by_another_process() {
    no_core_files();
    let me = i32::try_from(process::id()).expect("a PID");
    // The child signals only once the parent has printed its PID: it waits for a byte on a
    // pipe, so the line the outer case reads is out before the parent dies.
    let mut go = [0; 2];
    // SAFETY: `go` is a writable array of two descriptors.
    assert_eq!(unsafe { libc::pipe2(go.as_mut_ptr(), libc::O_CLOEXEC) }, 0, "pipe2");
    let [read_end, write_end] = go;
    // SAFETY: the child calls only `read`, `kill` and `_exit`, each async-signal-safe.
    let child = unsafe { libc::fork() };
    if child == 0 {
        let mut byte = 0_u8;
        // SAFETY: a one-byte read into `byte`, on the pipe's read end, which the child holds.
        unsafe { libc::read(read_end, (&raw mut byte).cast(), 1) };
        // SAFETY: the parent's PID and a signal number.
        unsafe { libc::kill(me, libc::SIGSEGV) };
        // SAFETY: an integer status.
        unsafe { libc::_exit(0) };
    }
    println!("sender {child}");
    io::stdout().flush().expect("flush");
    // SAFETY: a one-byte write from a live byte, on the pipe's write end, which this process holds.
    assert_eq!(unsafe { libc::write(write_end, [1_u8].as_ptr().cast(), 1) }, 1, "the go byte");
    thread::sleep(Duration::from_secs(30));
}

#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn is_sent_sigsegv_by_a_timer() {
    no_core_files();
    // SAFETY: `sigevent` is plain data; all-zero is a valid value, its fields set below.
    let mut event: libc::sigevent = unsafe { mem::zeroed() };
    event.sigev_notify = libc::SIGEV_SIGNAL;
    event.sigev_signo = libc::SIGSEGV;
    let mut timer: libc::timer_t = ptr::null_mut();
    // SAFETY: `event` and `timer` are valid for the call; the timer is this process's.
    assert_eq!(unsafe { libc::timer_create(libc::CLOCK_MONOTONIC, &raw mut event, &raw mut timer) }, 0, "timer_create");
    let soon = libc::itimerspec {
        it_interval: libc::timespec { tv_sec: 0, tv_nsec: 0 },
        it_value: libc::timespec { tv_sec: 0, tv_nsec: 1_000_000 },
    };
    // SAFETY: `timer` was just created; `soon` is a valid `itimerspec`, and no old value is asked for.
    assert_eq!(unsafe { libc::timer_settime(timer, 0, &raw const soon, ptr::null_mut()) }, 0, "timer_settime");
    thread::sleep(Duration::from_secs(30));
}

#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn kills_itself() {
    let me = i32::try_from(process::id()).expect("a PID");
    // SAFETY: `kill` with this process's own PID and a signal number.
    unsafe { libc::kill(me, libc::SIGKILL) };
}

/// The failure text of the inner test `name`, run in a second run of this binary; the run must fail.
fn failure_of(name: &str) -> String {
    let path = format!("isolated::failures::{name}");
    let run = second_run(name, &[&path, "--exact", "--ignored"], &[], Duration::from_secs(60));
    let text = format!("{}{}", run.stdout, run.stderr);
    assert!(!run.status.success(), "the test passed:\n{text}");
    text
}

/// A body ended by `abort` fails naming `SIGABRT` and what it means.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn an_abort_fails_naming_sigabrt() {
    let text = failure_of("aborts");
    assert!(text.contains("isolated test `isolated::failures::aborts` killed by SIGABRT (abort: "), "{text}");
}

/// A write to address 0x10 fails naming the invalid access, its address and `SEGV_MAPERR`.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_null_write_fails_naming_the_address_and_segv_maperr() {
    let text = failure_of("writes_through_a_null_pointer");
    assert!(
        text.contains("made an invalid memory access at 0x10 (SEGV_MAPERR: nothing is mapped there): killed by SIGSEGV (invalid memory access)"),
        "{text}"
    );
}

/// A body killed by `SIGKILL` fails naming it.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_self_kill_fails_naming_sigkill() {
    let text = failure_of("kills_itself");
    assert!(text.contains("isolated test `isolated::failures::kills_itself` killed by SIGKILL (killed from outside"), "{text}");
}

/// A write through a non-canonical address fails naming a general-protection fault, with no
/// address: the kernel gives none.
#[cfg(target_arch = "x86_64")]
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_non_canonical_write_fails_naming_a_general_protection_fault_and_no_address() {
    let text = failure_of("writes_through_a_non_canonical_pointer");
    assert!(
        text.contains("made a general-protection fault (such as an access through a non-canonical address), at an address the kernel does not give (SI_KERNEL): killed by SIGSEGV"),
        "{text}"
    );
    assert!(!text.contains(" at 0x"), "{text}");
}

/// A body that raises `SIGSEGV` fails naming the signal as sent, by its own process, and no access.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_raised_sigsegv_fails_as_sent_not_as_an_access() {
    let text = failure_of("raises_sigsegv");
    assert!(
        text.contains("was sent SIGSEGV by process ") && text.contains("(SI_TKILL: sent with tgkill or raise): killed by SIGSEGV"),
        "{text}"
    );
    assert!(!text.contains("made an invalid memory access"), "{text}");
}

/// A `SIGSEGV` another process sends fails naming that process as the sender.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_sigsegv_from_another_process_names_the_sender() {
    let text = failure_of("is_sent_sigsegv_by_another_process");
    let sender = text.split("sender ").nth(1).and_then(|t| t.split_whitespace().next()).expect("the sender's PID");
    assert!(text.contains(&format!("was sent SIGSEGV by process {sender} (SI_USER: sent with kill): killed by SIGSEGV")), "{text}");
}

/// A `SIGSEGV` a POSIX timer sends fails naming the timer, and no sender: its `si_pid` holds the
/// timer's id, not a process.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_timer_s_sigsegv_names_the_timer_and_no_sender() {
    let text = failure_of("is_sent_sigsegv_by_a_timer");
    assert!(text.contains("was sent SIGSEGV (SI_TIMER: a POSIX timer expired): killed by SIGSEGV"), "{text}");
    assert!(!text.contains("by process"), "{text}");
}
