//! One port of a card, used by three at once between two addresses of one machine: an RDMA pair, a
//! UDP socket of the program's, and a QUIC connection, on a link that loses some of each.

pub mod quic;

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use cleantest_contract::{
    SimClock, SimWorld,
    fabric::Traffic,
    scheduled::{RunEnded, RunSettings},
};
use devlib_ibverbs::{ConnectSpec, abi::ibv_wc_status};
use worldports::{Timestamp, prelude::*};

use self::quic::Peer;
use crate::{ibverbs::program::Program, support::world_on};

const SEEDS: u64 = 200;
/// Longer than any of the three takes to make good what is lost.
const LONG: Duration = Duration::from_secs(20);
const WRITES: u64 = 12;
const QUOTES: u32 = 12;

/// Two cards on one cable, each with the kernel's address and the RDMA card's on its one port, and
/// what goes from one address to the other takes the cable.
fn machine(clock: SimClock, loss: u32, name: &str) -> SimWorld {
    let yaml = format!(
        "{{ host: {{ own_addresses: over_links, devices: [ \
             {{ nic: {{ name: rdma0, driver: mlx5_core, address: 10.0.0.1, ports: [ {{ name: eth0, address: 10.0.0.1/24 }} ] }} }}, \
             {{ nic: {{ name: rdma1, driver: mlx5_core, address: 10.0.0.2, ports: [ {{ name: eth1, address: 10.0.0.2/24 }} ] }} }} ] }}, \
           links: [ {{ cable: [eth0, eth1], latency: [2us, 20us], bandwidth: 10Gb/s, loss: {loss}% }} ], \
           libraries: {{ libibverbs.so.1: {{}} }} }}"
    );
    world_on(clock, &yaml, name)
}

fn at(host: u8, port: u16) -> SocketAddr {
    SocketAddr::from(([10, 0, 0, host], port))
}

/// Words written to the peer's memory, and their completions.
fn rdma(w: &SimWorld) {
    let spec = ConnectSpec {
        timeout: 8,
        retry_cnt: 7,
        ..ConnectSpec::default()
    };
    let p = Program::new(w, &spec);
    for n in 0..WRITES {
        p.a.set(0, 1000 + n);
        assert_eq!(p.a.write(n, p.there(n * 8), true), 0);
        assert_eq!(p.a.completion(LONG), Some((n, ibv_wc_status::SUCCESS)));
    }
    assert!((0..WRITES).all(|n| p.b.word(usize::try_from(n).expect("few")) == 1000 + n), "the words written");
}

/// A quote goes out until it is answered: how often that took more than one try.
fn datagrams(w: &SimWorld) -> u32 {
    let bound = |host| w.net().udp_bind(at(host, 9000), &[]).expect("a socket");
    let (tx, rx) = (bound(1), bound(2));
    let wait = Duration::from_micros(200);
    let (mut again, mut buf) = (0, [0; 8]);
    for quote in 0..QUOTES {
        let mut tries = 0;
        'asked: loop {
            tries += 1;
            assert!(tries < 100, "quote {quote} is never answered");
            w.net().send_to(&tx, &quote.to_le_bytes(), at(2, 9000)).expect("sent");
            let until = w.clock().now() + wait;
            while w.clock().now() < until {
                w.clock().sleep_by(w.clock().now() + Duration::from_micros(5));
                while let Some((n, _)) = w.net().recv_from(&rx, &mut buf).expect("a read") {
                    w.net().send_to(&rx, &buf[..n], at(1, 9000)).expect("sent");
                }
                while let Some(n) = w.net().recv(&tx, &mut buf).expect("a read") {
                    if buf[..n] == quote.to_le_bytes() {
                        break 'asked;
                    }
                }
            }
        }
        again += tries - 1;
    }
    again
}

/// A book of quotes sent over QUIC and read back.
fn quic_client(w: &SimWorld, seed: u64) {
    let book: Vec<u8> = (0..24_000_u32).map(|n| n.to_le_bytes()[usize::from(n % 3 == 0)]).collect();
    let mut client = Peer::client(w, (at(1, 4433), at(2, 4433)), seed + 1);
    client.ask(&book, w.clock().now() + LONG);
    assert_eq!(client.lost, None);
    assert!(client.is_whole && client.got == book, "{} bytes of {}", client.got.len(), book.len());
}

/// What a run came to: when it ended, the datagrams sent again, and what each end of the link saw.
type Ran = (Timestamp, u32, [Traffic; 2]);

fn all_three(w: &SimWorld, seed: u64) -> Ran {
    let each = [(); 3].map(|()| w.clone());
    let again = Arc::new(Mutex::new(0));
    let put = Arc::clone(&again);
    let mut server = Peer::server(w, at(2, 4433), seed + 2);
    let [w1, w2, w3] = each;
    let spawn = |name, run: Box<dyn FnOnce() + Send>| w.threads().spawn(name, run).expect("a thread");
    let mut others = [
        spawn("datagrams", Box::new(move || *put.lock().expect("whole") = datagrams(&w1))),
        spawn("quic-server", Box::new(move || server.serve(w2.clock().now() + LONG))),
        spawn("quic-client", Box::new(move || quic_client(&w3, seed))),
    ];
    // Here, and not on a thread that this one joins: one that waits by name for another that polls
    // holds the clock back.
    rdma(w);
    for t in &mut others {
        w.threads().join_by(t, w.clock().now() + LONG).expect("a join").expect("in time").expect("no panic");
    }
    let again = *again.lock().expect("whole");
    (w.clock().now(), again, ["eth0", "eth1"].map(|end| w.links().traffic(end).expect("an end")))
}

fn run(loss: u32, seed: u64) -> Ran {
    let out = Arc::new(Mutex::new(None));
    let put = Arc::clone(&out);
    let ran = machine(SimClock::at_zero(), loss, "one-port").run_scheduled(&RunSettings::seeded(seed), move |w| *put.lock().expect("whole") = Some(all_three(&w, seed << 8)));
    assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    out.lock().expect("whole").take().expect("an answer")
}

#[test]
fn they_share_it_with_no_scheduler() {
    let (_, _, ends) = all_three(&machine(SimClock::machine(), 2, "one-port-free"), 1);
    assert!(ends.iter().all(|t| t.sent > 0 && t.arrived > 0), "{ends:?}");
}

/// Two hundred handshakes, and as many waits for what was lost.
mod slow {
    use std::thread;

    use super::{Ran, SEEDS, run};

    #[test]
    fn rdma_datagrams_and_quic_share_a_port_under_loss_and_replay() {
        let part = |from: u64| -> Vec<Ran> {
            let of = |seed| {
                let first = run(2, seed);
                if seed % 10 == 0 {
                    assert_eq!(run(2, seed), first, "seed {seed} again");
                }
                first
            };
            (1..=SEEDS).skip(usize::try_from(from).expect("few")).step_by(8).map(of).collect()
        };
        let all: Vec<Ran> = thread::scope(|all| {
            let part = &part;
            let parts: Vec<_> = (0..8).map(|from| all.spawn(move || part(from))).collect();
            parts.into_iter().flat_map(|p| p.join().expect("every seed holds")).collect()
        });
        let lost: u64 = all.iter().flat_map(|(_, _, ends)| ends).map(|t| t.lost).sum();
        let sent: u64 = all.iter().flat_map(|(_, _, ends)| ends).map(|t| t.sent).sum();
        assert!((sent / 100..sent * 3 / 100).contains(&lost), "{lost} of {sent} lost");
        assert!(all.iter().any(|(_, again, _)| *again > 0), "no datagram was lost");
    }
}
