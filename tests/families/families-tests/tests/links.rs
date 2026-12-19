//! Tests that join two families over the machine's links: what one sends, the other reads.

use std::{
    fmt::Debug,
    sync::{Arc, Mutex},
    time::Duration,
};

use cleantest_contract::{
    SimClock, SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use worldports::{NetAddr, prelude::*};

use crate::{
    dpdk::program::Alone,
    support::{world_from, world_on},
};

const SEEDS: u64 = 200;
const DPDK: &str = "librte_eal.so.26: {}, librte_mempool.so.26: {}, librte_mbuf.so.26: {}, librte_ethdev.so.26: {}";

/// What `body` answers in a run of `yaml`'s world under `seed`.
fn run<T: Send + 'static>(yaml: &str, seed: u64, body: impl Fn(&SimWorld) -> T + Send + 'static) -> T {
    let out = Arc::new(Mutex::new(None));
    let put = Arc::clone(&out);
    let ran = world_from(yaml, "links").run_scheduled(&RunSettings::seeded(seed), move |w| *put.lock().expect("whole") = Some(body(&w)));
    assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    out.lock().expect("whole").take().expect("an answer")
}

/// What `body` answers under every seed, each the same when it runs again.
fn every_seed<T: PartialEq + Debug + Send + 'static>(yaml: &str, body: impl Fn(&SimWorld) -> T + Copy + Send + 'static) -> Vec<T> {
    let all: Vec<T> = (1..=SEEDS).map(|seed| run(yaml, seed, body)).collect();
    for (seed, first) in (1..=SEEDS / 10).zip(&all) {
        assert_eq!(run(yaml, seed, body), *first, "seed {seed} again");
    }
    all
}

/// A card that DPDK drives and a port of the kernel's, 10.0.0.2, on one cable.
fn card_and_port(link: &str) -> String {
    format!(
        "{{ host: {{ devices: [ {{ nic: {{ name: wire0, driver: mlx5_pci, pci: \"0000:01:00.0\" }} }}, \
           {{ nic: {{ ports: [ {{ name: eth1, address: 10.0.0.2/24 }} ] }} }} ] }}, \
           links: [ {{ cable: [wire0, eth1]{link} }} ], libraries: {{ {DPDK} }} }}"
    )
}

/// Sends a UDP datagram's frame back to its sender: its addresses and ports change places, which
/// changes no checksum.
fn turned(mut frame: Vec<u8>) -> Vec<u8> {
    for (a, b, len) in [(0, 6, 6), (26, 30, 4), (34, 36, 2)] {
        let (head, tail) = frame.split_at_mut(b);
        head[a..a + len].swap_with_slice(&mut tail[..len]);
    }
    frame
}

/// A socket sends ten quotes, a DPDK program turns round those it reads, and the socket answers
/// which came back.
fn echoed(w: &SimWorld) -> Vec<u8> {
    let program = Alone::new(w, "0000:01:00.0");
    let socket = w.net().udp_bind("10.0.0.2:7000".parse().expect("an address"), &[]).expect("bound");
    let far = "10.0.0.1:9000".parse().expect("an address");
    for n in 0..10 {
        assert_eq!(w.net().send_to(&socket, &[n; 80], far).expect("sent"), Some(80));
    }
    while let Some(frame) = program.end.next(Duration::from_millis(1)) {
        assert_eq!(frame.len(), 14 + 20 + 8 + 80);
        assert!(frame[42..].iter().all(|b| *b == frame[42]), "a datagram's bytes");
        let packet = program.end.packet(&turned(frame));
        assert_eq!(program.end.hand_over(packet), 1);
    }
    let mut came = Vec::new();
    let mut buf = [0; 100];
    let until = w.clock().now() + Duration::from_millis(1);
    while w.clock().now() < until {
        match w.net().recv_from(&socket, &mut buf).expect("received") {
            Some((80, from)) => {
                assert_eq!(from, NetAddr::Ip(far));
                came.push(buf[0]);
            }
            Some((n, _)) => panic!("{n} bytes"),
            None => w.clock().sleep_by(w.clock().now() + Duration::from_micros(10)),
        }
    }
    came
}

#[test]
fn a_socket_s_datagrams_are_read_by_dpdk_and_come_back() {
    for came in every_seed(&card_and_port(""), echoed) {
        assert_eq!(came, (0..10).collect::<Vec<u8>>());
    }
}

#[test]
fn datagrams_and_frames_are_lost_by_the_link_they_share() {
    let all = every_seed(&card_and_port(", loss: 10%"), echoed);
    let came: usize = all.iter().map(Vec::len).sum();
    let part = came * 100 / (all.len() * 10);
    assert!((76..86).contains(&part), "{part}% came back, of 81% expected");
}

#[test]
fn a_socket_and_dpdk_exchange_frames_with_no_scheduler() {
    let w = world_on(SimClock::machine(), &card_and_port(", latency: 20us"), "links-free");
    assert_eq!(echoed(&w), (0..10).collect::<Vec<u8>>());
}

/// A port that the kernel and DPDK share is DPDK's while the program runs it, and the kernel's
/// before and after.
#[test]
fn a_shared_port_is_the_kernel_s_while_dpdk_does_not_run_it() {
    let yaml = format!(
        "{{ host: {{ own_addresses: over_links, devices: [ \
           {{ nic: {{ name: wire0, driver: mlx5_pci, pci: \"0000:01:00.0\", address: \"58:a2:e1:00:00:01\", \
              ports: [ {{ name: eth0, address: 10.0.0.1/24, mac: \"58:a2:e1:00:00:01\" }} ] }} }}, \
           {{ nic: {{ ports: [ {{ name: eth1, address: 10.0.0.2/24 }} ] }} }} ] }}, \
           links: [ {{ cable: [eth0, eth1] }} ], libraries: {{ {DPDK} }} }}"
    );
    run(&yaml, 1, |w| {
        let bound = |at: &str| w.net().udp_bind(at.parse().expect("an address"), &[]).expect("bound");
        let (here, there) = (bound("10.0.0.1:7000"), bound("10.0.0.2:7000"));
        let reaches = || {
            w.net().send_to(&there, b"SPX", "10.0.0.1:7000".parse().expect("an address")).expect("sent");
            w.clock().sleep_by(w.clock().now() + Duration::from_micros(100));
            w.net().recv(&here, &mut [0; 8]).expect("looked").is_some()
        };
        assert!(reaches());
        let program = Alone::new(w, "0000:01:00.0");
        assert!(!reaches());
        let frame = program.end.next(Duration::from_millis(1)).expect("the frame went to the program");
        assert_eq!(frame[42..45], *b"SPX");
        drop(program);
        assert!(reaches());
    });
}

/// A cable pulled out is a link down at the port DPDK runs, until it is back in.
#[test]
fn a_pulled_cable_takes_dpdk_s_link_down() {
    run(&card_and_port(""), 1, |w| {
        let program = Alone::new(w, "0000:01:00.0");
        assert!(program.end.is_up());
        w.links().set_carrier("wire0", false).expect("an end");
        assert!(!program.end.is_up());
        program.end.sends([1], 60);
        w.links().set_carrier("wire0", true).expect("an end");
        assert!(program.end.is_up());
    });
}
