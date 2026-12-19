//! One fork server for the whole test binary: `cleantest`'s constructor (`enable!`, for isolated
//! tests) and `worldports-host`'s (`enable_workers!`, for `Host`'s workers) both sit in it, the
//! process starts one server, and both fork from it. The cases run their inner tests in a second
//! run of this binary and read what libtest printed.
//!
//! This binary is a fixture of its own, not a module of the runner's tier binary: there,
//! `enable_workers!` would start a server whatever cleantest's constructor does, and hide from the
//! static lane the start it checks.

#![expect(clippy::print_stdout, reason = "the inner tests report what they saw on stdout, which the outer cases read")]

use std::{
    env,
    ffi::OsStr,
    io::Read as _,
    os::unix::process::{CommandExt as _, parent_id},
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use cleantest::{SimWorld, isolated_test};
use worldports::{Timestamp, WorkerMain, WorkerRequest, WorkerStart, prelude::*};
use worldports_host::{Host, LibcProcesses};

// No `when`: the binary wants a server whenever it has `Host` workers, under either runner, with
// or without isolated tests. cleantest's isolated tests are correct with a server or without one
// (in place under nextest; served or re-executed under libtest), so its own constructor, which
// asks only when an isolated test needs one, never has to agree with this one.
worldports_host::enable_workers!();

/// A worker that prints the PID of the process it was forked from: the fork server.
struct Parent;

impl WorkerMain<LibcProcesses> for Parent {
    type World = Host;
    fn main(_: &Host, _start: WorkerStart<LibcProcesses>) {
        println!("{}", parent_id());
    }
}

/// `Host`'s worker comes from the process's one server.
#[test]
#[ignore = "run by its outer case, in a second run"]
fn a_host_worker_comes_from_the_server() {
    let server = forkserver::server().expect("the fork server").pid();
    let (_worker, pipes) = Host.processes().fork_worker_by::<Parent>(&WorkerRequest::new(b""), Timestamp::MAX).expect("a worker").expect("started");
    let stdout = pipes.stdout.expect("the worker's output");
    let (mut out, mut buf) = (Vec::new(), [0u8; 64]);
    loop {
        match Host.processes().read_by(&stdout, &mut buf, Timestamp::MAX).expect("the worker's output").expect("in time") {
            0 => break,
            n => out.extend_from_slice(&buf[..n]),
        }
    }
    let out = String::from_utf8(out).expect("a PID in text");
    println!("coexist: the server {server}");
    println!("coexist: a host worker's server {}", out.trim());
}

/// An isolated body runs in a worker of the same server, and a `fork_with` from it runs
/// childsafe's handlers once: the child's fork generation is one more than the body's.
#[isolated_test]
#[ignore = "run by its outer case, in a second run"]
fn an_isolated_body_comes_from_the_server() {
    println!("coexist: an isolated body's server {}", parent_id());
    let before = childsafe::fork_generation();
    let w = SimWorld::new();
    let child = w.fork_with(|_cw| i32::try_from(childsafe::fork_generation() - before).expect("a small count"));
    println!("coexist: a fork_with child's generation +{:?}", child.value().as_i64());
}

/// The text after `tag` on the line that carries it, wherever libtest's own output put the line.
fn field(run: &SecondRun, tag: &str) -> String {
    let tag = format!("coexist: {tag} ");
    let mut found = run.stdout.lines().filter_map(|l| l.find(&tag).map(|i| l[i + tag.len()..].to_owned()));
    found.next().unwrap_or_else(|| panic!("no line {tag:?} in:\n{}{}", run.stdout, run.stderr))
}

/// Under plain libtest both constructors start one server, which serves both an isolated test and
/// a `Host` worker.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn isolated_tests_and_host_workers_share_one_fork_server() {
    let run = second_run("coexist", &["--ignored", "--nocapture", "--test-threads=1"], &[], Duration::from_secs(60));
    let text = format!("{}{}", run.stdout, run.stderr);
    assert!(run.status.success(), "{text}");
    let server = field(&run, "the server");
    assert_eq!(field(&run, "a host worker's server"), server, "{text}");
    assert_eq!(field(&run, "an isolated body's server"), server, "{text}");
    assert_eq!(field(&run, "a fork_with child's generation"), "+Some(1)", "{text}");
}

/// Under nextest, where cleantest's isolated tests need no server, `Host`'s workers still get
/// one: the second run keeps nextest's process-per-test mode.
#[test]
#[cfg_attr(miri, ignore = "runs this binary again")]
fn host_workers_have_a_server_under_nextest_too() {
    let run = second_run(
        "coexist under nextest",
        &["a_host_worker_comes_from_the_server", "--exact", "--ignored", "--nocapture"],
        &[("NEXTEST_EXECUTION_MODE", OsStr::new("process-per-test"))],
        Duration::from_secs(60),
    );
    let text = format!("{}{}", run.stdout, run.stderr);
    assert!(run.status.success(), "{text}");
    assert_eq!(field(&run, "a host worker's server"), field(&run, "the server"), "{text}");
}

/// What a second run of this binary printed, and how it ended.
struct SecondRun {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

/// Runs this binary again with `args` and `vars`, in a process group of its own; kills the group
/// and fails the test, naming `what`, if it has not ended within `deadline`. Nextest's variables
/// are removed first, so the run is plain libtest's whatever runs this test, unless `vars` sets
/// one again.
fn second_run(what: &str, args: &[&str], vars: &[(&str, &OsStr)], deadline: Duration) -> SecondRun {
    let mut cmd = Command::new(env::current_exe().expect("this test binary"));
    for (k, _) in env::vars_os() {
        if k.to_str().is_some_and(|k| k.starts_with("NEXTEST")) {
            cmd.env_remove(k);
        }
    }
    cmd.args(args).envs(vars.iter().copied()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    let start = Instant::now();
    let mut child = cmd.spawn().expect("the second run");
    let mut out = child.stdout.take().expect("its stdout");
    let mut err = child.stderr.take().expect("its stderr");
    let out = thread::spawn(move || {
        let mut s = Vec::new();
        let _ = out.read_to_end(&mut s);
        String::from_utf8_lossy(&s).into_owned()
    });
    let err = thread::spawn(move || {
        let mut s = Vec::new();
        let _ = err.read_to_end(&mut s);
        String::from_utf8_lossy(&s).into_owned()
    });
    let status = loop {
        if let Some(s) = child.try_wait().expect("its status") {
            break s;
        }
        if start.elapsed() > deadline {
            let group = i32::try_from(child.id()).expect("a PID");
            // SAFETY: `kill` on the second run's own group, which `process_group(0)` made.
            unsafe { libc::kill(-group, libc::SIGKILL) };
            let _ = child.wait();
            panic!("{what}: the second run hung past {deadline:?}");
        }
        thread::sleep(Duration::from_millis(20));
    };
    SecondRun {
        status,
        stdout: out.join().expect("its stdout reader"),
        stderr: err.join().expect("its stderr reader"),
    }
}
