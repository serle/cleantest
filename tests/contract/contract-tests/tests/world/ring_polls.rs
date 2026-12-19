//! Simulated rings that something polls for: a submission thread, which takes pushed operations
//! while it is awake, and a polled ring, which runs only what a drive with poll queues answers.

use std::time::Duration;

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use worldports::{Completion as _, OpenOptions, PolledRefusal, RingConfig, RingOp, SqPoll, Token, prelude::*};

use crate::support::{expect, world_from};

const HOST: &str = "
host:
  block:
    - { name: nvme0n1, size: 64MiB, logical_block: 4KiB, nvme: { poll_queues: 2 } }
    - { name: nvme1n1, size: 64MiB, logical_block: 4KiB }
";

fn small() -> RingConfig {
    RingConfig {
        entries: 8,
        recv_slots: 0,
        send_slots: 1,
        slot_len: 4096,
        files: 2,
        big_entries: true,
        buffers: 0,
        drop_within: Duration::from_secs(1),
        sq_poll: None,
    }
}

fn refusal(e: &std::io::Error) -> Option<PolledRefusal> {
    e.get_ref().and_then(|e| e.downcast_ref()).copied()
}

/// Sleeps `ms` milliseconds of the world's time.
fn nap(w: &SimWorld, ms: u64) {
    w.clock().sleep_by(w.clock().now() + Duration::from_millis(ms));
}

/// A polled ring takes the namespace of a drive with poll queues and flushes it, and refuses a
/// drive without them, and an operation no device completes.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_polled_ring_takes_only_a_drive_with_poll_queues() {
    let w = world_from(HOST, "ring-polled").expect("world");
    let os = w.os();
    let mut ring = os.ring_setup_polled(small()).expect("polled ring");
    let rw = || {
        let mut o = OpenOptions::new();
        o.read(true).write(true);
        o
    };
    let f = w.fs().open("/dev/ng0n1", &rw()).expect("open");
    let ns = os.nvme_namespace(&f).expect("namespace");
    let file = os.ring_register(&mut ring, &f).expect("register");
    os.ring_push(&mut ring, RingOp::nvme_flush(&file, &ns, Token(1))).map_err(|e| e.error).expect("push");
    os.ring_submit(&mut ring).expect("submit");
    let token = os.ring_next(&mut ring).expect("next").map(|c| (c.token(), c.result().ok()));
    expect(&token).eq(Some((Token(1), Some(0))));
    let plain = w.fs().open("/dev/ng1n1", &rw()).expect("open");
    let e = os.ring_register(&mut ring, &plain).expect_err("no poll queues");
    expect(&refusal(&e)).eq(Some(PolledRefusal::NoPollQueues));
    let by = w.clock().now();
    let e = os.ring_push(&mut ring, RingOp::timeout(by, Token(2))).expect_err("a timeout").error;
    expect(&refusal(&e)).eq(Some(PolledRefusal::Operation));
    os.ring_unregister(&mut ring, file).map_err(|e| e.error).expect("unregister");
    expect(&w.fs().read_to_string("/sys/block/nvme0n1/queue/io_poll").expect("io_poll")).eq("1\n".to_owned());
}

/// A submission thread takes a push with no submit while it is awake; asleep, it takes nothing
/// until a submit wakes it.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_sleeping_submission_thread_takes_nothing_until_a_submit() {
    let w = world_from("{}", "ring-sqpoll").expect("world");
    let ran = w.run_scheduled(&RunSettings::seeded(1), |w| {
        let os = w.os();
        let cfg = RingConfig {
            sq_poll: Some(SqPoll {
                idle: Duration::from_millis(2),
                cpu: None,
            }),
            ..small()
        };
        let mut ring = os.ring_setup(cfg).expect("ring");
        let push = |ring: &mut _, t| os.ring_push(ring, RingOp::nop(Token(t))).map_err(|e| e.error).expect("push");
        push(&mut ring, 1);
        nap(&w, 1);
        expect(&os.ring_next(&mut ring).expect("next").map(|c| c.token())).eq(Some(Token(1)));
        nap(&w, 50);
        push(&mut ring, 2);
        nap(&w, 50);
        assert!(os.ring_next(&mut ring).expect("next").is_none(), "a sleeping thread took the push");
        expect(&os.ring_submit(&mut ring).expect("submit")).eq(1);
        nap(&w, 1);
        expect(&os.ring_next(&mut ring).expect("next").map(|c| c.token())).eq(Some(Token(2)));
    });
    assert!(matches!(ran.end, RunEnded::Finished), "the run ended {:?}", ran.end);
}

/// A submission thread is refused beside a single issuer and on a processor the machine lacks.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_submission_thread_is_refused_where_the_kernel_refuses_it() {
    let w = world_from("{}", "ring-sqpoll-refused").expect("world");
    let with = |cpu| RingConfig {
        sq_poll: Some(SqPoll { cpu, ..SqPoll::default() }),
        ..small()
    };
    let e = w.os().ring_setup_single_issuer(with(None)).expect_err("deferred work");
    expect(&e.kind()).eq(std::io::ErrorKind::InvalidInput);
    let e = w.os().ring_setup(with(Some(4000))).expect_err("no such processor");
    expect(&e.raw_os_error()).eq(Some(libc::EINVAL));
}
