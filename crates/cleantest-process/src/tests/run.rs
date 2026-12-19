//! A run process, by the entry that runs one thread: the body's text and answer through the
//! ring, the trap's answers and reports, the parent's death, and the addresses of two runs.

use core::{
    ffi::{c_char, c_int, c_void},
    hint::black_box,
    ptr,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    io::{Read as _, Seek as _},
    os::fd::AsFd as _,
    string::{String, ToString as _},
    thread,
    vec::Vec,
};

use crate::{
    kernel,
    launch::Launch,
    run::{
        Bypass, CpuidLeaf, FaultKind, Given, Outcome, Run,
        block::{LOG_ENTRIES, RING_AT, SIMULATED_PID, TAG_REGISTERED, ThreadLog, WINDOW_HI, WINDOW_LO},
        filter::{
            Shape,
            interpreter::{Answer, Call, run},
            program,
        },
        syscall_name,
    },
    sys,
};

/// Runs `body` with the defaults and returns how it ended.
fn outcome(body: fn(&Given<'_>) -> String) -> Outcome {
    Run::default().start(body).expect("the run starts").outcome
}

/// The bypass an outcome must be, by name.
fn bypass(o: Outcome) -> Bypass {
    match o {
        Outcome::Bypass(b) => b,
        other => panic!("the run must end as a bypass, and ended {other:?}"),
    }
}

fn echo(given: &Given<'_>) -> String {
    // SAFETY: no pointer argument.
    let pid = unsafe { libc::getpid() };
    // SAFETY: no pointer argument.
    let ppid = unsafe { libc::getppid() };
    // SAFETY: no pointer argument.
    let tid = unsafe { libc::syscall(libc::SYS_gettid) };
    std::println!("the body writes to standard output");
    std::format!("{}|{}|{pid}|{ppid}|{tid}|{}", given.text, given.seed, env::var("SCENARIO").unwrap_or_default())
}

#[test]
fn a_body_gets_the_scenarios_text_seed_and_environment_and_its_answer_comes_back() {
    let scenario_env = [(OsString::from("SCENARIO"), OsString::from("its own"))];
    let run = Run {
        text: "clock: 12:00\nfiles: none\n",
        seed: 0x5eed,
        env: &scenario_env,
        ..Run::default()
    };
    let ended = run.start(echo).expect("the run starts");
    let Outcome::Finished(answer) = ended.outcome else {
        panic!("the body must finish: {:?}", ended.outcome)
    };
    assert_eq!(answer, std::format!("clock: 12:00\nfiles: none\n|{}|{SIMULATED_PID}|1|{SIMULATED_PID}|its own", 0x5eed));
    assert_eq!(ended.threads, 1, "the entering thread, and no other");
}

fn names_its_environment(_: &Given<'_>) -> String {
    let mut names: Vec<String> = env::vars_os().map(|(k, _)| k.to_string_lossy().into_owned()).collect();
    names.sort();
    names.join(",")
}

#[test]
fn the_run_has_the_scenarios_environment_and_nothing_of_the_tests_or_the_runs_own() {
    let scenario_env = [(OsString::from("B"), OsString::from("2")), (OsString::from("A"), OsString::from("1"))];
    let run = Run { env: &scenario_env, ..Run::default() };
    let Outcome::Finished(names) = run.start(names_its_environment).expect("the run starts").outcome else {
        panic!("the body must finish")
    };
    assert_eq!(names, "A,B");
}

fn opens_a_file(_: &Given<'_>) -> String {
    fs::read_to_string("/etc/hostname").unwrap_or_default()
}

fn reads_the_clock(_: &Given<'_>) -> String {
    std::format!("{:?}", std::time::Instant::now())
}

fn reads_the_clock_by_a_call(_: &Given<'_>) -> String {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the kernel writes one live `timespec`.
    unsafe { libc::syscall(libc::SYS_clock_gettime, libc::CLOCK_MONOTONIC, &raw mut ts) };
    ts.tv_sec.to_string()
}

fn sleeps(_: &Given<'_>) -> String {
    thread::sleep(Duration::from_millis(1));
    String::new()
}

fn waits_with_a_timeout(_: &Given<'_>) -> String {
    let word = AtomicU32::new(0);
    drop(kernel::futex_wait(&word, 0, Some(Duration::from_millis(1))));
    String::new()
}

#[test]
fn a_call_the_trap_does_not_serve_is_reported_by_name_and_ends_the_run() {
    let expected = [
        (opens_a_file as fn(&Given<'_>) -> String, "trap.openat"),
        (reads_the_clock_by_a_call, "trap.clock_gettime"),
        (sleeps, "trap.clock_nanosleep"),
        (waits_with_a_timeout, "trap.futex"),
    ];
    for (body, name) in expected {
        let b = bypass(outcome(body));
        assert_eq!((b.name.as_str(), b.window, b.thread), (name, false, Some(SIMULATED_PID)));
    }
}

fn reads_the_tsc(_: &Given<'_>) -> String {
    // SAFETY: `rdtsc` reads a counter; under the trap it faults instead.
    unsafe { core::arch::x86_64::_rdtsc() }.to_string()
}

fn reads_the_tsc_and_processor(_: &Given<'_>) -> String {
    let mut aux = 0;
    // SAFETY: `rdtscp` reads a counter and writes `aux`; under the trap it faults instead.
    unsafe { core::arch::x86_64::__rdtscp(&raw mut aux) }.to_string()
}

#[test]
fn a_clock_read_that_makes_no_call_faults_and_the_fault_is_named() {
    for (body, kind) in [
        (reads_the_clock as fn(&Given<'_>) -> String, FaultKind::Vdso),
        (reads_the_tsc, FaultKind::Rdtsc),
        (reads_the_tsc_and_processor, FaultKind::Rdtscp),
    ] {
        match outcome(body) {
            Outcome::Fault(f) => assert_eq!((f.kind, f.signal), (kind, libc::SIGSEGV), "{f:?}"),
            other => panic!("the run must end by a {kind:?} fault, and ended {other:?}"),
        }
    }
}

fn asks_the_processor(_: &Given<'_>) -> String {
    let stated = core::arch::x86_64::__cpuid_count(0x4000_0010, 3);
    let unstated = core::arch::x86_64::__cpuid(7);
    std::format!(
        "{:x} {:x} {:x} {:x} / {:x} {:x} {:x} {:x}",
        stated.eax,
        stated.ebx,
        stated.ecx,
        stated.edx,
        unstated.eax,
        unstated.ebx,
        unstated.ecx,
        unstated.edx
    )
}

#[test]
fn cpuid_answers_the_leaves_the_run_states_and_zero_for_the_rest() {
    let leaves = [CpuidLeaf {
        leaf: 0x4000_0010,
        subleaf: 3,
        registers: [0xa, 0xb, 0xc, 0xd],
    }];
    let run = Run { leaves: &leaves, ..Run::default() };
    let Outcome::Finished(answer) = run.start(asks_the_processor).expect("the run starts").outcome else {
        panic!("the body must finish")
    };
    if fs::read_to_string("/proc/cpuinfo").is_ok_and(|c| c.contains("cpuid_fault")) {
        assert_eq!(answer, "a b c d / 0 0 0 0");
    }
}

fn spawns_a_thread(_: &Given<'_>) -> String {
    thread::spawn(|| ()).join().map_or_else(|_| String::from("panicked"), |()| String::from("joined"))
}

#[test]
fn a_thread_the_program_starts_behind_the_simulators_back_is_a_bypass() {
    let b = bypass(outcome(spawns_a_thread));
    assert_eq!((b.name.as_str(), b.thread), ("trap.clone3", Some(SIMULATED_PID)));
}

extern "C" fn handler(_: c_int) {}

fn sets_a_handler(given: &Given<'_>) -> String {
    let signal = if given.text == "segv" { libc::SIGSEGV } else { libc::SIGUSR1 };
    // SAFETY: plain data, valid all zero.
    let mut old: libc::sigaction = unsafe { core::mem::zeroed() };
    // SAFETY: a query: no new action, and the old one written to a live struct.
    let query = unsafe { libc::sigaction(libc::SIGSEGV, ptr::null(), &raw mut old) };
    assert_eq!(query, 0, "a query of the fault handler is allowed");
    assert_ne!(old.sa_sigaction, libc::SIG_DFL, "the trap's handler is the one installed");
    let mut new = old;
    new.sa_sigaction = handler as extern "C" fn(c_int) as usize;
    // SAFETY: a live, initialised action; under the trap the call never returns.
    unsafe { libc::sigaction(signal, &raw const new, ptr::null_mut()) }.to_string()
}

#[test]
fn a_handler_the_program_installs_is_a_bypass_and_a_query_of_the_fault_handler_is_not() {
    for text in ["segv", "usr1"] {
        let run = Run { text, ..Run::default() };
        assert_eq!(bypass(run.start(sets_a_handler).expect("the run starts").outcome).name, "trap.rt_sigaction");
    }
}

fn maps_into_the_window(given: &Given<'_>) -> String {
    let inside = RING_AT + (4 << 30);
    match given.text {
        // SAFETY: under the trap none of these calls is made: the filter hands each to the
        // listener, and the run ends.
        "map" => unsafe {
            libc::mmap(
                ptr::without_provenance_mut(inside),
                4096,
                libc::PROT_READ,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED,
                -1,
                0,
            )
        }
        .addr()
        .to_string(),
        // SAFETY: as above.
        "unmap the ring" => unsafe { libc::munmap(ptr::without_provenance_mut(RING_AT), 4096) }.to_string(),
        // SAFETY: as above.
        "protect" => unsafe { libc::mprotect(ptr::without_provenance_mut(WINDOW_HI - 4096), 8192, libc::PROT_READ) }.to_string(),
        // SAFETY: as above.
        "advise" => unsafe { libc::madvise(ptr::without_provenance_mut(WINDOW_LO - 4096), 8192, libc::MADV_DONTNEED) }.to_string(),
        _ => String::from("an unknown case"),
    }
}

#[test]
fn a_mapping_call_that_touches_the_window_is_a_bypass_that_says_so() {
    for (text, name) in [("map", "trap.mmap"), ("unmap the ring", "trap.munmap"), ("protect", "trap.mprotect"), ("advise", "trap.madvise")] {
        let run = Run { text, ..Run::default() };
        let b = bypass(run.start(maps_into_the_window).expect("the run starts").outcome);
        assert_eq!((b.name.as_str(), b.window), (name, true), "{text}");
    }
}

fn maps_beside_the_window_and_unpoisons_the_vdso(_: &Given<'_>) -> String {
    // SAFETY: an anonymous mapping the kernel places.
    let own = unsafe { libc::mmap(ptr::null_mut(), 8192, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0) };
    // SAFETY: the mapping made above, which nothing points into.
    let protect = unsafe { libc::mprotect(own, 8192, libc::PROT_READ) };
    // SAFETY: the mapping made above, unmapped whole.
    let unmap = unsafe { libc::munmap(own, 8192) };
    // SAFETY: the auxiliary vector's entry is the vDSO's address, an integer.
    let vdso = unsafe { libc::getauxval(libc::AT_SYSINFO_EHDR) };
    // SAFETY: under the trap the filter refuses the call, and nothing changes.
    let unpoison = unsafe { libc::mprotect(ptr::without_provenance_mut(usize::try_from(vdso).expect("an address")), 4096, libc::PROT_READ | libc::PROT_EXEC) };
    let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    std::format!("{} {protect} {unmap} {unpoison} {errno}", own != libc::MAP_FAILED)
}

#[test]
fn the_programs_own_mappings_are_its_own_and_the_vdso_stays_poisoned() {
    let Outcome::Finished(answer) = outcome(maps_beside_the_window_and_unpoisons_the_vdso) else {
        panic!("the body must finish")
    };
    assert_eq!(answer, std::format!("true 0 0 -1 {}", libc::ENOTRECOVERABLE));
}

#[test]
fn a_bypass_kills_the_runs_group_and_nothing_else() {
    let ended = Run::default().start(opens_a_file).expect("the run starts");
    assert!(matches!(ended.outcome, Outcome::Bypass(_)));
    // SAFETY: signal 0 sends nothing: it asks whether the group has a member.
    let group = unsafe { libc::kill(-ended.pid, 0) };
    assert_eq!((group, std::io::Error::last_os_error().raw_os_error()), (-1, Some(libc::ESRCH)), "the run's group is gone");
    assert_ne!(ended.pid, kernel::getpid(), "the run led a group of its own");
    let Outcome::Finished(_) = outcome(echo) else {
        panic!("the test process runs on, and starts another run")
    };
}

fn waits_for_ever(_: &Given<'_>) -> String {
    let word = AtomicU32::new(0);
    loop {
        drop(kernel::futex_wait(&word, 0, None));
    }
}

#[test]
fn a_run_that_outlives_its_limit_is_killed() {
    let run = Run {
        limit: Duration::from_millis(300),
        ..Run::default()
    };
    assert!(matches!(run.start(waits_for_ever).expect("the run starts").outcome, Outcome::TimedOut));
}

/// The variable that makes a start of this test binary the middle process of the parent-death
/// case.
const MIDDLE: &str = "CLEANTEST_TEST_RUN_MIDDLE";

/// Not a case of its own: the middle process of the case below, when the variable says so.
#[test]
fn the_middle_process_of_the_parent_death_case() {
    if env::var_os(MIDDLE).is_some() {
        drop(Run::default().start(waits_for_ever));
    }
}

#[test]
fn a_run_dies_when_its_parent_dies() {
    let middle_env: Vec<(OsString, OsString)> = env::vars_os().chain([(MIDDLE.into(), "1".into())]).collect();
    let middle = Launch {
        args: &[OsStr::new("--exact"), OsStr::new("tests::run::the_middle_process_of_the_parent_death_case"), OsStr::new("--nocapture")],
        env: &middle_env,
        ..Launch::default()
    }
    .start()
    .expect("the middle process starts");
    // The run is the middle's one child, once it has started it.
    let children = || -> Vec<i32> {
        let Ok(tasks) = fs::read_dir(std::format!("/proc/{}/task", middle.pid)) else { return Vec::new() };
        tasks
            .flatten()
            .filter_map(|t| fs::read_to_string(t.path().join("children")).ok())
            .flat_map(|c| c.split_whitespace().filter_map(|p| p.parse().ok()).collect::<Vec<i32>>())
            .collect()
    };
    let mut run = None;
    for _ in 0..500 {
        if let [pid] = children()[..] {
            // Armed: the run process has its own name for the first thread's wait only once
            // it is past the entry, so wait for its second thread.
            if fs::read_dir(std::format!("/proc/{pid}/task")).is_ok_and(|t| t.count() == 2) {
                run = Some(pid);
                break;
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    let run = run.expect("the middle process starts a run");
    let run_fd = kernel::pidfd_open(run).expect("the run is alive");
    sys::send_signal(middle.pidfd.as_fd(), libc::SIGKILL).expect("the middle process is killed");
    assert!(sys::readable(run_fd.as_fd(), 10_000).expect("the run's pidfd polls"), "the run ends with its parent");
    while sys::ended(middle.pidfd.as_fd()).expect("the middle is waited for").is_none() {
        thread::sleep(Duration::from_millis(1));
    }
    sys::reap(middle.pidfd.as_fd()).expect("the middle is reaped");
}

fn its_addresses(_: &Given<'_>) -> String {
    let local = 0_u8;
    let boxed = std::boxed::Box::new(0_u8);
    let grown = std::vec![0_u8; 3 << 20];
    // SAFETY: an anonymous mapping the kernel places.
    let mapped = unsafe { libc::mmap(ptr::null_mut(), 1 << 20, libc::PROT_READ, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0) };
    let ring = RING_AT;
    std::format!(
        "stack {:p} heap {:p} large {:p} map {mapped:p} code {:p} static {:p} ring {ring:#x}",
        black_box(&raw const local),
        &raw const *boxed,
        grown.as_ptr(),
        its_addresses as fn(&Given<'_>) -> String,
        &raw const CONSTRUCTED,
    )
}

#[test]
fn two_runs_of_one_body_have_the_same_addresses() {
    let Outcome::Finished(first) = outcome(its_addresses) else { panic!("the body must finish") };
    let Outcome::Finished(second) = outcome(its_addresses) else { panic!("the body must finish") };
    assert_eq!(first, second);
    assert!(first.ends_with("ring 0x100000000000"), "the ring is at the window's start: {first}");
}

fn reads_its_ring(_: &Given<'_>) -> String {
    // SAFETY: in a run process the ring's first word is mapped at the window's start, an
    // atomic the parent wrote before the process existed.
    let magic = unsafe { &*ptr::with_exposed_provenance::<core::sync::atomic::AtomicU64>(RING_AT) };
    String::from_utf8_lossy(&magic.load(Ordering::Relaxed).to_le_bytes()).into_owned()
}

#[test]
fn the_ring_is_mapped_at_the_windows_start_in_the_run() {
    let Outcome::Finished(magic) = outcome(reads_its_ring) else { panic!("the body must finish") };
    assert_eq!(magic, "ctRUNrg1");
}

fn panics(_: &Given<'_>) -> String {
    panic!("the body's own words");
}

#[test]
fn a_panic_ends_the_run_with_its_message_in_the_ring_and_on_standard_error() {
    let mut stderr = fs::File::from(kernel::memfd_create(c"stderr", libc::MFD_CLOEXEC).expect("a memfd"));
    let run = Run {
        stderr: Some(stderr.as_fd()),
        ..Run::default()
    };
    let Outcome::Panicked(message) = run.start(panics).expect("the run starts").outcome else {
        panic!("the body must panic")
    };
    assert!(message.starts_with("panicked at ") && message.ends_with(":\nthe body's own words\n"), "{message}");
    let mut written = String::new();
    stderr.rewind().expect("the memfd seeks");
    stderr.read_to_string(&mut written).expect("the memfd reads");
    assert_eq!(written, message, "the same words, by write(2)");
}

fn aborts(_: &Given<'_>) -> String {
    std::process::abort()
}

fn exits(_: &Given<'_>) -> String {
    std::process::exit(3)
}

#[test]
fn an_abort_and_an_exit_end_the_run_as_what_they_are() {
    let aborted = outcome(aborts);
    assert!(matches!(aborted, Outcome::Aborted), "{aborted:?}");
    match outcome(exits) {
        Outcome::Exited(status) => assert_eq!(status.code(), Some(3)),
        other => panic!("the run must end by its exit, and ended {other:?}"),
    }
}

#[expect(unconditional_recursion, reason = "the case is a stack that never stops growing")]
fn recurses(depth: u64) -> u64 {
    let frame = black_box([depth; 64]);
    recurses(depth + 1) + frame[0]
}

fn overflows_its_stack(_: &Given<'_>) -> String {
    recurses(0).to_string()
}

#[test]
fn the_entering_threads_stack_overflow_is_named() {
    let run = Run { stack: 256 << 10, ..Run::default() };
    match run.start(overflows_its_stack).expect("the run starts").outcome {
        Outcome::Fault(f) => assert_eq!((f.kind, f.signal), (FaultKind::StackOverflow, libc::SIGSEGV), "{f:?}"),
        other => panic!("the run must end by a stack overflow, and ended {other:?}"),
    }
}

fn faults_with_the_signal_blocked(_: &Given<'_>) -> String {
    // SAFETY: plain data, valid all zero, then initialised by `sigemptyset`.
    let mut set: libc::sigset_t = unsafe { core::mem::zeroed() };
    // SAFETY: a live set.
    unsafe { libc::sigemptyset(&raw mut set) };
    // SAFETY: a live, initialised set.
    unsafe { libc::sigaddset(&raw mut set, libc::SIGSEGV) };
    // SAFETY: a live set; the old mask is not asked for.
    unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &raw const set, ptr::null_mut()) };
    reads_the_tsc(&Given { text: "", seed: 0 })
}

#[test]
fn a_fault_with_its_signal_blocked_kills_the_run_and_the_death_says_so() {
    match outcome(faults_with_the_signal_blocked) {
        Outcome::Died(death) => assert!(death.to_string().contains("SIGSEGV"), "{death}"),
        other => panic!("the run must die by the signal, and ended {other:?}"),
    }
}

/// How many times the test binary's own constructor has run in this process.
static CONSTRUCTED: AtomicU32 = AtomicU32::new(0);
/// The variable, of the scenario's environment, that makes the constructor start a thread.
const THREAD_VAR: &core::ffi::CStr = c"CLEANTEST_TEST_CONSTRUCTOR_THREAD";

#[used]
#[unsafe(link_section = ".init_array")]
static CONSTRUCTOR: unsafe extern "C" fn(c_int, *const *const c_char, *const *const c_char) = constructor;

unsafe extern "C" fn constructor(argc: c_int, argv: *const *const c_char, _: *const *const c_char) {
    if argc > 0 && !argv.is_null() {
        CONSTRUCTED.fetch_add(1, Ordering::Relaxed);
    }
    // SAFETY: a C string, and the environment is not being changed: no thread of the
    // program's exists yet.
    if !unsafe { libc::getenv(THREAD_VAR.as_ptr()) }.is_null() {
        extern "C" fn idles(_: *mut c_void) -> *mut c_void {
            loop {
                // SAFETY: no pointer argument.
                unsafe { libc::pause() };
            }
        }
        let mut thread: libc::pthread_t = 0;
        // SAFETY: default attributes, a routine of the start routine's signature, no argument.
        unsafe { libc::pthread_create(&raw mut thread, ptr::null(), idles, ptr::null_mut()) };
    }
}

fn counts_its_constructors(_: &Given<'_>) -> String {
    CONSTRUCTED.load(Ordering::Relaxed).to_string()
}

#[test]
fn the_binarys_constructors_each_run_once_in_a_run_with_the_programs_arguments() {
    let Outcome::Finished(count) = outcome(counts_its_constructors) else {
        panic!("the body must finish")
    };
    assert_eq!(count, "1");
}

#[test]
fn a_constructor_that_starts_a_thread_is_refused_before_the_body_runs() {
    let scenario_env = [(OsString::from(THREAD_VAR.to_str().expect("ASCII")), OsString::from("1"))];
    let run = Run { env: &scenario_env, ..Run::default() };
    match run.start(echo).expect("the run starts").outcome {
        Outcome::Refused(why) => assert!(why.contains("started a thread") && why.contains("2 threads"), "{why}"),
        other => panic!("the entry must refuse, and the run ended {other:?}"),
    }
}

/// A call from the program's own code, for the filter's table.
fn call(nr: libc::c_long, args: [u64; 6]) -> Call {
    Call {
        nr: u32::try_from(nr).expect("a call's number"),
        arch: 0xc000_003e,
        ip: 0x5555_5555_0000,
        args,
    }
}

#[test]
fn the_filter_allows_what_brings_nothing_in_and_sends_the_rest_to_the_listener() {
    let vdso = (0x7fff_f7fc_0000_usize, 0x7fff_f7fc_8000_usize);
    let shape = Shape {
        trampoline: 0x5555_5566_7788,
        vdso: Some(vdso),
    };
    let filter = program(shape);
    assert!(filter.len() < 4096, "a filter holds at most 4096 instructions, and this one has {}", filter.len());
    let ask = |c: Call| run(&filter, c);
    let (lo, hi) = (WINDOW_LO as u64, WINDOW_HI as u64);
    let fixed = (libc::MAP_FIXED | libc::MAP_PRIVATE | libc::MAP_ANONYMOUS).cast_unsigned().into();
    let anon = (libc::MAP_PRIVATE | libc::MAP_ANONYMOUS).cast_unsigned().into();
    let wait = libc::FUTEX_WAIT.cast_unsigned().into();
    let wait_bitset = (libc::FUTEX_WAIT_BITSET | libc::FUTEX_PRIVATE_FLAG | libc::FUTEX_CLOCK_REALTIME).cast_unsigned().into();
    let cases: &[(&str, Call, Answer)] = &[
        (
            "another architecture",
            Call {
                arch: 0x4000_0003,
                ..call(libc::SYS_getpid, [0; 6])
            },
            Answer::Kill,
        ),
        (
            "an x32 number",
            Call {
                nr: 0x4000_0000 | 39,
                ..call(libc::SYS_getpid, [0; 6])
            },
            Answer::Kill,
        ),
        (
            "any call from the trampoline",
            Call {
                ip: 0x5555_5566_7788,
                ..call(libc::SYS_openat, [0; 6])
            },
            Answer::Allow,
        ),
        (
            "the trampoline's low half alone",
            Call {
                ip: 0x1111_5566_7788,
                ..call(libc::SYS_openat, [0; 6])
            },
            Answer::Notify,
        ),
        (
            "the trampoline's high half alone",
            Call {
                ip: 0x5555_5566_7789,
                ..call(libc::SYS_openat, [0; 6])
            },
            Answer::Notify,
        ),
        ("openat", call(libc::SYS_openat, [0; 6]), Answer::Notify),
        ("getpid", call(libc::SYS_getpid, [0; 6]), Answer::Notify),
        ("clone3", call(libc::SYS_clone3, [0; 6]), Answer::Notify),
        ("exit_group", call(libc::SYS_exit_group, [0; 6]), Answer::Allow),
        ("rt_sigprocmask", call(libc::SYS_rt_sigprocmask, [0; 6]), Answer::Allow),
        ("write to standard output", call(libc::SYS_write, [1, 0, 0, 0, 0, 0]), Answer::Allow),
        ("write to standard error", call(libc::SYS_writev, [2, 0, 0, 0, 0, 0]), Answer::Allow),
        ("write to another descriptor", call(libc::SYS_write, [3, 0, 0, 0, 0, 0]), Answer::Notify),
        ("write to a descriptor whose low half is 1", call(libc::SYS_write, [(1 << 32) | 1, 0, 0, 0, 0, 0]), Answer::Notify),
        ("a futex wake", call(libc::SYS_futex, [0, libc::FUTEX_WAKE.cast_unsigned().into(), 0, 0, 0, 0]), Answer::Allow),
        ("an untimed futex wait", call(libc::SYS_futex, [0, wait, 0, 0, 0, 0]), Answer::Allow),
        (
            "an untimed wait on a bitset, by the real-time clock",
            call(libc::SYS_futex, [0, wait_bitset, 0, 0, 0, 0]),
            Answer::Allow,
        ),
        ("a timed futex wait", call(libc::SYS_futex, [0, wait, 0, 0x7fff_0000_1000, 0, 0]), Answer::Notify),
        (
            "a timed wait whose pointer's low half is zero",
            call(libc::SYS_futex, [0, wait, 0, 0x7fff_0000_0000, 0, 0]),
            Answer::Notify,
        ),
        (
            "a futex requeue",
            call(libc::SYS_futex, [0, libc::FUTEX_CMP_REQUEUE.cast_unsigned().into(), 0, 0, 0, 0]),
            Answer::Notify,
        ),
        ("an anonymous mmap", call(libc::SYS_mmap, [0, 4096, 3, anon, u64::MAX, 0]), Answer::Allow),
        ("a file's mmap", call(libc::SYS_mmap, [0, 4096, 3, libc::MAP_PRIVATE.cast_unsigned().into(), 3, 0]), Answer::Notify),
        (
            "a hinted mmap inside the window, which the kernel may place elsewhere",
            call(libc::SYS_mmap, [lo, 4096, 3, anon, u64::MAX, 0]),
            Answer::Allow,
        ),
        ("a fixed mmap inside the window", call(libc::SYS_mmap, [lo + (1 << 30), 4096, 3, fixed, u64::MAX, 0]), Answer::Notify),
        (
            "a fixed mmap ending at the window's start",
            call(libc::SYS_mmap, [lo - 4096, 4096, 3, fixed, u64::MAX, 0]),
            Answer::Allow,
        ),
        (
            "a fixed mmap reaching one page into the window",
            call(libc::SYS_mmap, [lo - 4096, 8192, 3, fixed, u64::MAX, 0]),
            Answer::Notify,
        ),
        ("a fixed mmap at the window's last page", call(libc::SYS_mmap, [hi - 4096, 4096, 3, fixed, u64::MAX, 0]), Answer::Notify),
        ("a fixed mmap at the window's end", call(libc::SYS_mmap, [hi, 4096, 3, fixed, u64::MAX, 0]), Answer::Allow),
        (
            "a fixed mmap over the whole window",
            call(libc::SYS_mmap, [4096, 0x7000_0000_0000, 3, fixed, u64::MAX, 0]),
            Answer::Notify,
        ),
        ("a range whose low halves carry", call(libc::SYS_munmap, [lo - 0x1000, 0x1_0000_0000, 0, 0, 0, 0]), Answer::Notify),
        (
            "a range below the window whose low halves carry",
            call(libc::SYS_munmap, [0x0e00_ffff_f000, 0x2000, 0, 0, 0, 0]),
            Answer::Allow,
        ),
        ("munmap of the program's own", call(libc::SYS_munmap, [0x7fff_0000_0000, 8192, 0, 0, 0, 0]), Answer::Allow),
        ("munmap of the ring", call(libc::SYS_munmap, [lo, 4096, 0, 0, 0, 0]), Answer::Notify),
        ("mprotect of the vDSO", call(libc::SYS_mprotect, [vdso.0 as u64 + 4096, 4096, 5, 0, 0, 0]), Answer::Refuse),
        ("munmap that reaches the vDSO", call(libc::SYS_munmap, [vdso.0 as u64 - 4096, 8192, 0, 0, 0, 0]), Answer::Refuse),
        ("munmap just below the vDSO", call(libc::SYS_munmap, [vdso.0 as u64 - 4096, 4096, 0, 0, 0, 0]), Answer::Allow),
        ("madvise past the address space", call(libc::SYS_madvise, [1 << 47, 4096, 0, 0, 0, 0]), Answer::Allow),
        ("mremap of the program's own", call(libc::SYS_mremap, [0x7fff_0000_0000, 4096, 8192, 1, 0, 0]), Answer::Allow),
        ("mremap moved into the window", call(libc::SYS_mremap, [0x7fff_0000_0000, 4096, 8192, 3, lo + 4096, 0]), Answer::Notify),
        ("mremap of the ring", call(libc::SYS_mremap, [lo, 4096, 8192, 1, 0, 0]), Answer::Notify),
        ("naming a thread", call(libc::SYS_prctl, [libc::PR_SET_NAME.cast_unsigned().into(), 0, 0, 0, 0, 0]), Answer::Allow),
        ("another prctl", call(libc::SYS_prctl, [libc::PR_SET_TSC.cast_unsigned().into(), 0, 0, 0, 0, 0]), Answer::Notify),
        ("a query of SIGSEGV's action", call(libc::SYS_rt_sigaction, [11, 0, 0x7fff_0000_1000, 8, 0, 0]), Answer::Allow),
        ("a new action for SIGSEGV", call(libc::SYS_rt_sigaction, [11, 0x7fff_0000_1000, 0, 8, 0, 0]), Answer::Notify),
        (
            "a new action for SIGSEGV, its pointer's low half zero",
            call(libc::SYS_rt_sigaction, [11, 0x7fff_0000_0000, 0, 8, 0, 0]),
            Answer::Notify,
        ),
        ("a new action for SIGPIPE", call(libc::SYS_rt_sigaction, [13, 0x7fff_0000_1000, 0, 8, 0, 0]), Answer::Allow),
        ("a new action for SIGUSR1", call(libc::SYS_rt_sigaction, [10, 0x7fff_0000_1000, 0, 8, 0, 0]), Answer::Notify),
        ("a query of SIGUSR1's action", call(libc::SYS_rt_sigaction, [10, 0, 0, 8, 0, 0]), Answer::Notify),
    ];
    for (what, c, expected) in cases {
        assert_eq!(ask(*c), *expected, "{what}");
    }
    let bare = program(Shape {
        trampoline: shape.trampoline,
        vdso: None,
    });
    assert_eq!(
        run(&bare, call(libc::SYS_mprotect, [vdso.0 as u64, 4096, 5, 0, 0, 0])),
        Answer::Allow,
        "with no vDSO there is nothing to refuse"
    );
}

#[test]
fn the_thread_log_keeps_every_entry_in_order_past_its_size_by_having_the_reader_drain_it() {
    // SAFETY: a thread log is atomics, valid all zero: an empty log.
    let log: std::boxed::Box<ThreadLog> = std::boxed::Box::new(unsafe { core::mem::zeroed() });
    let read = core::cell::RefCell::new(Vec::new());
    let drains = core::cell::Cell::new(0);
    let drain = || {
        drains.set(drains.get() + 1);
        assert!(log.drain(|tag, tid| read.borrow_mut().push((tag, tid))));
    };
    let total = u32::try_from(2 * LOG_ENTRIES + 7).expect("a small count");
    for tid in 0..total {
        // SAFETY: one thread appends.
        unsafe { log.append(TAG_REGISTERED, tid, drain) };
    }
    assert_eq!(drains.get(), 2, "a full log is drained, once each time it fills");
    drain();
    assert_eq!(*read.borrow(), (0..total).map(|tid| (TAG_REGISTERED, tid)).collect::<Vec<_>>());
}

#[test]
fn a_trapped_call_is_named_by_the_kernels_table() {
    assert_eq!(
        (syscall_name(0), syscall_name(257), syscall_name(435), syscall_name(100_000)),
        (Some("read"), Some("openat"), Some("clone3"), None)
    );
}
