//! A machine that loses its power while it is connected.

use std::{os::fd::AsFd as _, vec::Vec};

use super::{MS, SECOND, SERVER, Stream, accepts, again, at, dials, driven, number, reads, reads_all, sends, serves, shown, sleep};
use crate::{
    ChildOutcome, SimWorld,
    several::{PowerOff, Program, SimCluster},
};
use worldports::{Interest, IpFamily, Net as _, NetAddr, Timestamp, World as _};
use worldports_host::Kernel as _;

fn starts(m: &SimCluster, on: &str, name: &str, body: fn(&SimWorld)) -> Program {
    m.start(on, name, move |w| body(&w))
}

fn ends_well(program: &Program) {
    let how = program.wait();
    assert!(matches!(how, ChildOutcome::Exited(_)), "{how:?}");
}

/// The port that a program asks for itself, as a peer behind a strict firewall does.
const OWN: u16 = 6000;

/// Connects to the server from `port`.
fn dials_from(w: &SimWorld, port: u16) -> Stream {
    sleep(w, MS);
    let s = w.net().tcp_socket(IpFamily::V4, &[]).expect("a socket");
    w.kernel().bind(s.as_fd(), &NetAddr::Ip(at(1, port))).expect("bound");
    assert_eq!(again(w, &s, at(2, SERVER)), Err(libc::EINPROGRESS));
    w.net().poll_by(&s, Interest::WRITABLE, Timestamp::MAX).expect("waited");
    assert!(w.net().take_error(&s).expect("told").is_none(), "connected");
    s
}

/// The machine that dialled comes back and dials again, from the same port: the old connection is
/// reset, and the new one carries nothing of it.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_second_life_dials_from_the_same_port() {
    driven(|m| {
        let server = starts(m, "b", "server", |w| {
            let l = serves(w);
            let (old, from) = {
                let s = accepts(w, &l);
                let from = w.net().peer_addr(&s).expect("a peer");
                (s, from)
            };
            assert_eq!(reads(w, &old), Ok(b"first life".to_vec()));
            let new: Stream = accepts(w, &l);
            assert_eq!(w.net().peer_addr(&new).expect("a peer"), from);
            assert_eq!(from, NetAddr::Ip(at(1, OWN)));
            assert_eq!(reads(w, &old), Err(libc::ECONNRESET));
            assert_eq!(reads_all(w, &new), b"second life");
        });
        let _first = starts(m, "a", "client", |w| {
            let s = dials_from(w, OWN);
            sends(w, &s, b"first life");
            sleep(w, 1000 * SECOND);
        });
        sleep(m.machine("b").world(), 100 * MS);
        m.power_off("a", PowerOff::default());
        m.boot("a");
        let second = starts(m, "a", "client", |w| {
            let begun = w.clock().now();
            let s = dials_from(w, OWN);
            assert!(w.clock().now() < begun + 10 * MS, "it waited for the second `Syn` of a usual dial");
            sends(w, &s, b"second life");
        });
        ends_well(&second);
        ends_well(&server);
    });
}

/// The machine that was dialled comes back, and knows nothing: what its peer sends is answered by
/// a reset.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_machine_that_forgot_resets_its_peers() {
    driven(|m| {
        let _server = starts(m, "b", "server", |w| {
            let l = serves(w);
            let _s = accepts(w, &l);
            sleep(w, 1000 * SECOND);
        });
        let client = starts(m, "a", "client", |w| {
            let s = dials(w, &[]);
            sleep(w, SECOND);
            assert!(w.net().take_error(&s).expect("told").is_none(), "a peer was told");
            sends(w, &s, b"are you there?");
            sleep(w, SECOND);
            assert_eq!(w.net().take_error(&s).expect("told").map(|e| number(&e)), Some(libc::ECONNRESET));
        });
        sleep(m.machine("a").world(), 100 * MS);
        m.power_off("b", PowerOff::default());
        m.boot("b");
        ends_well(&client);
    });
}

/// A peer reads no end of stream from a crash, however long it waits, and reads one from a machine
/// that is shut down.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_dead_machine_says_no_goodbye() {
    fn holds(w: &SimWorld) {
        let l = serves(w);
        let _held = accepts(w, &l);
        sleep(w, 1000 * SECOND);
    }
    driven(|m| {
        let _server = starts(m, "b", "server", holds);
        let client = starts(m, "a", "client", |w| {
            let s = dials(w, &[]);
            sleep(w, 100 * SECOND);
            assert_eq!(shown(w, &s), [false, true, false, false], "it was told something");
        });
        sleep(m.machine("a").world(), 100 * MS);
        m.power_off("b", PowerOff::default());
        ends_well(&client);
        m.boot("b");
        let _server = starts(m, "b", "server", holds);
        let client = starts(m, "a", "client", |w| assert_eq!(reads(w, &dials(w, &[])), Ok(Vec::new())));
        sleep(m.machine("a").world(), 100 * MS);
        m.shut_down("b");
        ends_well(&client);
    });
}
