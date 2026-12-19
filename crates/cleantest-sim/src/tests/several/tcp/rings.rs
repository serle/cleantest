//! The same over `io_uring`: a ring waits for the other machine as a program does.

use core::{ptr::NonNull, time::Duration};
use std::{vec, vec::Vec};

use worldports::{
    Completion as _, Event, Interest, IpFamily, MapFlags, Mapping as _, Net as _, Os as _, Prot, RingConfig, RingOf, RingOp, RwFlags, SingleIssuer, Timestamp, Token, World as _, ZcrxConfig,
};

use super::{MS, SECOND, SERVER, Stream, accepts, at, between, dials, each_seed, over, reads_all, sends, serves, sleep, text};
use crate::SimWorld;

const PAGE: usize = 4096;

fn small() -> RingConfig {
    RingConfig {
        entries: 16,
        recv_slots: 8,
        send_slots: 4,
        slot_len: 4096,
        files: 4,
        big_entries: false,
        buffers: 0,
        drop_within: SECOND,
        sq_poll: None,
    }
}

type Answer = (u64, Result<usize, i32>, Vec<u8>);

/// Waits for one more completion, and takes it.
fn next(w: &SimWorld, ring: &mut RingOf<SimWorld>) -> Answer {
    loop {
        if let Some(c) = w.os().ring_next(ring).expect("next") {
            return (c.token().0, c.result().map_err(|e| e.raw_os_error().unwrap_or(-1)), c.bytes().to_vec());
        }
        w.os().ring_enter_by(ring, 1, Timestamp::MAX).expect("entered");
    }
}

/// A send queued behind a connect that is in flight: it waits for the dial, which waits for the other
/// machine's answer.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_ring_connects_and_sends() {
    let a = |w: &SimWorld| {
        sleep(w, MS);
        let begun = w.clock().now();
        let mut ring = w.os().ring_setup(small()).expect("ring");
        let s = w.net().tcp_socket(IpFamily::V4, &[]).expect("a socket");
        let file = w.os().ring_register(&mut ring, &s).expect("registered");
        w.os().ring_push(&mut ring, RingOp::connect(&file, at(2, SERVER), Token(1))).map_err(|e| e.error).expect("pushed");
        assert!(w.os().ring_enter_by(&mut ring, 1, w.clock().now() + MS).expect("entered").is_none());
        let mut slot = w.os().ring_take_slot(&mut ring).expect("take").expect("a slot");
        w.os().ring_fill(&mut ring, &mut slot, b"SPX").expect("filled");
        w.os().ring_push(&mut ring, RingOp::send(&file, slot, Token(2))).map_err(|e| e.error).expect("pushed");
        let mut answers = [next(w, &mut ring), next(w, &mut ring)];
        answers.sort_by_key(|a| a.0);
        assert_eq!(answers, [(1, Ok(0), vec![]), (2, Ok(3), vec![])]);
        assert!(w.clock().now() >= begun + 10 * MS, "no round trip");
        w.os().ring_unregister(&mut ring, file).map_err(|e| e.error).expect("unregistered");
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        assert_eq!(reads_all(w, &accepts(w, &l)), b"SPX");
    };
    each_seed(", latency: 5ms", a, b);
}

/// A poller that watches the ring is told once the dial is answered, and not while it waits.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_ring_that_dials_is_not_ready() {
    let a = |w: &SimWorld| {
        sleep(w, MS);
        let begun = w.clock().now();
        let mut ring = w.os().ring_setup(small()).expect("ring");
        let poller = w.os().poller_create().expect("a poller");
        w.os().poller_add(&poller, &ring, Interest::READABLE, Token(1)).expect("watched");
        let s = w.net().tcp_socket(IpFamily::V4, &[]).expect("a socket");
        let file = w.os().ring_register(&mut ring, &s).expect("registered");
        w.os().ring_push(&mut ring, RingOp::connect(&file, at(2, SERVER), Token(1))).map_err(|e| e.error).expect("pushed");
        assert!(w.os().ring_enter_by(&mut ring, 1, w.clock().now() + MS).expect("entered").is_none());
        let mut events = [Event::default(); 2];
        let told = w.os().poller_wait_by(&poller, &mut events, Timestamp::MAX).expect("waited").is_some();
        assert!(told && w.clock().now() >= begun + 10 * MS, "told at {}", w.clock().now());
        assert_eq!(next(w, &mut ring), (1, Ok(0), vec![]));
        w.os().ring_unregister(&mut ring, file).map_err(|e| e.error).expect("unregistered");
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        assert_eq!(reads_all(w, &accepts(w, &l)), b"");
    };
    each_seed(", latency: 5ms", a, b);
}

/// A ring's connect answers the refusal itself.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_ring_is_refused() {
    let a = |w: &SimWorld| {
        let mut ring = w.os().ring_setup(small()).expect("ring");
        let s = w.net().tcp_socket(IpFamily::V4, &[]).expect("a socket");
        let file = w.os().ring_register(&mut ring, &s).expect("registered");
        w.os().ring_push(&mut ring, RingOp::connect(&file, at(2, 9), Token(1))).map_err(|e| e.error).expect("pushed");
        assert_eq!(next(w, &mut ring), (1, Err(libc::ECONNREFUSED), vec![]));
        w.os().ring_unregister(&mut ring, file).map_err(|e| e.error).expect("unregistered");
    };
    between(1, ", latency: 5ms", a, |_| {}, |_| {});
}

/// What a client of [`a_ring_receives`] and of [`a_ring_receives_without_a_copy`] sends.
fn asks(w: &SimWorld) {
    let s = dials(w, &[]);
    sends(w, &s, &text(600_000));
}

/// A multishot receive takes bytes of another machine to their end.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_ring_receives() {
    let b = |w: &SimWorld| {
        let l = serves(w);
        let s = accepts(w, &l);
        let mut ring = w.os().ring_setup(small()).expect("ring");
        let file = w.os().ring_register(&mut ring, &s).expect("registered");
        let group = w.os().ring_recv_group(&ring).expect("the pool");
        let mut all = Vec::new();
        loop {
            w.os().ring_push(&mut ring, RingOp::recv(&file, group, Token(1))).map_err(|e| e.error).expect("pushed");
            let (_, n, bytes) = next(w, &mut ring);
            all.extend(bytes);
            if n.expect("bytes") == 0 {
                break;
            }
        }
        assert!(all == text(600_000));
        w.os().ring_unregister(&mut ring, file).map_err(|e| e.error).expect("unregistered");
    };
    for seed in 1..=10 {
        between(seed, ", latency: [5us, 400us]", asks, b, |_| {});
    }
}

/// A ring reads a socket as it does a file, and the sender hears of the room that makes.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_ring_reads_a_socket_as_a_file() {
    let b = |w: &SimWorld| {
        let l = serves(w);
        let s = accepts(w, &l);
        sleep(w, SECOND);
        let begun = w.clock().now();
        let mut ring = w.os().ring_setup(small()).expect("ring");
        let file = w.os().ring_register(&mut ring, &s).expect("registered");
        let mut all = Vec::new();
        loop {
            let slot = w.os().ring_take_slot(&mut ring).expect("take").expect("a slot");
            w.os()
                .ring_push(&mut ring, RingOp::read(&file, None, slot, RwFlags::empty(), Token(1)))
                .map_err(|e| e.error)
                .expect("pushed");
            match next(w, &mut ring) {
                (_, Ok(0), _) => break,
                (_, Ok(_), bytes) => all.extend(bytes),
                (_, Err(e), _) => {
                    assert_eq!(e, libc::EAGAIN);
                    sleep(w, MS / 10);
                }
            }
        }
        assert!(all == text(600_000));
        assert!(w.clock().now() < begun + 100 * MS, "{begun} to {}", w.clock().now());
        w.os().ring_unregister(&mut ring, file).map_err(|e| e.error).expect("unregistered");
    };
    between(1, "", asks, b, |_| {});
}

/// The same without a copy, into two pages that go back and forth: more than the pair holds at a
/// time, so the receive has to fetch the rest from the network's store.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_ring_receives_without_a_copy() {
    const CARD: &str = "{ host: { devices: [ { nic: { ports: [ { name: eth0, queues: 2, devmem: true } ] } } ] } }";
    fn b(w: &SimWorld) {
        let l = serves(w);
        let s: Stream = accepts(w, &l);
        w.network().steer_flow(&s, "eth0", 1).expect("steered");
        let area = w.os().mmap_anon(2 * PAGE, Prot::READ | Prot::WRITE, MapFlags::PRIVATE).expect("an area");
        let base = NonNull::new(area.as_ptr()).expect("a mapping is never at 0");
        let mut ring: RingOf<SimWorld, SingleIssuer> = w.os().ring_setup_single_issuer(small()).expect("ring");
        let queue = ZcrxConfig {
            ifindex: w.net().if_nametoindex("eth0").expect("eth0"),
            rxq: 1,
            refill_entries: 8,
        };
        // SAFETY: the mapping outlives the ring, and only the ring's own calls read it.
        let queue = unsafe { w.os().ring_zcrx_register(&mut ring, &queue, base, area.len()) }.expect("registered");
        let file = w.os().ring_register(&mut ring, &s).expect("registered");
        w.os().ring_push(&mut ring, RingOp::recv_zc(&file, &queue, Token(1))).map_err(|e| e.error).expect("pushed");
        // By now the pair is full, and more waits behind it.
        sleep(w, SECOND);
        let (mut got, begun) = (0, w.clock().now());
        loop {
            w.os().ring_enter_by(&mut ring, 1, w.clock().now() + Duration::from_secs(5)).expect("entered").expect("in time");
            let mut ended = false;
            while let Some((n, page)) = w.os().ring_next(&mut ring).expect("next").map(|mut c| (c.result().expect("bytes"), c.take_zcrx())) {
                got += n;
                ended |= n == 0;
                if let Some(page) = page {
                    w.os().ring_zcrx_refill(&mut ring, page).map_err(|e| e.error).expect("given back");
                }
            }
            if ended {
                break;
            }
        }
        assert_eq!(got, 600_000);
        assert!(w.clock().now() < begun + 100 * MS, "{begun} to {}", w.clock().now());
        w.os().ring_unregister(&mut ring, file).map_err(|e| e.error).expect("unregistered");
        drop(ring);
    }
    for seed in 1..=5 {
        over(CARD, seed, "", asks, b, |_| {});
    }
}

/// A ring that dials keeps its place: a deadline ends the wait while nobody answers.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_wait_for_a_dial_ends_in_time() {
    let a = |w: &SimWorld| {
        sleep(w, MS);
        let mut ring = w.os().ring_setup(small()).expect("ring");
        let s = w.net().tcp_socket(IpFamily::V4, &[]).expect("a socket");
        let file = w.os().ring_register(&mut ring, &s).expect("registered");
        w.os().ring_push(&mut ring, RingOp::connect(&file, at(2, SERVER), Token(1))).map_err(|e| e.error).expect("pushed");
        let by = w.clock().now() + 5 * MS;
        assert!(w.os().ring_enter_by(&mut ring, 1, by).expect("entered").is_none());
        assert!(w.clock().now() >= by);
        assert_eq!(next(w, &mut ring), (1, Ok(0), vec![]));
        w.os().ring_unregister(&mut ring, file).map_err(|e| e.error).expect("unregistered");
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        assert_eq!(reads_all(w, &accepts(w, &l)), b"");
    };
    between(1, ", latency: 5ms", a, b, |_| {});
}
