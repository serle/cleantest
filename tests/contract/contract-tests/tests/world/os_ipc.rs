//! The conformance suite's socket and device doors, dual: a Unix socket pair passing a
//! descriptor, a named listener, and the ethtool door on the loopback every machine has, each
//! one generic check run as one test on `Host` (`_on_host`) and one on a test world (`_on_sim`).

use std::{
    fs,
    num::NonZeroU32,
    path::Path,
    process,
    sync::{Arc, atomic::AtomicU32},
    thread,
};

use cleantest_contract::SimWorld;
use worldports::{DescriptorKind, FdsTruncated, MemfdFlags, ReceivedFdOf, Seals, World, conformance::fds_truncation, prelude::*};
use worldports_host::Host;

use crate::support::{NEVER, RealDescriptors, expect, shape, world_from};

/// A descriptor and bytes over a pair, then over a named socket at `path`.
///
/// Doors: `net.unix_seqpacket_pair`, `net.send_fds`, `net.recv_fds_by`, `net.unix_seqpacket_listen`, `net.unix_seqpacket_connect`, `net.unix_seqpacket_accept_by`, `net.ethtool_drvinfo`.
fn sockets<W: RealDescriptors>(w: &W, path: &Path) -> Vec<String> {
    let (os, net) = (w.os(), w.net());
    let (a, b) = net.unix_seqpacket_pair().expect("unix_seqpacket_pair");
    let fd = os.memfd_create(c"passed", MemfdFlags::CLOEXEC).expect("memfd_create");
    let mut out = vec![format!("sent {:?}", net.send_fds(&a, &[&fd], b"hi"))];
    let mut buf = [0u8; 8];
    let got = net.recv_fds_by(&b, &mut buf, 4, NEVER);
    out.push(format!("received {:?}", got.as_ref().map(|m| m.as_ref().map(|(n, fds)| (*n, fds.len())))));
    net.send_fds(&a, &[&fd, &fd], b"two").expect("send_fds");
    let cut = net.recv_fds_by(&b, &mut buf, 1, NEVER).expect_err("two descriptors into room for one");
    let arrived = cut.get_ref().and_then(|e| e.downcast_ref::<FdsTruncated<ReceivedFdOf<W>>>()).map(|t| (t.bytes, t.fds.len()));
    out.push(format!("cut to room for one {arrived:?}"));
    let listener = net.unix_seqpacket_listen(path, 16, &[]).expect("unix_seqpacket_listen");
    out.push(format!("bound twice {}", shape(&net.unix_seqpacket_listen(path, 16, &[]))));
    let c = net.unix_seqpacket_connect(path, &[]).expect("unix_seqpacket_connect").expect("room in the backlog");
    let (s, _peer) = net.unix_seqpacket_accept_by(&listener, NEVER).expect("unix_seqpacket_accept_by").expect("a connection");
    out.push(format!("over the named pair {:?}", net.send_fds(&c, &[], b"x")));
    out.push(format!("read {:?}", net.recv_fds_by(&s, &mut buf, 0, NEVER).map(|m| m.map(|(n, _)| n))));
    out.push(format!("lo {}", shape(&net.ethtool_drvinfo("lo"))));
    out.push(format!("no such interface {:?}", net.ethtool_drvinfo("ct-none0").map(drop).map_err(|e| e.kind())));
    out
}

/// What every world answers to [`sockets`].
const SOCKETS: &[&str] = &[
    "sent Ok(Some(2))",
    "received Ok(Some((2, 1)))",
    "cut to room for one Some((3, 1))",
    "bound twice errno 98",
    "over the named pair Ok(Some(1))",
    "read Ok(Some(1))",
    "lo errno 95",
    "no such interface Err(NotFound)",
];

#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn sockets_on_host() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("os-ipc-{}", process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("a directory for the socket");
    let got = sockets(&Host, &dir.join("s.sock"));
    fs::remove_dir_all(&dir).expect("clean up");
    expect(&got).eq(SOCKETS);
}

#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn sockets_on_sim() {
    let w = SimWorld::new();
    w.fs().create_dir_all("/run/desk").expect("mkdir");
    expect(&sockets(&w, Path::new("/run/desk/s.sock"))).eq(SOCKETS);
}

/// A cut `recv_fds` hands back the world's own descriptors: the contract's own check,
/// `conformance::fds_truncation`. The simulator forwards to the kernel and makes the kernel's cut
/// its own.
///
/// Doors: `net.recv_fds_by`.
fn cut_message<W: World>(w: &W) -> Vec<String> {
    vec![format!("{:?}", fds_truncation(w).map_err(|e| e.to_string()))]
}

/// What every world answers to [`cut_message`].
const CUT_MESSAGE: &[&str] = &["Ok(())"];

#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn cut_message_on_host() {
    expect(&cut_message(&Host)).eq(CUT_MESSAGE);
}

#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn cut_message_on_sim() {
    expect(&cut_message(&SimWorld::new())).eq(CUT_MESSAGE);
}

/// A peer is run by the world's user, and by another one where a fault says so: what a program
/// that serves only its own user must refuse.
///
/// Doors: `net.peer_credentials`.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_peer_is_run_by_the_worlds_user_or_by_the_one_a_fault_names() {
    let w = world_from("faults: { net.peer_credentials: { nth: 2, user: 1001 } }", "peer-user").expect("world");
    let (a, _b) = w.net().unix_seqpacket_pair().expect("a pair");
    let peer = || w.net().peer_credentials(&a).expect("the peer");
    let (own, stranger, again) = (peer(), peer(), peer());
    assert_eq!((own.pid, own.uid), (Some(w.os().getpid()), w.os().geteuid()));
    assert_eq!((stranger.pid, stranger.uid), (own.pid, 1001), "the same process, of another user");
    assert_eq!(again, own);

    let refused = world_from("faults: { net.send: { user: 1001 } }", "peer-user-misplaced").expect_err("no peer is asked of there");
    expect(&refused.to_string().as_str()).contains_substring("`user:` applies to `net.peer_credentials`");
}

/// A child that connected is named by its own PID in the world, and still is once it has exited.
///
/// Doors: `net.peer_credentials`.
#[test]
#[cfg_attr(miri, ignore = "real processes")]
fn a_child_that_connected_and_exited_is_named() {
    let w = world_from("{}", "peer-child").expect("world");
    let path = Path::new("/d/registry.sock");
    w.fs().create_dir_all(Path::new("/d")).expect("a directory");
    let listener = w.net().unix_seqpacket_listen(path, 4, &[]).expect("listening");
    let child = w.fork_with(|w| {
        let s = w.net().unix_seqpacket_connect(path, &[]).expect("connected").expect("room");
        i32::from(w.net().peer_credentials(&s).expect("the parent").pid == Some(w.os().getpid()))
    });
    expect(&child.value().as_i64()).eq(Some(0));
    let (s, _) = w.net().unix_seqpacket_accept(&listener).expect("accepted").expect("a connection");
    assert_eq!(w.net().peer_credentials(&s).expect("the child").pid, Some(child.pid()));
}

/// A modelled object outlives its sender's descriptor while it is on its way through a socket, and
/// ends with the receiver's.
///
/// Doors: `net.unix_stream_send_fds`, `net.unix_stream_recv_fds`, `os.descriptor_kind`.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn an_object_lives_on_in_a_socket() {
    let w = world_from("{}", "object-in-a-socket").expect("world");
    let (os, net) = (w.os(), w.net());
    let (a, b) = net.unix_stream_pair().expect("a pair");
    let file = os.memfd_create(c"shared", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).expect("a memfd");
    w.fs().set_len(&file, 4096).expect("its size");
    os.add_seals(&file, Seals::SHRINK).expect("sealed");
    let buf = os.udmabuf_create(&file, 0..4096).expect("a dma-buf");
    assert_eq!(net.unix_stream_send_fds(&a, &[buf.descriptor()], b"SPX").expect("sent"), Some(3));
    drop(buf);
    let mut fds = Vec::with_capacity(1);
    net.unix_stream_recv_fds(&b, &mut [0; 8], &mut fds).expect("received");
    let kind = os.descriptor_kind(&fds[0]).expect("a kind");
    assert!(matches!(kind, DescriptorKind::DmaBuf), "{kind:?}");
}

/// A stream's descriptors are cut as a message's are, by the same fault.
///
/// Doors: `net.unix_stream_send_fds`, `net.unix_stream_recv_fds`.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_streams_descriptors_are_dropped_by_a_fault() {
    let w = world_from("faults: { net.unix_stream_recv_fds: { truncate: fds } }", "stream-cut").expect("world");
    let (a, b) = w.net().unix_stream_pair().expect("a pair");
    assert_eq!(w.net().unix_stream_send_fds(&a, &[&a], b"SPX").expect("sent"), Some(3));
    let mut fds = Vec::with_capacity(4);
    let cut = w.net().unix_stream_recv_fds(&b, &mut [0; 8], &mut fds).expect_err("its descriptors are gone");
    expect(&format!("{cut}").as_str()).contains_substring("descriptor");
    assert!(fds.is_empty());
}

/// A masked futex wait off a scheduled run is the real `FUTEX_WAIT_BITSET`: a wake of another
/// bit reaches nobody, and a wake of a mask holding the waiter's bit ends its wait.
///
/// Doors: `os.futex_wait_bitset_by`, `os.futex_wake_bitset`, `threads.spawn`, `threads.join_by`.
fn masked_wake<W: World>(w: &W) -> Vec<String> {
    let (low, high) = (NonZeroU32::MIN, NonZeroU32::MIN.saturating_add(1));
    let word = Arc::new(AtomicU32::new(0));
    let (theirs, waiter) = (Arc::clone(&word), w.clone());
    let mut h = w
        .threads()
        .spawn("masked-waiter", move || waiter.os().futex_wait_bitset_by(&theirs, 0, low, NEVER).map_err(|e| e.kind()))
        .expect("spawn");
    let mut out = Vec::new();
    loop {
        let other = w.os().futex_wake_bitset(&word, 1, high).expect("a wake of another bit");
        if other != 0 {
            out.push(format!("a wake of another bit woke {other}"));
        }
        if w.os().futex_wake_bitset(&word, 1, low | high).expect("a wake of both bits") == 1 {
            break;
        }
        thread::yield_now();
    }
    out.push(format!("{:?}", w.threads().join_by(&mut h, NEVER).map(|j| j.map(|r| r.ok()))));
    out
}

/// What every world answers to [`masked_wake`].
const MASKED_WAKE: &[&str] = &["Ok(Some(Some(Ok(Some(Woken)))))"];

#[test]
#[cfg_attr(miri, ignore = "a real futex")]
fn masked_wake_on_host() {
    expect(&masked_wake(&Host)).eq(MASKED_WAKE);
}

#[test]
#[cfg_attr(miri, ignore = "a real futex")]
fn masked_wake_on_sim() {
    expect(&masked_wake(&SimWorld::new())).eq(MASKED_WAKE);
}
