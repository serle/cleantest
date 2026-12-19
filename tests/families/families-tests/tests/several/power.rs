//! What the loss of a machine's power is to a card: to the one at the far end, and to its own after
//! the boot.

use std::time::Duration;

use cleantest_contract::{
    ChildOutcome,
    several::{PowerOff, SimCluster},
};
use devlib_ibverbs::{ConnectSpec, abi::ibv_wc_status};
use worldports::{Timestamp, prelude::*};

use super::{Body, Peer, RDMA, SEEDS, Told, peer, run, run_on};
use crate::{
    ibverbs::program::{SOON, Side, Verbs},
    support::LONG,
};

/// A program whose pair at `card` takes what the pair it is told of writes, for as long as it lives.
fn memory(card: &'static str, hears: Told<Peer>, says: Told<Peer>) -> Body {
    Box::new(move |w| {
        let verbs = Verbs::resolve(&w).expect("the library binds");
        let side = Side::open(&verbs, card);
        side.connect_to(&verbs, hears.hear(&w).0, &ConnectSpec::default()).expect("connected");
        says.say(peer(&side));
        w.threads().park_by(Timestamp::MAX);
    })
}

/// A pair at `card` of `a`, on the test's own thread, joined to one of a new program on `b`.
fn aimed(machines: &SimCluster, card: &'static str, spec: &ConnectSpec) -> (Side, Peer) {
    aimed_at(machines, card, spec, |far| far.0)
}

/// [`aimed`], at the pair that `aim` makes of what the program said.
pub(super) fn aimed_at(machines: &SimCluster, card: &'static str, spec: &ConnectSpec, aim: impl FnOnce(Peer) -> (u32, [u8; 16])) -> (Side, Peer) {
    let w = machines.machine("a").world();
    let verbs = Verbs::resolve(w).expect("the library binds");
    let side = Side::open(&verbs, card);
    let (to_b, from_b) = (Told::new(), Told::new());
    let _runs_on = machines.start("b", card, memory(card, to_b.clone(), from_b.clone()));
    to_b.say(peer(&side));
    let far = from_b.hear(w);
    side.connect_to(&verbs, aim(far), spec).expect("connected");
    (side, far)
}

/// An RDMA write that its target's machine dies under fails by its retries, and so does one from a
/// new pair aimed at the dead machine, whose address nobody has taken back. After the boot another
/// life answers there.
#[test]
fn a_write_to_a_dead_machine_fails_by_its_retries() {
    let quick = ConnectSpec {
        timeout: 8,
        retry_cnt: 1,
        ..ConnectSpec::default()
    };
    for seed in 1..=SEEDS / 4 {
        run(seed, [RDMA; 2], move |machines| {
            let (side, (pair, there)) = aimed(machines, "rdma0", &quick);
            assert_eq!(side.write(1, there, true), 0);
            assert_eq!(side.completion(LONG), Some((1, ibv_wc_status::SUCCESS)));
            assert_eq!(side.write(2, there, true), 0);
            machines.power_off("b", PowerOff::default());
            assert_eq!(side.completion(LONG), Some((2, ibv_wc_status::RETRY_EXC_ERR)));
            let verbs = Verbs::resolve(machines.machine("a").world()).expect("the library binds");
            let second = Side::open(&verbs, "rdma0");
            second.connect_to(&verbs, pair, &quick).expect("nobody says that the machine is gone");
            assert_eq!(second.write(3, there, true), 0);
            assert_eq!(second.completion(LONG), Some((3, ibv_wc_status::RETRY_EXC_ERR)));
            machines.boot("b");
            let (third, (_, there)) = aimed(machines, "rdma0", &quick);
            assert_eq!(third.write(4, there, true), 0);
            assert_eq!(third.completion(LONG), Some((4, ibv_wc_status::SUCCESS)));
            machines.power_off("b", PowerOff::default());
        });
    }
}

/// After a boot each card is where it was: what comes to the second one reaches it, and a fault on
/// its second completion, whose first was in the life before, strikes.
#[test]
fn a_boot_puts_each_card_back_where_it_was() {
    let two = |faults: &str| {
        let nic = |name: &str| format!("{{ nic: {{ name: {name}, driver: mlx5_core }} }}");
        format!(
            "{{ host: {{ devices: [ {}, {} ] }}, libraries: {{ libibverbs.so.1: {{}} }}, faults: {faults} }}",
            nic("rdma0"),
            nic("rdma1")
        )
    };
    let links = "[ { cable: [a.rdma0, b.rdma0] }, { cable: [a.rdma1, b.rdma1] } ]";
    let worlds = [two("{}"), two("{ rdma1.wc: { nth: 2, ends: REM_OP_ERR } }")];
    run_on(links, 1, [&worlds[0], &worlds[1]], |machines| {
        // A write from one pair of the card to another, which the card turns round.
        let own = |expected: ibv_wc_status| {
            let body: Body = Box::new(move |w| {
                let verbs = Verbs::resolve(&w).expect("the library binds");
                let (one, other) = (Side::open(&verbs, "rdma1"), Side::open(&verbs, "rdma1"));
                one.connect(&verbs, &other, &ConnectSpec::default()).expect("connected");
                other.connect(&verbs, &one, &ConnectSpec::default()).expect("connected");
                assert_eq!(one.write(1, peer(&other).1, true), 0);
                assert_eq!(one.completion(SOON), Some((1, expected)));
            });
            let ended = machines.start("b", "own", body).wait();
            assert!(matches!(ended, ChildOutcome::Exited(_)), "{ended:?}");
        };
        let wait = |d: Duration| {
            let clock = machines.machine("a").world().clock();
            clock.sleep_by(clock.now() + d);
        };
        // Late in its life, so that an instant the card kept would lie far ahead in the next one.
        wait(Duration::from_secs(1));
        own(ibv_wc_status::SUCCESS);
        machines.power_off("b", PowerOff::default());
        wait(Duration::from_micros(10));
        machines.boot("b");
        own(ibv_wc_status::REM_OP_ERR);
        let (side, (_, there)) = aimed(machines, "rdma1", &ConnectSpec::default());
        assert_eq!(side.write(2, there, true), 0);
        assert_eq!(side.completion(LONG), Some((2, ibv_wc_status::SUCCESS)));
        machines.power_off("b", PowerOff::default());
    });
}

/// The far card sees nothing of a machine's end unless the power-off says that it does; and a cable
/// pulled while the machine was down is out after its boot.
#[test]
fn a_far_card_loses_its_carrier_only_when_it_is_said_to() {
    run(1, [RDMA; 2], |machines| {
        let state = |name: &str, said: &str| {
            let state = machines.machine(name).world().fs().read_to_string("/sys/class/infiniband/rdma0/ports/1/state").expect("the state");
            assert!(state.contains(said), "{name}: {state}");
        };
        machines.power_off("b", PowerOff::default());
        state("a", "ACTIVE");
        machines.boot("b");
        machines.power_off("b", PowerOff { carrier_lost: true });
        state("a", "DOWN");
        machines.boot("b");
        state("a", "ACTIVE");
        state("b", "ACTIVE");
        machines.power_off("b", PowerOff::default());
        machines.links().set_carrier("a.rdma0", false).expect("an end");
        machines.boot("b");
        state("b", "DOWN");
    });
}
