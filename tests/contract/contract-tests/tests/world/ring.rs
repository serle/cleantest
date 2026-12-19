//! The simulated `io_uring` ring: operations run against the world's own files and
//! sockets, at an execution instant and a completion instant on the world's clock, drawn from
//! the ring's own stream in a scheduled run; a chain runs in order and a failure or a short
//! transfer cancels the rest; the crash model sees each write and each durability point at its
//! execution, so an unlinked `fsync` may not cover a write submitted beside it.

use std::{
    io,
    sync::{Arc, Mutex},
    time::Duration,
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use worldports::{Completion as _, FixedFile, Interest, OpenOptions, RingConfig, RingOf, RingOp, RwFlags, SyncKind, Token, prelude::*};

use crate::support::{expect, world_from};

/// A small ring.
fn small() -> RingConfig {
    RingConfig {
        entries: 8,
        recv_slots: 2,
        send_slots: 3,
        slot_len: 4096,
        files: 4,
        big_entries: false,
        buffers: 0,
        drop_within: Duration::from_secs(1),
        sq_poll: None,
    }
}

/// One completion as a test reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    token: u64,
    result: Result<usize, Option<i32>>,
    bytes: Vec<u8>,
    more: bool,
    no_buffers: bool,
}

/// Every completion due now, in order.
fn drain(w: &SimWorld, ring: &mut RingOf<SimWorld>) -> Vec<Seen> {
    let mut out = Vec::new();
    while let Some(c) = w.os().ring_next(ring).expect("ring_next") {
        out.push(Seen {
            token: c.token().0,
            result: c.result().map_err(|e| if e.kind() == io::ErrorKind::TimedOut { Some(-1) } else { e.raw_os_error() }),
            bytes: c.bytes().to_vec(),
            more: c.more(),
            no_buffers: c.no_buffers(),
        });
    }
    out
}

/// A slot of `ring` holding `bytes`.
fn filled(w: &SimWorld, ring: &mut RingOf<SimWorld>, bytes: &[u8]) -> worldports::Slot {
    let mut slot = w.os().ring_take_slot(ring).expect("take").expect("a send slot");
    expect(&w.os().ring_fill(ring, &mut slot, bytes).expect("fill")).eq(bytes.len());
    slot
}

/// `/d/a` holding `hello`, durable with its names.
fn prepared(w: &SimWorld) {
    w.fs().create_dir_all("/d").expect("mkdir");
    w.fs().write("/d/a", "hello").expect("a file");
    let f = w.fs().open("/d/a", OpenOptions::new().read(true)).expect("open");
    w.fs().sync_all(&f).expect("durable");
    for dir in ["/d", "/"] {
        w.fs().sync_all(&w.fs().open_dir(dir).expect("open_dir")).expect("the names made durable");
    }
}

/// Gives `file` back to `ring`.
fn unregister(w: &SimWorld, ring: &mut RingOf<SimWorld>, file: FixedFile) {
    w.os().ring_unregister(ring, file).map_err(|e| e.error).expect("unregister");
}

/// A write and a read through the ring move a world file's bytes, journaled as the ring's own
/// calls; `ring_fill_at`, `ring_set_len` and `ring_slot_bytes_mut` shape a slot's bytes.
///
/// Doors: `os.ring_setup`, `os.ring_register`, `os.ring_take_slot`, `os.ring_fill`,
/// `os.ring_fill_at`, `os.ring_set_len`, `os.ring_slot_bytes_mut`, `os.ring_push`,
/// `os.ring_submit`, `os.ring_next`, `os.ring_give_back`.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_write_and_a_read_move_a_world_files_bytes() {
    let w = world_from("{}", "ring-file").expect("world");
    prepared(&w);
    let os = w.os();
    let f = w.fs().open("/d/a", OpenOptions::new().read(true).write(true)).expect("open");
    let mut ring = os.ring_setup(small()).expect("ring");
    let file = os.ring_register(&mut ring, &f).expect("register");
    let mut slot = filled(&w, &mut ring, b"jel");
    expect(&os.ring_fill_at(&mut ring, &mut slot, 3, b"ly").expect("fill_at")).eq(2);
    os.ring_slot_bytes_mut(&mut ring, &slot).expect("bytes")[0] = b'J';
    os.ring_push(&mut ring, RingOp::write(&file, Some(0), slot, RwFlags::empty(), Token(1)))
        .map_err(|e| e.error)
        .expect("push");
    expect(&os.ring_submit(&mut ring).expect("submit")).eq(1);
    let mut done = os.ring_next(&mut ring).expect("next").expect("the write's completion");
    expect(&done.result().expect("written")).eq(5);
    let mut back = done.take_slot().expect("the write's slot back");
    drop(done);
    os.ring_set_len(&mut ring, &mut back, 0).expect("set_len");
    os.ring_give_back(&mut ring, back).map_err(|e| e.error).expect("give back");
    expect(&w.fs().read_to_string("/d/a").expect("read")).eq("Jelly");

    let into = os.ring_take_slot(&mut ring).expect("take").expect("a slot");
    os.ring_push(&mut ring, RingOp::read(&file, Some(1), into, RwFlags::empty(), Token(2)))
        .map_err(|e| e.error)
        .expect("push");
    os.ring_submit(&mut ring).expect("submit");
    let seen = drain(&w, &mut ring);
    expect(&seen.iter().map(|s| (s.token, s.result, s.bytes.clone())).collect::<Vec<_>>()).eq(vec![(2, Ok(4), b"elly".to_vec())]);
    unregister(&w, &mut ring, file);
    let lines = w.journal().lines().join("\n");
    assert!(lines.contains("os.io_uring.write") && lines.contains("os.io_uring.read"), "{lines}");
}

/// A chain runs in order, and a short transfer completes the rest `ECANCELED`: a declared
/// `short:` on the ring's write cuts it, and the `fsync` linked after it does not run.
///
/// Doors: `os.ring_push_chain`.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_short_write_cancels_the_rest_of_its_chain() {
    let w = world_from("faults: { os.io_uring.write: { short: 2, path: /d/a } }", "ring-short").expect("world");
    prepared(&w);
    let os = w.os();
    let f = w.fs().open("/d/a", OpenOptions::new().write(true)).expect("open");
    let mut ring = os.ring_setup(small()).expect("ring");
    let file = os.ring_register(&mut ring, &f).expect("register");
    let slot = filled(&w, &mut ring, b"world");
    let chain = [RingOp::write(&file, Some(0), slot, RwFlags::empty(), Token(1)), RingOp::fsync(&file, SyncKind::All, Token(2))];
    os.ring_push_chain(&mut ring, chain).map_err(|e| e.error).expect("chain");
    os.ring_submit(&mut ring).expect("submit");
    let seen: Vec<_> = drain(&w, &mut ring).into_iter().map(|s| (s.token, s.result)).collect();
    expect(&seen).eq(vec![(1, Ok(2)), (2, Err(Some(libc::ECANCELED)))]);
    expect(&w.fs().read_to_string("/d/a").expect("read")).eq("wollo");
    unregister(&w, &mut ring, file);
}

/// A multishot receive takes one pool slot per message and ends `ENOBUFS` with a message
/// queued and the pool empty; a re-arm after the slots go home receives the rest. A send
/// hands its slot back with its completion.
///
/// Doors: `os.ring_recv_group`, `os.ring_new_recv_group`.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_receive_pool_runs_dry_and_a_rearm_takes_the_rest() {
    let w = world_from("{}", "ring-recv").expect("world");
    let (os, net) = (w.os(), w.net());
    let (a, b) = net.unix_seqpacket_pair().expect("pair");
    for m in [&b"one"[..], b"two", b"three"] {
        net.send_fds(&a, &[], m).expect("send").expect("sent");
    }
    let mut ring = os.ring_setup(small()).expect("ring");
    let group = os.ring_recv_group(&ring).expect("the setup's pool");
    let file = os.ring_register(&mut ring, &b).expect("register");
    os.ring_push(&mut ring, RingOp::recv_multishot(&file, group, Token(7))).map_err(|e| e.error).expect("push");
    os.ring_submit(&mut ring).expect("submit");
    let seen = drain(&w, &mut ring);
    let shape: Vec<_> = seen.iter().map(|s| (s.bytes.clone(), s.more, s.no_buffers, s.result)).collect();
    expect(&shape).eq(vec![
        (b"one".to_vec(), true, false, Ok(3)),
        (b"two".to_vec(), true, false, Ok(3)),
        (Vec::new(), false, true, Err(Some(libc::ENOBUFS))),
    ]);
    let bigger = os.ring_new_recv_group(&mut ring, 4).expect("a second pool");
    os.ring_push(&mut ring, RingOp::recv(&file, bigger, Token(8))).map_err(|e| e.error).expect("re-arm");
    os.ring_submit(&mut ring).expect("submit");
    expect(&drain(&w, &mut ring).into_iter().map(|s| s.bytes).collect::<Vec<_>>()).eq(vec![b"three".to_vec()]);

    let back = os.ring_register(&mut ring, &a).expect("register");
    let slot = filled(&w, &mut ring, b"ping");
    os.ring_push(&mut ring, RingOp::send(&back, slot, Token(9))).map_err(|e| e.error).expect("push");
    os.ring_submit(&mut ring).expect("submit");
    let mut c = os.ring_next(&mut ring).expect("next").expect("the send's completion");
    expect(&c.result().expect("sent")).eq(4);
    let slot = c.take_slot().expect("the send's slot back");
    drop(c);
    os.ring_give_back(&mut ring, slot).map_err(|e| e.error).expect("give back");
    let mut buf = [0u8; 8];
    expect(&net.recv_fds(&b, &mut buf, 0).expect("recv").map(|(n, _)| n)).eq(Some(4));
    unregister(&w, &mut ring, file);
    unregister(&w, &mut ring, back);
}

/// A fixed file given up while an operation names it is closing until that operation's
/// completion is reaped, and then empty.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn an_entry_given_up_under_an_operation_closes_at_its_reap() {
    let w = world_from("{}", "ring-close").expect("world");
    let os = w.os();
    let fd = os.memfd_create(c"ring-close", worldports::MemfdFlags::CLOEXEC).expect("memfd");
    let mut ring = os.ring_setup(small()).expect("ring");
    let file = os.ring_register(&mut ring, &fd).expect("register");
    os.ring_push(&mut ring, RingOp::fsync(&file, SyncKind::Data, Token(1))).map_err(|e| e.error).expect("push");
    unregister(&w, &mut ring, file);
    expect(&os.ring_stats(&ring).expect("stats").closing).eq(1);
    os.ring_submit(&mut ring).expect("submit");
    expect(&drain(&w, &mut ring).into_iter().map(|s| (s.token, s.result)).collect::<Vec<_>>()).eq(vec![(1, Ok(0))]);
    expect(&os.ring_stats(&ring).expect("stats").closing).eq(0);
}

/// A ring's descriptor turns readable at the instant its completion is due, on the world's clock,
/// with no call of the ring's made since the submit.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_rings_descriptor_is_readable_once_a_completion_is_due() {
    let w = world_from("host: { kernel: { io_uring: { exec: 0us, latency: { nop: 5us } } } }", "ring-poll").expect("world");
    let ran = w.run_scheduled(&RunSettings::seeded(1), |w| {
        let os = w.os();
        let mut ring = os.ring_setup(small()).expect("ring");
        os.ring_push(&mut ring, RingOp::nop(Token(1))).map_err(|e| e.error).expect("push");
        os.ring_submit(&mut ring).expect("submit");
        let start = w.clock().now();
        let wait = |ring: &_, micros| {
            let mut entries = [worldports::PollEntry::new(ring, Interest::READABLE)];
            let by = start + Duration::from_micros(micros);
            (os.poll_by(&mut entries, by).expect("poll").is_some(), w.clock().now() - start)
        };
        assert_eq!(wait(&ring, 4), (false, Duration::from_micros(4)));
        assert_eq!(wait(&ring, 50), (true, Duration::from_micros(5)));
        assert!(os.ring_next(&mut ring).expect("next").is_some());
        assert_eq!(wait(&ring, 9), (false, Duration::from_micros(9)), "reaped");
    });
    assert_eq!(ran.end, RunEnded::Finished);
}

/// `io_uring_disabled` is the machine's: 2 refuses every ring with `EPERM`.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_machine_that_disables_io_uring_refuses_a_ring() {
    let w = world_from("host: { kernel: { options: { io_uring_disabled: 2 } } }", "ring-off").expect("world");
    let r = w.os().ring_setup(small()).map(drop).map_err(|e| e.raw_os_error());
    expect(&r).err(Some(libc::EPERM));
}

/// `host.kernel.io_uring`'s ranges are read and checked: a least past its most is refused,
/// naming the key.
#[test]
fn a_latency_range_is_checked() {
    let e = world_from("host: { kernel: { io_uring: { latency: { file: [9us, 2us] } } } }", "ring-range")
        .map(drop)
        .expect_err("refused");
    assert!(e.to_string().contains("kernel.io_uring.latency.file"), "{e}");
    world_from("host: { kernel: { io_uring: { exec: 0us, latency: { file: 8us, sync: [50us, 2ms] } } } }", "ring-range-ok").expect("a world");
}

/// Runs `body` as a scheduled run of `seed` on `w`, and answers what it answered.
fn scheduled<T: Send + 'static>(w: &SimWorld, seed: u64, body: impl FnOnce(&SimWorld) -> T + Send + 'static) -> T {
    let out = Arc::new(Mutex::new(None));
    let theirs = Arc::clone(&out);
    let ran = w.run_scheduled(&RunSettings::seeded(seed), move |w| {
        *theirs.lock().expect("the slot") = Some(body(&w));
    });
    assert!(matches!(ran.end, RunEnded::Finished), "the run ended {:?}", ran.end);
    out.lock().expect("the slot").take().expect("an answer")
}

/// In a scheduled run a timeout fires at its deadline on the world's clock; a cancel of an
/// operation not yet executed completes it `ECANCELED` and answers 0; a cancel of none
/// answers `ENOENT`.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_timeout_fires_and_a_cancel_finds_its_target() {
    let w = world_from("{}", "ring-timeout").expect("world");
    let seen = scheduled(&w, 1, |w| {
        let os = w.os();
        let mut ring = os.ring_setup(small()).expect("ring");
        let start = w.clock().now();
        os.ring_push(&mut ring, RingOp::timeout(start + Duration::from_millis(5), Token(1))).map_err(|e| e.error).expect("push");
        os.ring_push(&mut ring, RingOp::timeout(start + Duration::from_secs(5), Token(2))).map_err(|e| e.error).expect("push");
        os.ring_enter_by(&mut ring, 1, start + Duration::from_secs(1)).expect("enter").expect("the first fired");
        let fired_at = w.clock().now().saturating_since(start);
        let mut seen = drain(w, &mut ring);
        os.ring_push(&mut ring, RingOp::cancel(Token(2), Token(3))).map_err(|e| e.error).expect("push");
        os.ring_push(&mut ring, RingOp::cancel(Token(99), Token(4))).map_err(|e| e.error).expect("push");
        os.ring_enter_by(&mut ring, 3, start + Duration::from_secs(1)).expect("enter").expect("all three");
        seen.extend(drain(w, &mut ring));
        (fired_at, seen.into_iter().map(|s| (s.token, s.result)).collect::<Vec<_>>())
    });
    assert!(seen.0 >= Duration::from_millis(5) && seen.0 < Duration::from_millis(6), "fired after {:?}", seen.0);
    let mut rest = seen.1[1..].to_vec();
    rest.sort_unstable();
    expect(&seen.1[0]).eq((1, Err(Some(-1))));
    expect(&rest).eq(vec![(2, Err(Some(libc::ECANCELED))), (3, Ok(0)), (4, Err(Some(libc::ENOENT)))]);
}

/// One write and one `fsync`, unlinked, submitted together and crashed after both complete:
/// what survives across seeds.
fn unlinked_write_then_fsync(seed: u64, linked: bool, timing: &str) -> String {
    let w = world_from(&format!("host: {{ kernel: {{ {timing} }} }}"), &format!("ring-cs16-{seed}-{linked}")).expect("world");
    prepared(&w);
    scheduled(&w, seed, move |w| {
        let os = w.os();
        let f = w.fs().open("/d/a", OpenOptions::new().write(true)).expect("open");
        let mut ring = os.ring_setup(small()).expect("ring");
        let file = os.ring_register(&mut ring, &f).expect("register");
        let slot = filled(w, &mut ring, b"fresh");
        let write = RingOp::write(&file, Some(0), slot, RwFlags::empty(), Token(1));
        let fsync = RingOp::fsync(&file, SyncKind::All, Token(2));
        if linked {
            os.ring_push_chain(&mut ring, [write, fsync]).map_err(|e| e.error).expect("chain");
        } else {
            os.ring_push(&mut ring, write).map_err(|e| e.error).expect("push");
            os.ring_push(&mut ring, fsync).map_err(|e| e.error).expect("push");
        }
        let by = w.clock().now() + Duration::from_secs(1);
        os.ring_enter_by(&mut ring, 2, by).expect("enter").expect("both complete");
        drop(drain(w, &mut ring));
        unregister(w, &mut ring, file);
    });
    w.machine().crash();
    w.fs().read_to_string("/d/a").expect("read")
}

/// Under the adversarial rules an unlinked `fsync` executes before the write submitted
/// beside it on some seeds, and a crash then loses the write; linked after it, the write
/// always survives. Under the measured rules one class runs in submission order, and the write
/// survives unlinked too.
#[test]
#[cfg_attr(miri, ignore = "real files and threads")]
fn an_unlinked_fsync_may_not_cover_the_write_beside_it() {
    let adversarial = "io_uring: { latency: { file: [2us, 200us], sync: [50us, 2ms] } }";
    let unlinked: Vec<String> = (1..=24).map(|seed| unlinked_write_then_fsync(seed, false, adversarial)).collect();
    assert!(unlinked.iter().any(|s| s == "hello"), "no seed lost the write: {unlinked:?}");
    assert!(unlinked.iter().any(|s| s == "fresh"), "no seed kept the write: {unlinked:?}");
    for seed in 1..=8 {
        expect(&unlinked_write_then_fsync(seed, true, adversarial)).eq("fresh");
    }
    let measured = "io_uring: { exec: 0us, latency: { file: 8us, sync: 850us } }";
    for seed in 1..=8 {
        expect(&unlinked_write_then_fsync(seed, false, measured)).eq("fresh");
    }
}

/// One seed replays the ring's order exactly; seeds differ.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_seed_replays_the_rings_order() {
    let order = |seed: u64| {
        let w = world_from("{}", &format!("ring-order-{seed}")).expect("world");
        scheduled(&w, seed, |w| {
            let os = w.os();
            let mut ring = os.ring_setup(small()).expect("ring");
            for t in 0..6 {
                os.ring_push(&mut ring, RingOp::nop(Token(t))).map_err(|e| e.error).expect("push");
            }
            let by = w.clock().now() + Duration::from_secs(1);
            os.ring_enter_by(&mut ring, 6, by).expect("enter").expect("all six");
            drain(w, &mut ring).into_iter().map(|s| s.token).collect::<Vec<_>>()
        })
    };
    expect(&order(3)).eq(order(3));
    let orders: Vec<_> = (1..=8).map(order).collect();
    assert!(orders.iter().any(|o| *o != orders[0]), "every seed gave {:?}", orders[0]);
}
