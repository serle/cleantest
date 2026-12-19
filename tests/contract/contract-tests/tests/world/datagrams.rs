//! UDP sockets on the world's own loopback, and a poller over what it makes.

use std::{io, net::SocketAddr, time::Duration};

use cleantest_contract::SimWorld;
use worldports::{Event, Interest, Net, NetAddr, Os as _, RecvMsg, SendMeta, SendMsg, SockOpt, Token, World};

use crate::support::world_from;

type UdpSocket = <<SimWorld as World>::Net as Net>::UdpSocket;

const ANY: &str = "127.0.0.1:0";

fn bound(w: &SimWorld, opts: &[SockOpt]) -> (UdpSocket, SocketAddr) {
    bound_at(w, ANY, opts)
}

fn bound_at(w: &SimWorld, at: &str, opts: &[SockOpt]) -> (UdpSocket, SocketAddr) {
    let s = w.net().udp_bind(at.parse().expect("an address"), opts).expect("bind");
    match w.net().local_addr(&s).expect("its address") {
        NetAddr::Ip(at) => (s, at),
        other => panic!("{other:?}"),
    }
}

/// A receiver that falls behind loses what its buffer has no room for, and keeps what came first.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_full_receive_buffer_drops_the_newest() {
    let w = world_from("{}", "udp-full").expect("world");
    let (rx, to) = bound(&w, &[SockOpt::RecvBuffer(2000)]);
    let (tx, _) = bound(&w, &[]);
    for n in 0..8u8 {
        assert_eq!(w.net().send_to(&tx, &[n; 100], to).expect("a send never fails for it"), Some(100));
    }
    let mut buf = [0; 100];
    let mut seen = Vec::new();
    while let Some((n, _)) = w.net().recv_from(&rx, &mut buf).expect("recv") {
        seen.push((n, buf[0]));
    }
    assert_eq!(seen, [(100, 0), (100, 1), (100, 2), (100, 3)], "4,000 bytes hold four, 868 each");
}

/// Nobody at the port: the connected sender learns at its next call, the other never.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_connected_sender_learns_that_nobody_listens() {
    let w = world_from("{}", "udp-refused").expect("world");
    let (gone, nobody) = bound(&w, &[]);
    drop(gone);
    let (tx, _) = bound(&w, &[]);
    for _ in 0..2 {
        assert_eq!(w.net().send_to(&tx, b"SPX", nobody).expect("sent"), Some(3));
    }
    w.net().udp_connect(&tx, nobody).expect("connect");
    assert_eq!(w.net().send(&tx, b"SPX").expect("sent"), Some(3));
    let e = w.net().recv(&tx, &mut [0; 8]).expect_err("refused");
    assert_eq!(e.kind(), io::ErrorKind::ConnectionRefused);
    assert_eq!(w.net().recv(&tx, &mut [0; 8]).expect("told once"), None);
}

/// One send cut into segments arrives as datagrams, or as one with its stride for a receiver that
/// asked.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_segmented_send_is_cut_unless_the_receiver_takes_it_whole() {
    let w = world_from("{}", "udp-gso").expect("world");
    for (opts, expected) in [(&[][..], vec![(4, None), (4, None), (2, None)]), (&[SockOpt::UdpGro(true)][..], vec![(10, Some(4))])] {
        let (rx, to) = bound(&w, opts);
        let (tx, from) = bound(&w, &[]);
        let meta = SendMeta {
            to: Some(to),
            segment: Some(4),
            ..SendMeta::default()
        };
        assert_eq!(w.net().send_msg(&tx, &SendMsg { bytes: b"6050.25 C1", meta }).expect("send"), Some(10));
        let mut seen = Vec::new();
        loop {
            let mut buf = [0; 64];
            let mut m = RecvMsg::new(&mut buf);
            if w.net().recv_msg(&rx, &mut m).expect("recv").is_none() {
                break;
            }
            assert_eq!(m.meta.from, Some(from));
            seen.push((m.meta.len, m.meta.stride));
        }
        assert_eq!(seen, expected);
    }
}

/// Every socket that joined the group hears a multicast datagram, and no other.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_multicast_datagram_reaches_the_group() {
    let w = world_from("{}", "udp-group").expect("world");
    let group: SocketAddr = "239.1.1.1:30001".parse().expect("a group");
    let join = SockOpt::MulticastJoin { group: group.ip(), interface: 0 };
    let shared = SockOpt::ReuseAddr(true);
    let members = [bound_at(&w, "0.0.0.0:30001", &[shared, join]).0, bound_at(&w, "0.0.0.0:30001", &[shared, join]).0];
    let (outside, _) = bound_at(&w, "0.0.0.0:30001", &[shared]);
    let (tx, _) = bound(&w, &[]);
    w.net().send_to(&tx, b"SPX 6050.25", group).expect("send");
    let mut buf = [0; 16];
    for rx in &members {
        assert_eq!(w.net().recv(rx, &mut buf).expect("recv"), Some(11));
    }
    assert_eq!(w.net().recv(&outside, &mut buf).expect("recv"), None);
}

/// An edge is told once for each datagram that arrives, a level for as long as one waits; and a
/// wait for neither ends at its deadline on the world's clock.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_poller_tells_edges_and_levels_apart() {
    let w = world_from("{}", "udp-poller").expect("world");
    let (rx, to) = bound(&w, &[]);
    let (tx, _) = bound(&w, &[]);
    let (edge, level) = (w.os().poller_create().expect("poller"), w.os().poller_create().expect("poller"));
    w.os().poller_add(&edge, &rx, Interest::READABLE | Interest::EDGE, Token(1)).expect("add");
    w.os().poller_add(&level, &rx, Interest::READABLE, Token(2)).expect("add");
    let look = |p| {
        let mut events = [Event::default(); 4];
        w.os().poller_wait(p, &mut events).expect("wait").map_or(0, <[_]>::len)
    };
    assert_eq!((look(&edge), look(&level)), (0, 0));
    for _ in 0..2 {
        w.net().send_to(&tx, b"SPX", to).expect("send");
        assert_eq!((look(&edge), look(&level)), (1, 1));
        assert_eq!((look(&edge), look(&level)), (0, 1));
    }
    while w.net().recv(&rx, &mut [0; 8]).expect("recv").is_some() {}
    assert_eq!((look(&edge), look(&level)), (0, 0));
    let mut events = [Event::default(); 4];
    let by = w.clock().now();
    assert!(w.os().poller_wait_by(&level, &mut events, by).expect("wait").is_none());
    w.clock().advance(Duration::from_micros(1));
}

/// The message calls are fault points like any other.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_fault_fires_on_a_datagram_call() {
    let w = world_from("faults: { net.recv_msg: { nth: 2, fail: ENOMEM } }", "udp-fault").expect("world");
    let (rx, to) = bound(&w, &[]);
    w.net().send_to(&rx, b"SPX", to).expect("send");
    let mut buf = [0; 8];
    assert_eq!(w.net().recv_msg(&rx, &mut RecvMsg::new(&mut buf)).expect("first"), Some(3));
    let e = w.net().recv_msg(&rx, &mut RecvMsg::new(&mut buf)).expect_err("second");
    assert_eq!(e.raw_os_error(), Some(12));
}

/// Sends the numbers below `count` to a socket of `w` in one go, and returns what it reads.
fn arrivals(w: &SimWorld, count: u8) -> Vec<u8> {
    let (rx, to) = bound(w, &[]);
    let (tx, _) = bound(w, &[]);
    for n in 0..count {
        assert_eq!(w.net().send_to(&tx, &[n], to).expect("a lost datagram is sent all the same"), Some(1));
    }
    let mut buf = [0; 1];
    std::iter::from_fn(|| w.net().recv_from(&rx, &mut buf).expect("recv").map(|_| buf[0])).collect()
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_declared_loss_loses_its_part_of_the_datagrams_and_the_journal_says_so() {
    let w = world_from("faults: { net.datagram: { loss: 25% } }", "udp-loss").expect("world");
    let seen = arrivals(&w, 200);
    assert!((120..180).contains(&seen.len()), "about 150 of 200: {}", seen.len());
    assert!(seen.is_sorted(), "the rest keep their order: {seen:?}");
    let lost = w.journal().lines().iter().filter(|l| l.contains("1 of 1 datagrams lost")).count();
    assert_eq!(lost, 200 - seen.len());

    let w = world_from("faults: { net.datagram: { loss: 100% } }", "udp-loss-all").expect("world");
    assert_eq!(arrivals(&w, 20), [0; 0]);
}

/// Each arrives, and none is overtaken by more than was declared.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_declared_reorder_lets_that_many_overtake() {
    let w = world_from("faults: { net.datagram: { reorder: 2 } }", "udp-reorder").expect("world");
    let seen = arrivals(&w, 200);
    let mut sorted = seen.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, (0..200).collect::<Vec<u8>>());
    let overtaken = seen.iter().enumerate().map(|(i, n)| seen[..i].iter().filter(|m| *m > n).count());
    assert_eq!(overtaken.max(), Some(2), "{seen:?}");
}

/// A send cut in four, to a receiver that takes a send as one: the runs between the lost parts.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_lost_segment_cuts_a_coalesced_receive() {
    let w = world_from("faults: { net.datagram: { loss: 50% } }", "udp-loss-gro").expect("world");
    let (rx, to) = bound(&w, &[SockOpt::UdpGro(true)]);
    let (tx, _) = bound(&w, &[SockOpt::UdpSegment(10)]);
    let bytes: Vec<u8> = (0..40).collect();
    let (mut buf, mut cut) = ([0; 40], 0);
    for _ in 0..20 {
        w.net().send_to(&tx, &bytes, to).expect("sent");
        let mut next = 0;
        while let Some((n, _)) = w.net().recv_from(&rx, &mut buf).expect("recv") {
            assert_eq!((buf[0] % 10, n % 10), (0, 0), "whole segments");
            assert!(buf[0] >= next && buf[..n].is_sorted(), "in order");
            next = buf[n - 1] + 2;
            cut += usize::from(n < 40);
        }
    }
    assert!(cut > 0, "some send lost a part");
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn one_seed_loses_the_same_datagrams_and_another_loses_others() {
    use cleantest_contract::scheduled::{RunEnded, RunSettings};
    use std::sync::{Arc, Mutex};
    let run = |seed| {
        let w = world_from("faults: { net.datagram: { loss: 20%, reorder: 3 } }", "udp-loss-seed").expect("world");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let theirs = Arc::clone(&seen);
        let ran = w.run_scheduled(&RunSettings::seeded(seed), move |w| *theirs.lock().expect("alone") = arrivals(&w, 60));
        assert_eq!(ran.end, RunEnded::Finished);
        seen.lock().expect("alone").clone()
    };
    assert_eq!(run(5), run(5));
    assert_ne!(run(5), run(6));
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_datagram_fault_that_says_nothing_or_meets_nothing_is_refused() {
    for (fault, why) in [
        ("{}", "it says nothing"),
        ("{ loss: 0% }", "`0%` is no part of the datagrams"),
        ("{ loss: 0.5 }", "expected a string"),
        ("{ reorder: 0 }", "at least one later datagram overtakes"),
        ("{ loss: 1%, nth: 2 }", "unknown field `nth`"),
    ] {
        let refused = world_from(&format!("faults: {{ net.datagram: {fault} }}"), "udp-fault-refused").expect_err(fault).to_string();
        assert!(refused.contains("world.faults.net.datagram") && refused.contains(why), "{fault}: {refused}");
    }
    let refused = world_from("faults: { net.send: { loss: 1% } }", "udp-fault-misplaced").expect_err("a call loses nothing").to_string();
    assert!(refused.contains("under `net.datagram`"), "{refused}");

    let unmet = std::panic::catch_unwind(|| drop(world_from("faults: { net.datagram: { loss: 1% } }", "udp-fault-unmet").expect("world")));
    let said = unmet.expect_err("no datagram was sent");
    assert!(said.downcast_ref::<String>().is_some_and(|s| s.contains("no datagram was sent")));
}
