//! What machines say to each other over the run's one fabric, and what is filled in for it.

use core::{net::SocketAddr, time::Duration};
use std::{
    format, iter,
    string::{String, ToString as _},
    sync::{Arc, Mutex},
    vec,
    vec::Vec,
};

use worldports::{Clock as _, Interest, Net as _, Random as _, RecvMsg, SockOpt, Timestamp, TimestampFlags, WallTime, World as _};

use super::{built, cluster, machine, run_one, run_over};
use crate::{
    ChildOutcome, SimWorld, TestId,
    scheduled::{RunEnded, RunSettings},
    several::{ClusterDecl, Drift, SimCluster, WallStep},
};

const SEEDS: u64 = 100;
const QUOTES: u8 = 8;
const US: Duration = Duration::from_micros(1);

fn at(machine: u8, port: u16) -> SocketAddr {
    SocketAddr::from(([10, 0, 0, machine], port))
}

/// `a` and `b` on one cable, each clock off by up to 200 ppm.
fn two(link: &str) -> ClusterDecl {
    let mut decl = cluster(vec![machine("a", "{}"), machine("b", "{}")], &format!("[ {{ cable: [a, b]{link} }} ]"));
    for m in &mut decl.machines {
        m.clock.drift = Drift::between(-200.0..=200.0);
    }
    decl
}

/// Answers each quote, until none has come for a while.
fn answers(w: &SimWorld) -> u32 {
    let socket = w.net().udp_bind(at(2, 7000), &[]).expect("bound");
    let (mut buf, mut answered) = ([0; 8], 0);
    while w.net().poll_by(&socket, Interest::READABLE, w.clock().now() + 5000 * US).expect("waited").is_some() {
        while let Some((n, from)) = w.net().recv_from(&socket, &mut buf).expect("received") {
            let worldports::NetAddr::Ip(from) = from else { panic!("{from:?}") };
            w.net().send_to(&socket, &buf[..n], from).expect("answered");
            answered += 1;
        }
    }
    answered
}

/// Asks each quote until it is answered, and returns how often it asked.
fn asks(w: &SimWorld) -> u32 {
    let socket = w.net().udp_bind(at(1, 7000), &[]).expect("bound");
    let (mut buf, mut asked) = ([0; 8], 0);
    for quote in 0..QUOTES {
        loop {
            asked += 1;
            w.net().send_to(&socket, &[quote], at(2, 7000)).expect("sent");
            w.net().poll_by(&socket, Interest::READABLE, w.clock().now() + 300 * US).expect("waited");
            let came = iter::from_fn(|| w.net().recv(&socket, &mut buf).expect("received").map(|_| buf[0]));
            if came.fold(false, |found, n| found | (n == quote)) {
                break;
            }
        }
    }
    asked
}

/// What a run leaves: its schedule, how often a quote was asked and answered, and both journals.
type Left = (Vec<u8>, [i64; 2], Vec<String>);

fn quotes(seed: u64) -> Left {
    let machines = Arc::new(built(two(", loss: 10%, latency: [5us, 40us]")));
    let out = Arc::new(Mutex::new([0; 2]));
    let (driven, put) = (Arc::clone(&machines), Arc::clone(&out));
    let names = machines.names().to_vec();
    let ran = run_one(&RunSettings::seeded(seed), &names, move || {
        driven.attach();
        let server = driven.start("b", "server", |w| answers(&w));
        let client = driven.start("a", "client", |w| asks(&w));
        *put.lock().expect("whole") = [client, server].map(|p| match p.wait() {
            ChildOutcome::Exited(n) => n.as_i64().expect("a count"),
            how => panic!("{how:?}"),
        });
    });
    assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    assert_eq!(machines.end(false), [], "seed {seed}");
    let lines = names.iter().flat_map(|m| machines.machine(m).world().journal().lines()).collect();
    let counted = *out.lock().expect("whole");
    (ran.schedule, counted, lines)
}

/// A UDP round trip between programs of two machines whose clocks differ, on a cable that loses
/// some of it: every quote is answered, and every seed replays.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn programs_of_two_machines_exchange_datagrams() {
    let mut again = 0;
    for seed in 1..=SEEDS {
        let first = quotes(seed);
        assert!(first == quotes(seed), "seed {seed} went another way the second time");
        assert!(first.1[1] >= QUOTES.into(), "seed {seed}");
        again += first.1[0] - i64::from(QUOTES);
    }
    assert!(again > 0, "nothing was lost");
}

/// The random bytes of `a` and `b`, and what of `a`'s datagrams came to `b`, and when.
type Seen = ([u64; 2], Vec<(u8, WallTime)>);

fn seen(seed: u64, machines: &[&str]) -> Seen {
    let each = machines.iter().map(|m| machine(m, "{}")).collect();
    let decl = cluster(each, &format!("[ {{ switch: [{}], loss: 20%, latency: [5us, 400us] }} ]", machines.join(", ")));
    let out = Arc::new(Mutex::new(None));
    let put = Arc::clone(&out);
    let ran = run_over(seed, decl, move |m| {
        let (a, b) = (m.machine("a").world(), m.machine("b").world());
        let drawn = [a, b].map(|w| w.random().next_u64().expect("drawn"));
        let stamps = TimestampFlags::RX_SOFTWARE | TimestampFlags::SOFTWARE;
        let rx = b.net().udp_bind(at(2, 7000), &[SockOpt::Timestamping(stamps)]).expect("bound");
        let tx = a.net().udp_bind(at(1, 7000), &[]).expect("bound");
        let other = m.names().iter().any(|n| n == "c").then(|| m.machine("c").world());
        for n in 0..20 {
            a.net().send_to(&tx, &[n], at(2, 7000)).expect("sent");
            if let Some(c) = other {
                // To the same switch, and to both of them.
                let from_c = c.net().udp_bind(at(3, 0), &[]).expect("bound");
                c.net().send_to(&from_c, &[n], at(2, 9)).expect("sent");
                a.net().send_to(&tx, &[n], at(3, 9)).expect("sent");
            }
        }
        b.clock().sleep_by(b.clock().now() + 2000 * US);
        let mut came = Vec::new();
        let mut buf = [0; 8];
        loop {
            let mut message = RecvMsg::new(&mut buf);
            if b.net().recv_msg(&rx, &mut message).expect("received").is_none() {
                break;
            }
            let stamp = message.meta.software_stamp.expect("a stamp");
            came.push((buf[0], stamp));
        }
        *put.lock().expect("whole") = Some((drawn, came));
    });
    assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    out.lock().expect("whole").take().expect("seen")
}

/// Another machine on the switch, however much it says, changes nothing that the others draw: no
/// random byte, no loss, no latency. The seed changes all three.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_third_machine_changes_no_draw_of_the_others() {
    let alone: Vec<Seen> = (1..=40).map(|seed| seen(seed, &["a", "b"])).collect();
    for (seed, two) in (1..).zip(&alone) {
        assert_eq!(seen(seed, &["a", "b", "c"]), *two, "seed {seed}");
    }
    assert!(alone.iter().any(|(_, came)| came.len() < 20), "nothing was lost");
    assert!(alone.windows(2).all(|w| w[0].0 != w[1].0 && w[0].1 != w[1].1), "two seeds alike");
    assert!(alone.iter().all(|(drawn, _)| drawn[0] != drawn[1]), "two machines alike");
}

/// A datagram is stamped with the date of the machine it comes to.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_receive_stamp_is_the_receivers_date() {
    let mut decl = cluster(vec![machine("a", "{}"), machine("b", "{}")], "[ { cable: [a, b], latency: 7us } ]");
    decl.machines[0].clock.offset = WallStep::Ahead(Duration::from_secs(60));
    decl.machines[1].clock.offset = WallStep::Ahead(Duration::from_secs(5));
    let ran = run_over(1, decl, |m| {
        let (a, b) = (m.machine("a").world(), m.machine("b").world());
        let stamps = TimestampFlags::RX_SOFTWARE | TimestampFlags::SOFTWARE;
        let rx = b.net().udp_bind(at(2, 7000), &[SockOpt::Timestamping(stamps)]).expect("bound");
        let tx = a.net().udp_bind(at(1, 7000), &[]).expect("bound");
        m.step_wall("b", WallStep::Ahead(Duration::from_secs(1)));
        a.net().send_to(&tx, b"SPX", at(2, 7000)).expect("sent");
        b.net().poll_by(&rx, Interest::READABLE, Timestamp::MAX).expect("waited");
        let mut buf = [0; 8];
        let mut message = RecvMsg::new(&mut buf);
        b.net().recv_msg(&rx, &mut message).expect("received");
        assert_eq!(message.meta.software_stamp, Some(WallTime::EPOCH + Duration::from_secs(6) + 7 * US));
    });
    assert_eq!(ran.end, RunEnded::Finished);
}

/// A slow clock shows one nanosecond twice: what its machine sends at the second does not leave at
/// the first, before the other machine had joined the group.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn nothing_is_sent_before_the_runs_present() {
    let mut decl = cluster(vec![machine("a", "{}"), machine("b", "{}")], "[ { switch: [a, b], latency: 1us } ]");
    decl.machines[0].clock.drift = Drift::ppm(-1000.0);
    let ran = run_over(1, decl, |m| {
        let (a, b) = (m.machine("a").world(), m.machine("b").world());
        let group = "239.1.1.1".parse().expect("a group");
        let rx = b.net().udp_bind(SocketAddr::from(([0, 0, 0, 0], 7000)), &[]).expect("bound");
        let tx = a.net().udp_bind(at(1, 7000), &[]).expect("bound");
        let shown = || a.clock().now();
        // The second instant of the run at which `a` shows the same.
        while {
            let before = shown();
            b.clock().sleep_by(b.clock().now() + Duration::from_nanos(1));
            shown() != before
        } {}
        let interface = b.net().if_nametoindex("eth0").expect("eth0");
        b.net().setsockopt(&rx, SockOpt::MulticastJoin { group, interface }).expect("joined");
        a.net().send_to(&tx, b"SPX", SocketAddr::new(group, 7000)).expect("sent");
        b.clock().sleep_by(b.clock().now() + 5 * US);
        assert!(b.net().recv(&rx, &mut [0; 8]).expect("looked").is_some(), "it left before the group was joined");
    });
    assert_eq!(ran.end, RunEnded::Finished);
}

fn refused(decl: ClusterDecl) -> String {
    SimCluster::build(decl, &TestId::new("several", None)).expect_err("refused").to_string()
}

/// What a declaration of several machines may not say, each refused by what is wrong.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn machines_that_could_not_be_are_refused() {
    let with = |address: &str| machine("a", &format!("{{ host: {{ devices: [ {{ nic: {{ ports: [ {{ name: eth0, address: {address} }} ] }} }} ] }} }}"));
    let cable = "[ { cable: [a, b] } ]";
    let mut far_off = two("");
    far_off.machines[1].clock.drift = Drift::ppm(1000.001);
    let mut twice = cluster(vec![with("10.0.0.2/24"), machine("b", "{}")], cable);
    for (decl, said) in [
        (cluster(vec![machine("a", "{}"), machine("a", "{}")], "[]"), "machines.a: another machine has that name"),
        (cluster(vec![machine("a/b", "{}")], "[]"), "`a/b` is no machine's name"),
        (cluster(vec![machine("a", "{ links: [ { cable: [eth0, eth0] } ] }")], "[]"), "machines.a.links: "),
        (cluster(vec![with("192.168.7.1/24"), machine("b", "{}")], cable), "`a.eth0` has no network in common"),
        (cluster(vec![with("10.0.0.2/24"), machine("b", "{}")], cable), "`a.eth0` and `b.eth0` both have the address"),
        (cluster(vec![machine("a", "{ clock: { tick: 3 } }"), machine("b", "{}")], "[ { cable: [a, c] } ]"), "c"),
        (far_off, "machines.b.clock.drift: "),
    ] {
        let why = refused(decl);
        assert!(why.contains(said), "{said} is not in: {why}");
    }
    twice.duplicate_identity = true;
    assert_eq!(built(twice).end(false), []);
}
