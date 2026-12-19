//! `#[isolated_test]`: a test's body in a process of its own.
//!
//! Most cases run an inner test (`#[ignore]`d, so it runs only when asked) in a second run of this
//! binary and read what libtest printed: the order of its output, a flood, raw writes, a child left
//! running, the failure text. The second run is watched for a bounded time; a hang is the failure.

mod body;
mod early_thread;
mod failures;
mod isolation;
mod output;

use std::{
    env,
    ffi::OsStr,
    io::Read as _,
    os::unix::process::CommandExt as _,
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

/// What a second run of this binary printed, how it ended, and how long it took.
pub struct SecondRun {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
    pub took: Duration,
}

/// Runs this binary again with `args` and `vars`, in a process group of its own; kills the group
/// and fails the test, naming `what`, if it has not ended within `deadline`. Nextest's variables
/// are removed first, so the run is plain libtest's whatever runs this test, unless `vars` sets
/// one again.
pub fn second_run(what: &str, args: &[&str], vars: &[(&str, &OsStr)], deadline: Duration) -> SecondRun {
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
    let took = start.elapsed();
    SecondRun {
        status,
        stdout: out.join().expect("its stdout reader"),
        stderr: err.join().expect("its stderr reader"),
        took,
    }
}

/// The lines libtest printed as `test`'s captured output, in its failure report.
pub fn captured<'a>(run: &'a SecondRun, test: &str) -> Vec<&'a str> {
    let head = format!("---- {test} stdout ----");
    run.stdout
        .lines()
        .skip_while(|l| *l != head)
        .skip(1)
        .take_while(|l| !l.starts_with("---- ") && *l != "failures:")
        .collect()
}
