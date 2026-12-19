//! The relay: an isolated test's output reaches libtest's capture of the test, standard output and
//! standard error in the order written, however much of it, whatever wrote it (`print!` or a raw
//! `write(2)`), and a child the test left running does not hang it.

use std::{
    env, fs,
    io::{self, Read as _, Write as _},
    mem,
    os::unix::process::CommandExt as _,
    path::Path,
    process::{self, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use cleantest::isolated_test;

use super::{captured, second_run};

/// Prints to standard output and standard error in turn, then fails so libtest shows the capture.
#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn interleaves() {
    for i in 0..50 {
        println!("out {i}");
        eprintln!("err {i}");
    }
    panic!("show the capture");
}

/// The capture holds both streams, line for line in the order written: one pipe is the worker's
/// standard output and standard error.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn both_streams_reach_the_capture_in_the_order_written() {
    let run = second_run("interleaves", &["isolated::output::interleaves", "--exact", "--ignored"], &[], Duration::from_secs(60));
    let lines: Vec<&str> = captured(&run, "isolated::output::interleaves")
        .into_iter()
        .filter(|l| l.starts_with("out ") || l.starts_with("err "))
        .collect();
    let expected: Vec<String> = (0..50).flat_map(|i| [format!("out {i}"), format!("err {i}")]).collect();
    assert_eq!(lines, expected, "stdout:\n{}\nstderr:\n{}", run.stdout, run.stderr);
}

/// Bytes the flood writes: 16 times a pipe's 64 KiB.
const FLOOD: usize = 1 << 20;

/// Writes a mebibyte of lines and passes.
#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn floods() {
    let line = format!("{}\n", "x".repeat(63));
    for _ in 0..FLOOD / line.len() {
        print!("{line}");
    }
}

/// A mebibyte of output passes through: the relay drains the pipe while the worker writes, so the
/// worker never blocks on a full pipe.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_mebibyte_of_output_passes_through_while_the_test_runs() {
    let run = second_run("floods", &["isolated::output::floods", "--exact", "--ignored", "--nocapture"], &[], Duration::from_secs(60));
    assert!(run.status.success(), "{}", run.stderr);
    let flooded = run.stdout.lines().filter(|l| l.len() == 63 && l.bytes().all(|b| b == b'x')).count();
    assert_eq!(flooded, FLOOD / 64);
}

/// Writes with `write(2)` to descriptors 1 and 2, past std's streams, then fails.
#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn writes_raw() {
    for (fd, text) in [(1, "RAW-STDOUT\n"), (2, "RAW-STDERR\n")] {
        // SAFETY: `text` is valid for its length; descriptors 1 and 2 are the standard streams.
        let n = unsafe { libc::write(fd, text.as_ptr().cast(), text.len()) };
        assert_eq!(usize::try_from(n).ok(), Some(text.len()), "write({fd})");
    }
    panic!("show the capture");
}

/// A raw write to descriptor 1 or 2 is captured as `print!`'s is: the worker's descriptors 1 and 2
/// are the relay's pipe, so no byte reaches the terminal past libtest.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_raw_write_to_descriptors_one_and_two_is_captured() {
    let run = second_run("writes_raw", &["isolated::output::writes_raw", "--exact", "--ignored"], &[], Duration::from_secs(60));
    let inside = captured(&run, "isolated::output::writes_raw");
    assert!(inside.contains(&"RAW-STDOUT") && inside.contains(&"RAW-STDERR"), "captured: {inside:?}\nstdout:\n{}", run.stdout);
    let anywhere = format!("{}{}", run.stdout, run.stderr);
    assert_eq!(anywhere.matches("RAW-STDOUT").count(), 1, "printed outside the capture too:\n{anywhere}");
}

/// Starts `sleep 1000` (in a process group of its own, when `escape`: in place before `spawn`
/// returns, so the worker's end never finds it still in the worker's group), which keeps the
/// worker's output open; prints its PID and passes.
fn leaves_a_sleeper(escape: bool) {
    let mut cmd = Command::new("sleep");
    cmd.arg("1000");
    if escape {
        cmd.process_group(0);
    }
    let child = cmd.spawn().expect("the sleeper");
    println!("sleeper {}", child.id());
    // Left running on purpose: the relay must not wait for it.
    mem::forget(child);
}

#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn leaves_a_child_running() {
    leaves_a_sleeper(false);
}

#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn leaves_an_escaped_child_running() {
    leaves_a_sleeper(true);
}

/// The PID the sleeper's line names.
fn sleeper(out: &str) -> i32 {
    out.lines().find_map(|l| l.strip_prefix("sleeper ")).and_then(|p| p.trim().parse().ok()).expect("the sleeper's PID")
}

/// Whether the process `pid` still runs (not gone, not a zombie).
fn runs(pid: i32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "))
}

/// A child the test left running in its group dies with the group when the test ends, so its
/// copy of the output closes at once: the test ends well inside the drain's bound.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_child_left_running_dies_with_the_tests_group() {
    let run = second_run(
        "leaves_a_child_running",
        &["isolated::output::leaves_a_child_running", "--exact", "--ignored", "--nocapture"],
        &[],
        Duration::from_secs(60),
    );
    assert!(run.status.success(), "{}", run.stderr);
    let pid = sleeper(&run.stdout);
    assert!(run.took < Duration::from_secs(4), "the run waited {:?} for the sleeper's output to close", run.took);
    let deadline = Instant::now() + Duration::from_secs(5);
    while runs(pid) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!runs(pid), "the sleeper {pid} outlived the test's group");
}

/// A child that left the test's group keeps the output open: the relay stops reading
/// after its bound, says so, and the test ends.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_child_outside_the_group_holding_the_output_does_not_hang_the_test() {
    let run = second_run(
        "leaves_an_escaped_child_running",
        &["isolated::output::leaves_an_escaped_child_running", "--exact", "--ignored", "--nocapture"],
        &[],
        Duration::from_secs(60),
    );
    let pid = sleeper(&run.stdout);
    // SAFETY: `kill` on the sleeper this case's second run started, whose PID it printed.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    assert!(run.status.success(), "{}", run.stderr);
    assert!(run.stdout.contains("its output was cut 5 s after it ended"), "{}", run.stdout);
}

/// The variable naming the file the outer case creates once it has seen the long line.
const SEEN_VAR: &str = "CLEANTEST_ISOLATED_SEEN";

/// Prints a line of 70,000 bytes with no newline yet, then waits (at most 30 s) for the outer case
/// to say it saw it, then ends the line.
#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn prints_a_long_line_then_waits() {
    print!("{}", "x".repeat(70_000));
    io::stdout().flush().expect("flush");
    let seen = env::var_os(SEEN_VAR).expect("the seen file");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !Path::new(&seen).exists() {
        assert!(Instant::now() < deadline, "the long line was not shown while the test ran");
        thread::sleep(Duration::from_millis(10));
    }
    println!(" end");
}

/// A line longer than one read (64 KiB) is shown in pieces as it comes, not held until its
/// newline: output with no newline never grows the relay's buffer without bound.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn a_long_line_is_shown_before_its_newline() {
    let seen = env::temp_dir().join(format!("cleantest-long-line-{}-{:?}", process::id(), thread::current().id()));
    let _ = fs::remove_file(&seen);
    let mut child = Command::new(env::current_exe().expect("this binary"))
        .args(["isolated::output::prints_a_long_line_then_waits", "--exact", "--ignored", "--nocapture"])
        .env(SEEN_VAR, &seen)
        .env_remove("NEXTEST_EXECUTION_MODE")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .expect("the second run");
    let mut out = child.stdout.take().expect("its stdout");
    let mut xs = 0;
    let mut buf = [0_u8; 8192];
    let mut all = Vec::new();
    while xs < 65_536 {
        let n = out.read(&mut buf).expect("its stdout");
        if n == 0 {
            break;
        }
        xs += buf[..n].iter().filter(|&&b| b == b'x').count();
        all.extend_from_slice(&buf[..n]);
    }
    fs::write(&seen, "seen").expect("the seen file");
    let _ = out.read_to_end(&mut all);
    let status = child.wait().expect("its status");
    let _ = fs::remove_file(&seen);
    assert!(xs >= 65_536 && status.success(), "{status}: {}", String::from_utf8_lossy(&all));
}
