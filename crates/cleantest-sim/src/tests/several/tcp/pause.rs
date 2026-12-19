//! TCP to a machine whose software stands still: its kernel goes on, so its peer is answered, and
//! learns of the pause only by the room that is not made.

use worldports::{Net as _, SockOpt, Timestamp, World as _};

use super::{MS, SECOND, accepts, between, dials, number, reads, reads_all, sends, serves, sleep, text};
use crate::{SimWorld, several::SimCluster};

/// `b` stands still from 2 s to 62 s.
fn pauses_b(m: &SimCluster) {
    sleep(m.machine("a").world(), 2 * SECOND);
    m.pause("b", Some(60 * SECOND));
}

/// The sender is taken from until the reader's room is full, and then waits; the reader wakes to
/// everything that came.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_still_reader_takes_what_it_has_room_for() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[]);
        sleep(w, 3 * SECOND);
        let mut taken = 0;
        let bytes = text(8 << 20);
        while let Some(n) = w.net().send_by(&s, &bytes[taken..], w.clock().now() + SECOND).expect("the peer answers") {
            taken += n;
        }
        assert!(64 << 10 < taken && taken < bytes.len(), "{taken} bytes taken");
        assert!(w.clock().now() < Timestamp::ZERO + 10 * SECOND, "it would wait at {}", w.clock().now());
        sends(w, &s, &bytes[taken..]);
        assert!(w.clock().now() > Timestamp::ZERO + 60 * SECOND);
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        let s = accepts(w, &l);
        assert!(reads_all(w, &s) == text(8 << 20));
    };
    between(1, "", a, b, pauses_b);
}

/// The questions of a keepalive are the kernel's to answer, so a pause far longer than they allow
/// ends nothing.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_still_peer_answers_a_keepalive() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[]);
        for opt in [SockOpt::KeepAlive(Some(5 * SECOND)), SockOpt::KeepAliveInterval(SECOND), SockOpt::KeepAliveCount(3)] {
            w.net().setsockopt(&s, opt).expect("set");
        }
        assert_eq!(reads(w, &s), Ok(b"here".to_vec()));
        assert!(w.clock().now() >= Timestamp::ZERO + 62 * SECOND);
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        let s = accepts(w, &l);
        sleep(w, 10 * SECOND);
        sends(w, &s, b"here");
        sleep(w, 100 * MS);
    };
    between(1, "", a, b, pauses_b);
}

/// A user timeout counts how long no room was made, however alive the peer's kernel is: it ends the
/// sender's connection to a machine that stands still.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_user_timeout_gives_up_on_a_still_reader() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[SockOpt::TcpUserTimeout(5 * SECOND)]);
        sleep(w, 3 * SECOND);
        let bytes = text(8 << 20);
        let mut taken = 0;
        let failed = loop {
            match w.net().send_by(&s, &bytes[taken..], Timestamp::MAX) {
                Ok(n) => taken += n.expect("in time"),
                Err(e) => break number(&e),
            }
        };
        assert_eq!(failed, libc::ETIMEDOUT);
        let given_up = w.clock().now();
        assert!((8..12).contains(&(given_up.as_nanos() / 1_000_000_000)), "at {given_up}");
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        let s = accepts(w, &l);
        while reads(w, &s).is_ok_and(|some| !some.is_empty()) {}
    };
    between(1, "", a, b, pauses_b);
}

/// The still machine's own timers are its kernel's, and go on: its program wakes to a connection that
/// timed out meanwhile.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_still_machines_own_keepalive_goes_on() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[]);
        sleep(w, 100 * SECOND);
        drop(s);
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        let s = accepts(w, &l);
        for opt in [SockOpt::KeepAlive(Some(5 * SECOND)), SockOpt::KeepAliveInterval(SECOND), SockOpt::KeepAliveCount(3)] {
            w.net().setsockopt(&s, opt).expect("set");
        }
        assert_eq!(reads(w, &s), Err(libc::ETIMEDOUT));
        assert_eq!(w.clock().now(), Timestamp::ZERO + 62 * SECOND);
    };
    between(1, "", a, b, |m| {
        pauses_b(m);
        m.links().cut("a.eth0", "b.eth0").expect("joined");
        sleep(m.machine("a").world(), 30 * SECOND);
        m.links().heal("a.eth0", "b.eth0").expect("joined");
    });
}
