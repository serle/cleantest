//! A test world's child processes: commands the test declares, whose output and end come on the
//! world's clock. No real process is started.

use std::{io, panic::AssertUnwindSafe, panic::catch_unwind, time::Duration};

use cleantest_contract::{
    __private::{RunnerWorld as _, WorldDecl, test_id},
    SimClock, SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use worldports::{ChildFd, Command, ExitStatus, MemfdFlags, Pgid, Pid, ProcessGroup, Signal, Stdio, prelude::*};

use crate::support::{expect, world_from};

const PROGRAMS: &str = r#"host:
  commands:
    spx-snapshot:
      - { args: [--underlying=SPXW], after: 20ms, stdout: "6050.25\n" }
      - { exit: 2, stderr: "unknown underlying\n" }
    /opt/feed/replay:
      - { args: [--graceful], until: killed }
      - { until: killed, ignores: [TERM] }
    cat: [ { until: stdin_ends } ]
    crash: [ { after: 5ms, signal: SEGV } ]
"#;

fn scheduled(name: &str, body: impl Fn(SimWorld) + Send + Sync + 'static) {
    let ran = world_from(PROGRAMS, name).expect("world").run_scheduled(&RunSettings::seeded(5), body);
    assert!(matches!(ran.end, RunEnded::Finished), "{:?}", ran.end);
}

fn piped(command: &str, args: &[&str]) -> Command {
    Command {
        args: args.iter().map(Into::into).collect(),
        stdin: Stdio::Pipe,
        stdout: Stdio::Pipe,
        stderr: Stdio::Pipe,
        ..Command::new(command)
    }
}

/// The run whose arguments match answers: its output comes at its instant and not before, and
/// the end follows it.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_command_answers_its_declared_output_at_its_instant() {
    scheduled("processes-output", |w| {
        let p = w.processes();
        let start = w.clock().now();
        let (child, pipes) = p.spawn(&piped("spx-snapshot", &["--underlying=SPXW"]), &[]).expect("spawned");
        let out = pipes.stdout.expect("piped");
        let mut buf = [0; 32];
        expect(&p.read(&out, &mut buf).expect("read")).eq(None);
        expect(&p.wait(&child).expect("running")).eq(None);
        expect(&p.read_by(&out, &mut buf, start + Duration::from_millis(19)).expect("read")).eq(None);
        let n = p.read_by(&out, &mut buf, start + Duration::from_secs(1)).expect("read").expect("printed");
        expect(&&buf[..n]).eq(b"6050.25\n");
        expect(&w.clock().now().saturating_since(start)).eq(Duration::from_millis(20));
        expect(&p.wait_by(&child, start + Duration::from_secs(1)).expect("ended")).eq(Some(ExitStatus::Exited(0)));
        expect(&p.read(&out, &mut buf).expect("the end")).eq(Some(0));

        let (child, pipes) = p.spawn(&piped("spx-snapshot", &["--underlying=NDXP"]), &[]).expect("spawned");
        expect(&p.wait(&child).expect("ended at once")).eq(Some(ExitStatus::Exited(2)));
        let n = p.read(&pipes.stderr.expect("piped"), &mut buf).expect("read").expect("printed");
        expect(&&buf[..n]).eq(b"unknown underlying\n");
    });
}

/// A child that copies its input ends when the input does; one that crashes ends by its signal.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_child_ends_with_its_input_or_by_a_signal() {
    scheduled("processes-ends", |w| {
        let p = w.processes();
        let soon = w.clock().now() + Duration::from_secs(1);
        let (cat, pipes) = p.spawn(&piped("cat", &[]), &[]).expect("spawned");
        let (to, from) = (pipes.stdin.expect("piped"), pipes.stdout.expect("piped"));
        expect(&p.write(&to, b"6050.25").expect("written")).eq(Some(7));
        let mut buf = [0; 16];
        let n = p.read_by(&from, &mut buf, soon).expect("read").expect("copied");
        expect(&&buf[..n]).eq(b"6050.25");
        drop(to);
        expect(&p.wait_by(&cat, soon).expect("ended")).eq(Some(ExitStatus::Exited(0)));

        let (crash, _) = p.spawn(&Command::new("crash"), &[]).expect("spawned");
        expect(&p.wait_by(&crash, soon).expect("ended")).eq(Some(ExitStatus::Signalled(Signal::SEGV)));
    });
}

/// A stop asked for with TERM ends the run that has no answer to it, and not the one that
/// ignores it, which takes KILL; a group's signal reaches the children in it.
/// Doors: `signals.killpg`, `signals.pidfd_send_signal`, `os.setpgid`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_signal_ends_the_children_that_do_not_ignore_it() {
    scheduled("processes-signals", |w| {
        let (p, s, os) = (w.processes(), w.signals(), w.os());
        let soon = || w.clock().now() + Duration::from_millis(10);
        let replay = |args: &[&str], group| {
            let cmd = Command {
                args: args.iter().map(Into::into).collect(),
                process_group: group,
                ..Command::new("/opt/feed/replay")
            };
            p.spawn(&cmd, &[]).expect("spawned").0
        };
        let first = replay(&["--graceful"], ProcessGroup::New);
        let pid = p.pid(&first).expect("its number");
        let group = Pgid::led_by(pid);
        let second = replay(&[], ProcessGroup::Join(group));
        let second_pid = p.pid(&second).expect("its number");
        expect(&os.getpgid(second_pid).expect("its group")).eq(group);
        expect(&os.process_exists(pid).expect("asked")).eq(true);
        expect(&os.setpgid(second_pid, Pgid::led_by(second_pid)).expect_err("it runs its command").raw_os_error()).eq(Some(libc::EACCES));

        s.killpg(group, Signal::TERM).expect("sent");
        expect(&p.wait_by(&first, soon()).expect("ended")).eq(Some(ExitStatus::Signalled(Signal::TERM)));
        expect(&p.wait_by(&second, soon()).expect("running")).eq(None);
        s.pidfd_send_signal(&second, Signal::KILL).expect("sent");
        expect(&p.wait_by(&second, soon()).expect("ended")).eq(Some(ExitStatus::Signalled(Signal::KILL)));
        // Reaped: the numbers name nothing now.
        expect(&os.process_exists(pid).expect("asked")).eq(false);
        expect(&s.kill(pid, Signal::TERM).expect_err("gone").raw_os_error()).eq(Some(libc::ESRCH));
    });
}

/// A child's end is told to a program that subscribed to it.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_childs_end_is_told_by_sigchld() {
    scheduled("processes-sigchld", |w| {
        let told = w.signals().subscribe(Signal::CHLD).expect("subscribed");
        let start = w.clock().now();
        let (child, _) = w.processes().spawn(&Command::new("crash"), &[]).expect("spawned");
        let by = start + Duration::from_secs(1);
        expect(&w.signals().recv_by(&told, by).expect("told").is_some()).eq(true);
        expect(&w.clock().now().saturating_since(start)).eq(Duration::from_millis(5));
        expect(&w.processes().wait(&child).expect("ended")).eq(Some(ExitStatus::Signalled(Signal::SEGV)));
    });
}

/// A command the world lacks is not found, and one with no run for its arguments fails the
/// test, naming what to declare; a descriptor passed is taken.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn what_the_world_does_not_declare_is_not_started() {
    let w = world_from(PROGRAMS, "processes-absent").expect("world");
    let p = w.processes();
    for absent in ["vix-snapshot", "/opt/feed/record", ""] {
        expect(&p.spawn(&Command::new(absent), &[]).map(drop).expect_err("no such command").kind()).eq(io::ErrorKind::NotFound);
    }
    let book = w.os().memfd_create(c"spx-book", MemfdFlags::default()).expect("a memfd");
    let (child, _) = p.spawn(&Command::new("crash"), &[ChildFd { fd: &book, number: 3 }]).expect("spawned");
    drop(child);

    let strict = world_from("host: { commands: { feed: [ { args: [--live] } ] } }", "processes-args").expect("world");
    let refused = catch_unwind(AssertUnwindSafe(|| strict.processes().spawn(&Command::new("feed"), &[]).map(drop)));
    let said = refused.expect_err("declined").downcast::<String>().expect("a message");
    expect(&said.contains("declares no run of `/usr/bin/feed`")).eq(true);
    let left = catch_unwind(AssertUnwindSafe(|| strict.processes().exit(1)));
    expect(&left.is_err()).eq(true);
    expect(&strict.take_declined().len()).eq(2);
}

/// The process's own identity: its group, the parent-death signal it asks for and its creation
/// mask. Doors: `os.setpgid`, `os.prctl_set_pdeathsig`.
#[test]
#[cfg_attr(miri, ignore = "real system calls")]
fn the_process_knows_its_own_identity() {
    let w = SimWorld::new();
    let os = w.os();
    let me = os.getpid();
    expect(&os.getpgid(me).expect("its group")).eq(os.getpgrp());
    os.setpgid(me, Pgid::led_by(me)).expect("it leads its own");
    let other = Pgid::led_by(Pid::from_raw(4_000_000).expect("positive"));
    expect(&os.setpgid(me, other).expect_err("no such group").raw_os_error()).eq(Some(libc::EPERM));
    os.prctl_set_pdeathsig(Some(Signal::TERM)).expect("set");
    expect(&os.umask().expect("read")).eq(0o022);
}

/// A fork whose child goes on with a copy of the world is refused where a copy would not be one:
/// in a scheduled run, on the machine's clock, and beside a plugged card. Elsewhere the child has its own PID and its
/// parent's, and its end is the parent's to read.
#[test]
#[cfg_attr(miri, ignore = "forks")]
fn a_copied_world_is_a_child_of_its_own() {
    let w = world_from(PROGRAMS, "processes-copy").expect("world");
    let me = w.os().getpid();
    let ended = w.fork_copy(&mut || i32::from(w.os().getppid() != me || w.os().getpid() == me)).expect("forked");
    expect(&ended).eq(ExitStatus::Exited(0));
    expect(&w.fork_copy(&mut || 7).expect("forked")).eq(ExitStatus::Exited(7));
    expect(&w.os().getpid()).eq(me);

    scheduled("processes-copy-run", |w| {
        expect(&w.fork_copy(&mut || 0).expect_err("refused").kind()).eq(io::ErrorKind::Unsupported);
    });
    let real = SimWorld::build(WorldDecl::default(), SimClock::machine(), test_id("processes-copy-real", None)).expect("world");
    expect(&real.fork_copy(&mut || 0).expect_err("refused").kind()).eq(io::ErrorKind::Unsupported);
    let carded = super::cards::cards("", "processes-copy-card");
    expect(&carded.fork_copy(&mut || 0).expect_err("refused").kind()).eq(io::ErrorKind::Unsupported);
}

/// The host declares its scripted commands under `commands`, and a key it has not got is refused.
#[test]
fn the_hosts_scripted_commands_are_its_commands() {
    world_from("host: { commands: { feed: [ { args: [--live] } ] } }", "processes-key").expect("world");
    let refused = world_from("host: { programs: { feed: [ { args: [--live] } ] } }", "processes-key")
        .expect_err("no such key")
        .to_string();
    expect(&refused).contains_substring("programs");
}
