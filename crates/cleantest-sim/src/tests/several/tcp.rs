//! TCP between programs of two machines, through their own socket calls.

mod devmem;
mod pause;
mod power;
mod rings;

use core::{net::SocketAddr, time::Duration};
use std::{format, io, os::fd::AsFd as _, string::String, sync::Arc, vec, vec::Vec};

use worldports::{Clock as _, Event, Interest, IpFamily, Net as _, NetAddr, Os as _, Readiness, Shutdown, SockOpt, TcpListenerOf, TcpOf, Timestamp, Token, World as _};
use worldports_host::Kernel as _;

use super::{built, cluster, machine, run_one};
use crate::{
    ChildOutcome, SimWorld,
    scheduled::{RunEnded, RunSettings},
    several::SimCluster,
};

/// How many seeds a test runs that draws its segments and its losses.
const SEEDS: u64 = 50;
const MS: Duration = Duration::from_millis(1);
const SECOND: Duration = Duration::from_secs(1);
/// Where the server of most tests listens, on machine `b`.
const SERVER: u16 = 7000;

type Stream = TcpOf<SimWorld>;
type Listener = TcpListenerOf<SimWorld>;

fn at(machine: u8, port: u16) -> SocketAddr {
    SocketAddr::from(([10, 0, 0, machine], port))
}

/// A run of `a`'s program, of `b`'s, and of what the test does to the links meanwhile. Returns the
/// schedule and both journals.
fn between(seed: u64, link: &str, a: fn(&SimWorld), b: fn(&SimWorld), meanwhile: fn(&SimCluster)) -> (Vec<u8>, Vec<String>) {
    over("{}", seed, link, a, b, meanwhile)
}

/// The same, where the world of `b` is `served`.
fn over(served: &str, seed: u64, link: &str, a: fn(&SimWorld), b: fn(&SimWorld), meanwhile: fn(&SimCluster)) -> (Vec<u8>, Vec<String>) {
    pair(["{}", served], seed, link, a, b, meanwhile)
}

/// The same, where each has the world that is declared for it.
fn pair(worlds: [&str; 2], seed: u64, link: &str, a: fn(&SimWorld), b: fn(&SimWorld), meanwhile: fn(&SimCluster)) -> (Vec<u8>, Vec<String>) {
    let decl = cluster(vec![machine("a", worlds[0]), machine("b", worlds[1])], &format!("[ {{ cable: [a.eth0, b.eth0]{link} }} ]"));
    let machines = Arc::new(built(decl));
    let driven = Arc::clone(&machines);
    let names = machines.names().to_vec();
    let ran = run_one(&RunSettings::seeded(seed), &names, move || {
        driven.attach();
        let start = |on: &str, body: fn(&SimWorld)| driven.start(on, "program", move |w| body(&w));
        let programs = [start("b", b), start("a", a)];
        meanwhile(&driven);
        for program in programs {
            let how = program.wait();
            assert!(matches!(how, ChildOutcome::Exited(_)), "seed {seed}: {how:?}");
        }
    });
    assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    assert_eq!(machines.end(false), [], "seed {seed}");
    (ran.schedule, names.iter().flat_map(|m| machines.machine(m).world().journal().lines()).collect())
}

/// The same on many seeds.
fn each_seed(link: &str, a: fn(&SimWorld), b: fn(&SimWorld)) {
    for seed in 1..=SEEDS {
        between(seed, link, a, b, |_| {});
    }
}

fn sleep(w: &SimWorld, time: Duration) {
    w.clock().sleep_by(w.clock().now() + time);
}

fn serves(w: &SimWorld) -> Listener {
    w.net().tcp_listen(at(2, SERVER), 8, &[]).expect("listening")
}

fn accepts(w: &SimWorld, l: &Listener) -> Stream {
    w.net().tcp_accept_by(l, Timestamp::MAX).expect("accepted").expect("a connection").0
}

/// Connects to the server, once it is there.
fn dials(w: &SimWorld, opts: &[SockOpt]) -> Stream {
    sleep(w, MS);
    w.net().tcp_connect_by(at(2, SERVER), opts, Timestamp::MAX).expect("connected").expect("in time")
}

fn number(e: &io::Error) -> i32 {
    e.raw_os_error().unwrap_or(-1)
}

/// What the socket shows now of reading and of writing: `[r, w, closed, error]`.
fn shown(w: &SimWorld, s: &Stream) -> [bool; 4] {
    let ready = w.net().poll(s, Interest::READABLE | Interest::WRITABLE).expect("polled");
    [Readiness::READABLE, Readiness::WRITABLE, Readiness::HANGUP, Readiness::ERROR].map(|one| ready.is_some_and(|r| r.contains(one)))
}

fn reads(w: &SimWorld, s: &Stream) -> Result<Vec<u8>, i32> {
    let mut buf = vec![0; 8192];
    match w.net().recv_by(s, &mut buf, Timestamp::MAX) {
        Ok(n) => {
            buf.truncate(n.expect("in time"));
            Ok(buf)
        }
        Err(e) => Err(number(&e)),
    }
}

/// Everything up to the end of the stream.
fn reads_all(w: &SimWorld, s: &Stream) -> Vec<u8> {
    let mut all = Vec::new();
    loop {
        match reads(w, s).expect("bytes") {
            some if some.is_empty() => return all,
            some => all.extend(some),
        }
    }
}

fn sends(w: &SimWorld, s: &Stream, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        let n = w.net().send_by(s, bytes, Timestamp::MAX).expect("sent").expect("in time");
        bytes = &bytes[n..];
    }
}

/// `n` bytes of which each place has its own.
fn text(n: usize) -> Vec<u8> {
    (0..n).map(|i| u8::try_from(i * i % 251).unwrap_or(0)).collect()
}

fn again(w: &SimWorld, s: &Stream, to: SocketAddr) -> Result<(), i32> {
    w.kernel().connect(s.as_fd(), &NetAddr::Ip(to)).map_err(|e| number(&e))
}

/// `TCP_INFO`'s state.
fn state(w: &SimWorld, s: &Stream) -> u8 {
    let mut info = [0; 1];
    w.kernel().getsockopt(s.as_fd(), libc::IPPROTO_TCP, libc::TCP_INFO, &mut info).expect("told");
    info[0]
}

/// Bytes go both ways whole and in their order over a link that loses some, each side ends by
/// itself, and the same seed is the same run.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn bytes_arrive_whole_over_a_lossy_link() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[]);
        assert_eq!(w.net().peer_addr(&s).expect("a peer"), NetAddr::Ip(at(2, SERVER)));
        sends(w, &s, &text(60_000));
        w.net().shutdown(&s, Shutdown::Write).expect("shut");
        assert!(reads_all(w, &s) == text(30_000));
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        let s = accepts(w, &l);
        assert_eq!(w.net().local_addr(&s).expect("an address"), NetAddr::Ip(at(2, SERVER)));
        assert!(reads_all(w, &s) == text(60_000));
        sends(w, &s, &text(30_000));
    };
    for seed in 1..=SEEDS {
        let link = ", loss: 5%, latency: [5us, 400us]";
        let first = between(seed, link, a, b, |_| {});
        assert!(seed > 5 || first.0 == between(seed, link, a, b, |_| {}).0, "seed {seed} went another way the second time");
    }
}

/// A reader that sleeps stops the sender, and then gets everything.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_slow_reader_stops_the_sender() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[]);
        let begun = w.clock().now();
        sends(w, &s, &text(1 << 20));
        assert!(w.clock().now() > begun + SECOND, "a megabyte had room somewhere");
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        let s = accepts(w, &l);
        // Not at an instant when the sender asks by itself, which it does ever more seldom.
        sleep(w, 2 * SECOND);
        let begun = w.clock().now();
        assert!(reads_all(w, &s) == text(1 << 20));
        // Each read makes room, and the sender hears of it before it asks by itself.
        assert!(w.clock().now() < begun + 100 * MS, "{begun} to {}", w.clock().now());
    };
    for seed in 1..=5 {
        between(seed, ", latency: 100us, bandwidth: 10Gb/s, queue: 128KiB", a, b, |_| {});
    }
}

/// While a socket dials it shows nothing and takes nothing; then it is connected, as a second
/// `connect` tells once.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_dialling_socket_shows_nothing() {
    let a = |w: &SimWorld| {
        sleep(w, MS);
        let s = w.net().tcp_connect_start(at(2, SERVER), &[]).expect("dialling");
        for _ in 0..2 {
            assert_eq!((shown(w, &s), state(w, &s)), ([false; 4], 2));
            assert!(w.net().send(&s, b"SPX").expect("no room").is_none());
            assert!(w.net().recv(&s, &mut [0; 8]).expect("no bytes").is_none());
            assert_eq!(again(w, &s, at(2, SERVER)), Err(libc::EALREADY));
            assert_eq!(w.net().peer_addr(&s).map_err(|e| number(&e)), Err(libc::ENOTCONN));
            assert_eq!(w.net().poll_by(&s, Interest::WRITABLE, w.clock().now() + 4 * MS).expect("waited"), None);
        }
        assert!(w.net().poll_by(&s, Interest::WRITABLE, w.clock().now() + 3 * MS).expect("waited").is_some());
        assert_eq!((shown(w, &s), state(w, &s)), ([false, true, false, false], 1));
        assert_eq!([again(w, &s, at(2, SERVER)), again(w, &s, at(2, SERVER))], [Ok(()), Err(libc::EISCONN)]);
        sends(w, &s, b"SPX");
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        assert_eq!(reads_all(w, &accepts(w, &l)), b"SPX");
    };
    between(1, ", latency: 5ms", a, b, |_| {});
}

/// A poller that is told of a change once is told when the connection is up, however often it
/// looked before.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn an_edge_is_not_lost_while_dialling() {
    let a = |w: &SimWorld| {
        sleep(w, MS);
        for how in [Interest::EDGE, Interest::ONESHOT] {
            let poller = w.os().poller_create().expect("a poller");
            let s = w.net().tcp_connect_start(at(2, SERVER), &[]).expect("dialling");
            w.os().poller_add(&poller, &s, Interest::READABLE | Interest::WRITABLE | how, Token(7)).expect("watched");
            let mut events = [Event::default(); 4];
            assert!(w.os().poller_wait(&poller, &mut events).expect("looked").is_none());
            let told = w.os().poller_wait_by(&poller, &mut events, w.clock().now() + SECOND).expect("waited").expect("told in time");
            assert!(told.len() == 1 && told[0].readiness() == Readiness::WRITABLE, "{told:?}");
            assert!(w.os().poller_wait(&poller, &mut events).expect("looked").is_none(), "told twice");
        }
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        for _ in 0..2 {
            assert_eq!(reads_all(w, &accepts(w, &l)), b"");
        }
    };
    between(1, ", latency: 5ms", a, b, |_| {});
}

/// Where nobody listens the dial is refused after a round trip, and the socket may dial anew.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_refused_socket_dials_anew() {
    let a = |w: &SimWorld| {
        sleep(w, MS);
        let begun = w.clock().now();
        let s = w.net().tcp_connect_start(at(2, 9), &[]).expect("dialling");
        assert!(w.net().poll_by(&s, Interest::WRITABLE, Timestamp::MAX).expect("waited").is_some());
        assert!(w.clock().now() >= begun + 10 * MS, "no round trip");
        assert_eq!(shown(w, &s), [true, true, true, true]);
        assert_eq!(w.net().take_error(&s).expect("told").map(|e| number(&e)), Some(libc::ECONNREFUSED));
        assert_eq!(again(w, &s, at(2, SERVER)), Err(libc::ECONNABORTED));
        assert_eq!(again(w, &s, at(2, SERVER)), Err(libc::EINPROGRESS));
        assert!(w.net().poll_by(&s, Interest::WRITABLE, Timestamp::MAX).expect("waited").is_some());
        assert!(w.net().take_error(&s).expect("told").is_none());
        sends(w, &s, b"SPX");
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        assert_eq!(reads_all(w, &accepts(w, &l)), b"SPX");
    };
    between(1, ", latency: 5ms", a, b, |_| {});
}

/// A connection to the own address `to`, which is there at once.
fn connects_to_itself(w: &SimWorld, to: SocketAddr) {
    let l = w.net().tcp_listen(to, 1, &[]).expect("listening");
    let s = w.net().tcp_connect_start(to, &[]).expect("connected");
    sends(w, &s, b"SPX");
    let (taken, _) = w.net().tcp_accept(&l).expect("accepted").expect("at once");
    assert_eq!(reads(w, &taken), Ok(b"SPX".to_vec()));
}

/// The machine's own addresses stay inside it, one of nobody's network is not reached, and nobody
/// binds another machine's.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn an_address_is_one_machines() {
    let a = |w: &SimWorld| {
        let net = w.net();
        let refused = |answer: io::Result<Stream>| answer.map(drop).map_err(|e| number(&e));
        assert_eq!(refused(net.tcp_connect_start(SocketAddr::from(([192, 168, 9, 9], 80)), &[])), Err(libc::ENETUNREACH));
        assert_eq!(refused(net.tcp_connect_start(SocketAddr::from(([0xfd00, 0, 0, 0, 0, 0, 0, 2], 80)), &[])), Err(libc::ENETUNREACH));
        assert_eq!(net.tcp_listen(at(2, 80), 1, &[]).map(drop).map_err(|e| number(&e)), Err(libc::EADDRNOTAVAIL));
        connects_to_itself(w, at(1, SERVER));
        connects_to_itself(w, SocketAddr::from(([127, 0, 0, 1], SERVER)));
    };
    between(1, "", a, |_| {}, |_| {});
    // Not even where the machine's own datagrams go out and in again.
    let b = |w: &SimWorld| {
        let other = SocketAddr::from(([10, 1, 0, 2], 5000));
        let l = serves(w);
        let s = w.net().tcp_socket(IpFamily::V4, &[]).expect("a socket");
        w.kernel().bind(s.as_fd(), &NetAddr::Ip(other)).expect("bound");
        assert_eq!(again(w, &s, at(2, SERVER)), Ok(()));
        assert_eq!(w.net().tcp_accept(&l).expect("accepted").expect("at once").1, NetAddr::Ip(other));
    };
    let two_ports = "{ host: { own_addresses: over_links, devices: [ { nic: { ports: [ { name: eth0, address: 10.0.0.2/24 }, { name: eth1, address: 10.1.0.2/24 } ] } } ] } }";
    over(two_ports, 1, "", |_| {}, b, |_| {});
}

/// What had arrived before a reset is read first, then the error, once, then the end; and what a
/// poll shows of it.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_reset_comes_after_the_bytes() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[]);
        sends(w, &s, b"a question");
        sleep(w, SECOND);
        assert_eq!(shown(w, &s), [true, true, true, true]);
        assert_eq!(w.net().peer_addr(&s).map_err(|e| number(&e)), Err(libc::ENOTCONN));
        assert_eq!([reads(w, &s), reads(w, &s), reads(w, &s)], [Ok(b"an answer".to_vec()), Err(libc::ECONNRESET), Ok(vec![])]);
        assert_eq!(w.net().send(&s, b"x").map_err(|e| number(&e)), Err(libc::EPIPE));
    };
    // It closes with the question unread.
    let b = |w: &SimWorld| {
        let l = serves(w);
        let s = accepts(w, &l);
        sends(w, &s, b"an answer");
        sleep(w, 100 * MS);
    };
    each_seed(", latency: [5us, 400us]", a, b);
}

/// The peer of a program that closed learns it from a send: the first succeeds, the next is
/// `EPIPE`.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_send_to_a_closed_program_breaks() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[]);
        assert_eq!(reads_all(w, &s), b"");
        sends(w, &s, b"x");
        sleep(w, 10 * MS);
        assert_eq!(w.net().send(&s, b"x").map_err(|e| number(&e)), Err(libc::EPIPE));
        assert_eq!(reads(w, &s), Ok(vec![]));
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        drop(accepts(w, &l));
        sleep(w, SECOND);
    };
    between(1, "", a, b, |_| {});
}

/// A side that stops reading is not noticed by the one that sends, however much that is.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_peer_does_not_notice_a_shut_reading_side() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[]);
        sleep(w, 10 * MS);
        sends(w, &s, &text(1 << 20));
        assert_eq!(reads_all(w, &s), b"still here");
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        let s = accepts(w, &l);
        // By now the pair is full, and more waits behind it.
        sleep(w, SECOND);
        w.net().shutdown(&s, Shutdown::Read).expect("shut");
        let had = reads_all(w, &s);
        assert!(!had.is_empty() && text(1 << 20).starts_with(&had), "{} bytes", had.len());
        sleep(w, SECOND);
        sends(w, &s, b"still here");
        w.net().shutdown(&s, Shutdown::Write).expect("shut");
        sleep(w, SECOND);
    };
    for seed in 1..=5 {
        between(seed, "", a, b, |_| {});
    }
}

/// A dial that nobody answers ends when Linux's does, or when its program says.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn silence_ends_a_dial_and_a_connection() {
    let a = |w: &SimWorld| {
        sleep(w, 5 * SECOND);
        for (opts, least) in [(vec![], 131), (vec![SockOpt::TcpUserTimeout(5 * SECOND)], 5)] {
            let begun = w.clock().now();
            let failed = w.net().tcp_connect_by(at(2, SERVER), &opts, Timestamp::MAX).map(drop).expect_err("timed out");
            let took = w.clock().now().saturating_since(begun).as_secs();
            assert_eq!((number(&failed), took), (libc::ETIMEDOUT, least));
        }
    };
    // Connected before the cut, it says nothing, and asks after its idle peer.
    let idle = |w: &SimWorld| {
        let s = dials(w, &[]);
        for opt in [SockOpt::KeepAlive(Some(10 * SECOND)), SockOpt::KeepAliveInterval(2 * SECOND), SockOpt::KeepAliveCount(3)] {
            w.net().setsockopt(&s, opt).expect("set");
        }
        assert_eq!(reads(w, &s), Err(libc::ETIMEDOUT));
        assert_eq!(w.clock().now().as_nanos() / 1_000_000_000, 16);
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        while w.net().tcp_accept_by(&l, w.clock().now() + 200 * SECOND).expect("accepted").is_some_and(|(s, _)| {
            sleep(w, 200 * SECOND);
            drop(s);
            true
        }) {}
    };
    let cuts = |m: &SimCluster| {
        sleep(m.machine("a").world(), 2 * SECOND);
        m.links().cut("a.eth0", "b.eth0").expect("joined");
    };
    between(1, "", a, b, cuts);
    between(1, "", idle, b, cuts);
}

/// What a link loses while it is cut comes when it has healed.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_cut_that_heals_loses_nothing() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[]);
        for part in text(20_000).chunks(1000) {
            sends(w, &s, part);
            sleep(w, 100 * MS);
        }
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        assert!(reads_all(w, &accepts(w, &l)) == text(20_000));
    };
    let meanwhile = |m: &SimCluster| {
        let w = m.machine("a").world();
        sleep(w, 500 * MS);
        m.links().cut("a.eth0", "b.eth0").expect("joined");
        sleep(w, 900 * MS);
        m.links().heal("a.eth0", "b.eth0").expect("joined");
    };
    for seed in 1..=5 {
        between(seed, "", a, b, meanwhile);
    }
}

/// A backlog of 1 admits two; the third caller believes that it is connected, and is taken in once
/// there is room.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_full_queue_keeps_a_caller_waiting() {
    let a = |w: &SimWorld| {
        sleep(w, MS);
        let calls = || w.net().tcp_connect_start(at(2, SERVER), &[]).expect("dialling");
        let up = |s: &Stream, by: Duration| w.net().poll_by(s, Interest::WRITABLE, w.clock().now() + by).expect("waited").is_some();
        let first = [calls(), calls()];
        assert!(first.iter().all(|s| up(s, 10 * MS)));
        sleep(w, 10 * MS);
        let third = calls();
        assert!(!up(&third, 1900 * MS), "there was room for a third");
        assert!(up(&third, 2 * SECOND));
        sends(w, &third, b"third");
    };
    let b = |w: &SimWorld| {
        let l = w.net().tcp_listen(at(2, SERVER), 1, &[]).expect("listening");
        sleep(w, 2 * SECOND);
        let said: Vec<_> = (0..3).map(|_| accepts(w, &l)).map(|s| reads_all(w, &s)).collect();
        assert_eq!(said, [b"".to_vec(), vec![], b"third".to_vec()]);
    };
    between(1, "", a, b, |_| {});
}

/// Callers from inside the machine stand in the same queue.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn own_callers_take_room_in_the_queue() {
    let a = |w: &SimWorld| {
        sleep(w, MS);
        let s = w.net().tcp_connect_start(at(2, SERVER), &[]).expect("dialling");
        assert!(w.net().poll_by(&s, Interest::WRITABLE, w.clock().now() + 900 * MS).expect("waited").is_none(), "there was room");
        assert!(w.net().poll_by(&s, Interest::WRITABLE, w.clock().now() + SECOND).expect("waited").is_some());
    };
    let b = |w: &SimWorld| {
        let l = w.net().tcp_listen(at(2, SERVER), 1, &[]).expect("listening");
        let own = [(); 2].map(|()| w.net().tcp_connect_start(at(2, SERVER), &[]).expect("connected"));
        sleep(w, SECOND / 2);
        for s in own {
            let (_, from) = w.net().tcp_accept(&l).expect("accepted").expect("a connection");
            assert_eq!(from, w.net().local_addr(&s).expect("an address"));
        }
        accepts(w, &l);
    };
    between(1, "", a, b, |_| {});
}

/// A listener that closes resets whoever it had not accepted.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_closed_listener_resets_its_queue() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[]);
        assert_eq!(reads(w, &s), Err(libc::ECONNRESET));
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        sleep(w, SECOND);
        drop(l);
    };
    between(1, "", a, b, |_| {});
}

/// The side that ended first keeps its port for a minute: nobody binds it without
/// `SO_REUSEADDR`.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_lingering_connection_keeps_its_port() {
    let a = |w: &SimWorld| {
        assert_eq!(reads_all(w, &dials(w, &[])), b"");
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        drop(accepts(w, &l));
        drop(l);
        sleep(w, SECOND);
        let listens = |opts: &[SockOpt]| w.net().tcp_listen(at(2, SERVER), 8, opts).map(drop).map_err(|e| number(&e));
        assert_eq!(listens(&[]), Err(libc::EADDRINUSE));
        // The connection came from a socket without the option.
        assert_eq!(listens(&[SockOpt::ReuseAddr(true)]), Err(libc::EADDRINUSE));
        sleep(w, 60 * SECOND);
        assert_eq!(listens(&[]), Ok(()));
    };
    between(1, "", a, b, |_| {});
}

/// The port of a connection that still answers its peer is given to nobody.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_lingering_port_is_not_given_out() {
    let a = |w: &SimWorld| {
        let s = dials(w, &[]);
        let its = w.net().local_addr(&s).expect("an address");
        drop(s);
        // Once round all the ports there are.
        for _ in 32768..=60999 {
            let other = w.net().tcp_listen(at(1, 0), 1, &[]).expect("listening");
            assert_ne!(w.net().local_addr(&other).expect("an address"), its);
        }
    };
    let b = |w: &SimWorld| {
        let l = serves(w);
        assert_eq!(reads_all(w, &accepts(w, &l)), b"");
    };
    between(1, "", a, b, |_| {});
}

/// A killed program's descriptors close as if it had closed them: the peer reads the end, or is
/// reset by what was not read.
#[test]
#[cfg_attr(miri, ignore = "real sockets")]
fn a_killed_program_closes_its_connections() {
    driven(|m| {
        let server = |w: SimWorld| {
            let l = serves(&w);
            let _held = [accepts(&w, &l), accepts(&w, &l)];
            sleep(&w, 1000 * SECOND);
        };
        let client = |w: SimWorld| {
            let [quiet, asks] = [dials(&w, &[]), dials(&w, &[])];
            sends(&w, &asks, b"a question");
            assert_eq!((reads(&w, &quiet), reads(&w, &asks)), (Ok(vec![]), Err(libc::ECONNRESET)));
        };
        let server = m.start("b", "server", server);
        let client = m.start("a", "client", client);
        sleep(m.machine("a").world(), SECOND);
        server.kill();
        let how = client.wait();
        assert!(matches!(how, ChildOutcome::Exited(_)), "{how:?}");
        assert!(matches!(server.wait(), ChildOutcome::Signalled(_)));
    });
}

/// A run whose own thread does it all.
fn driven(drives: fn(&SimCluster)) {
    let machines = Arc::new(built(cluster(vec![machine("a", "{}"), machine("b", "{}")], "[ { cable: [a, b] } ]")));
    let names = machines.names().to_vec();
    let driven = Arc::clone(&machines);
    let ran = run_one(&RunSettings::seeded(1), &names, move || {
        driven.attach();
        drives(&driven);
    });
    assert_eq!(ran.end, RunEnded::Finished);
    assert_eq!(machines.end(false), []);
}
