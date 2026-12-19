//! Cards of two machines in one run: what one machine's library sends, the other's card or kernel
//! takes.
//!
//! ```text
//!   machine a                                  machine b
//!   program writer                             program memory
//!     its thread ─ ibv_post_send ─▶ rdma0 ════ rdma0 ─▶ its memory        each `rdma0` is its own
//! ```

mod all_at_once;
mod host;
mod power;
mod stale;

use std::{
    iter,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use cleantest_contract::{
    __private::test_id,
    ChildOutcome, SimWorld,
    scheduled::{RunEnded, RunSettings},
    several::{ClusterDecl, MachineDecl, SimCluster},
};
use cleantest_sim::__private::run_one;
use devlib_ibverbs::{ConnectSpec, abi::ibv_wc_status};
use worldports::{Interest, NetAddr, prelude::*};

use crate::{
    dpdk::program::Alone,
    ibverbs::program::{Side, Verbs},
    support::LONG,
};

const SEEDS: u64 = 20;
const DPDK: &str = "librte_eal.so.26: {}, librte_mempool.so.26: {}, librte_mbuf.so.26: {}, librte_ethdev.so.26: {}";
const RDMA: &str = "{ host: { devices: [ { nic: { name: rdma0, driver: mlx5_core } } ] }, libraries: { libibverbs.so.1: {} } }";

/// Runs `body` over machines `a` and `b`, which one cable joins, under `seed`.
#[track_caller]
fn run(seed: u64, worlds: [&str; 2], body: impl FnOnce(&SimCluster) + Send + 'static) {
    run_on("[ { cable: [a, b], latency: [1us, 4us] } ]", seed, worlds, body);
}

/// [`run`], the machines joined by `links`.
#[track_caller]
fn run_on(links: &str, seed: u64, worlds: [&str; 2], body: impl FnOnce(&SimCluster) + Send + 'static) {
    let machine = |(name, world): (&str, &str)| MachineDecl {
        world: serde_yaml_ng::from_str(world).expect("a world block"),
        ..MachineDecl::named(name)
    };
    let decl = ClusterDecl {
        machines: iter::zip(["a", "b"], worlds).map(machine).collect(),
        links: serde_yaml_ng::from_str(links).expect("links"),
        ..ClusterDecl::default()
    };
    let machines = Arc::new(SimCluster::build(decl, &test_id(thread::current().name().unwrap_or("several-cards"), None)).expect("the machines"));
    let driven = Arc::clone(&machines);
    let ran = run_one(&RunSettings::seeded(seed), machines.names(), move || {
        driven.attach();
        body(&driven);
    });
    assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    assert_eq!(machines.end(false), [], "seed {seed}");
}

/// What the programs tell each other beside the cards.
struct Told<T>(Arc<Mutex<Option<T>>>);

impl<T> Clone for Told<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> Told<T> {
    fn new() -> Self {
        Self(Arc::default())
    }
    fn say(&self, what: T) {
        *self.0.lock().expect("whole") = Some(what);
    }
    fn hear(&self, w: &SimWorld) -> T {
        loop {
            if let Some(told) = self.0.lock().expect("whole").take() {
                return told;
            }
            w.clock().sleep_by(w.clock().now() + Duration::from_micros(10));
        }
    }
}

/// A program's main thread.
type Body = Box<dyn FnOnce(SimWorld) + Send>;

/// A program whose work is done on a thread that its own thread starts.
fn on_a_thread(work: impl FnOnce(&SimWorld) + Send + 'static) -> Body {
    Box::new(move |w: SimWorld| {
        let its = w.clone();
        let mut thread = w.threads().spawn("worker", move || work(&its)).expect("a thread");
        w.threads().join_by(&mut thread, w.clock().now() + LONG).expect("a join").expect("in time").expect("no panic");
    })
}

fn exits(machines: &SimCluster, programs: Vec<(&str, Body)>) {
    let started: Vec<_> = programs.into_iter().map(|(m, body)| machines.start(m, "program", body)).collect();
    for program in started {
        let how = program.wait();
        assert!(matches!(how, ChildOutcome::Exited(_)), "{program:?}: {how:?}");
    }
}

/// A side's pair, the card it is at, and its memory.
type Peer = ((u32, [u8; 16]), (u64, u32));

fn peer(side: &Side) -> Peer {
    ((side.qp.qp_num(), side.gid()), (side.mr.iova(), side.mr.rkey()))
}

#[test]
fn a_write_lands_in_the_memory_of_another_machine() {
    for seed in 1..=SEEDS {
        run(seed, [RDMA; 2], |machines| {
            let (a_is, b_is, written) = (Told::new(), Told::new(), Told::new());
            let (a_told, b_told, done) = (a_is.clone(), b_is.clone(), written.clone());
            let writer = on_a_thread(move |w| {
                let verbs = Verbs::resolve(w).expect("the library binds");
                let side = Side::open(&verbs, "rdma0");
                a_is.say(peer(&side));
                let (pair, (at, key)): Peer = b_is.hear(w);
                side.connect_to(&verbs, pair, &ConnectSpec::default()).expect("connected");
                side.set(0, 6_000);
                assert_eq!(side.write(1, (at, key), true), 0);
                assert_eq!(side.completion(LONG), Some((1, ibv_wc_status::SUCCESS)));
                written.say(());
            });
            let memory = on_a_thread(move |w| {
                let verbs = Verbs::resolve(w).expect("the library binds");
                let side = Side::open(&verbs, "rdma0");
                // Ready before the writer learns of it.
                side.connect_to(&verbs, a_told.hear(w).0, &ConnectSpec::default()).expect("connected");
                b_told.say(peer(&side));
                done.hear(w);
                assert_eq!(side.word(0), 6_000);
            });
            exits(machines, vec![("a", writer), ("b", memory)]);
        });
    }
}

/// A cable has two ends: pulled at one machine, the port of each goes down, and comes back.
#[test]
fn a_cable_pulled_at_one_machine_takes_both_ports_down() {
    run(1, [RDMA; 2], |machines| {
        let states = |said: &str| {
            for name in ["a", "b"] {
                let w = machines.machine(name).world();
                let state = w.fs().read_to_string("/sys/class/infiniband/rdma0/ports/1/state").expect("the state");
                assert!(state.contains(said), "{name}: {state}");
            }
        };
        states("ACTIVE");
        machines.links().set_carrier("a.rdma0", false).expect("an end");
        states("DOWN");
        machines.links().set_carrier("a.rdma0", true).expect("an end");
        states("ACTIVE");
    });
}

/// A socket's datagram comes to a program that drives its card itself, whose frame the kernel of
/// the other machine then reads.
#[test]
fn a_frame_of_dpdk_s_is_read_by_the_kernel_of_another_machine() {
    let card = format!("{{ host: {{ devices: [ {{ nic: {{ name: wire0, driver: mlx5_pci, pci: \"0000:01:00.0\" }} }} ] }}, libraries: {{ {DPDK} }} }}");
    for seed in 1..=SEEDS {
        run(seed, ["{}", &card], |machines| {
            let (ready, is_ready) = (Told::new(), Told::new());
            let told = [ready.clone(), is_ready.clone()];
            let turns: Body = Box::new(move |w: SimWorld| {
                let program = Alone::new(&w, "0000:01:00.0");
                ready.say(());
                let mut frame = program.end.next(LONG).expect("a frame");
                // Its addresses and ports change places, which changes no checksum.
                for (one, other, len) in [(0, 6, 6), (26, 30, 4), (34, 36, 2)] {
                    let (head, tail) = frame.split_at_mut(other);
                    head[one..one + len].swap_with_slice(&mut tail[..len]);
                }
                assert_eq!(program.end.hand_over(program.end.packet(&frame)), 1);
                is_ready.hear(&w);
            });
            let asks: Body = Box::new(move |w: SimWorld| {
                let [ready, done] = told;
                let far = "10.0.0.2:9000".parse().expect("an address");
                let socket = w.net().udp_bind("10.0.0.1:7000".parse().expect("an address"), &[]).expect("bound");
                ready.hear(&w);
                w.net().send_to(&socket, b"SPX 6000", far).expect("sent");
                w.net().poll_by(&socket, Interest::READABLE, w.clock().now() + LONG).expect("waited");
                let mut buf = [0; 16];
                assert_eq!(w.net().recv_from(&socket, &mut buf).expect("received"), Some((8, NetAddr::Ip(far))));
                assert_eq!(buf[..8], *b"SPX 6000");
                done.say(());
            });
            exits(machines, vec![("b", turns), ("a", asks)]);
        });
    }
}
