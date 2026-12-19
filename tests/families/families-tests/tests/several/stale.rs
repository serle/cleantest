//! A key or a pair's number used where it was not given: one from before the peer's machine lost
//! its power, or another card's. The card has it of nobody, so the request fails.

use cleantest_contract::several::{PowerOff, SimCluster};
use devlib_ibverbs::{ConnectSpec, abi::ibv_wc_status};

use super::{Peer, RDMA, SEEDS, peer, power::aimed_at, run, run_on};
use crate::{ibverbs::program::Side, support::LONG};

/// A peer that answers nothing is given up soon.
fn quick() -> ConnectSpec {
    ConnectSpec {
        timeout: 8,
        retry_cnt: 1,
        ..ConnectSpec::default()
    }
}

/// How a write from `side` to `there` ends.
fn written(side: &Side, there: (u64, u32)) -> ibv_wc_status {
    assert_eq!(side.write(1, there, true), 0);
    side.completion(LONG).expect("an end").1
}

/// `a`'s pair joined to one of a new program's on `b`, once `b` has been through another life: with
/// what it was told in the life before.
fn after_a_crash(machines: &SimCluster, aim: impl Fn(Peer, Peer) -> Peer) -> (Side, Peer) {
    let (first, before) = aimed_at(machines, "rdma0", &quick(), |now| now.0);
    assert_eq!(written(&first, before.1), ibv_wc_status::SUCCESS);
    machines.power_off("b", PowerOff::default());
    machines.boot("b");
    let (side, now) = aimed_at(machines, "rdma0", &quick(), |now| aim(before, now).0);
    let aimed = aim(before, now);
    (side, aimed)
}

#[test]
fn a_key_from_before_a_crash_reaches_nothing() {
    for seed in 1..=SEEDS {
        run(seed, [RDMA; 2], move |machines| {
            // The program asked anew where the memory is, and kept the key.
            let (side, (_, there)) = after_a_crash(machines, |(_, (_, key)), (pair, (at, _))| (pair, (at, key)));
            assert_eq!(written(&side, there), ibv_wc_status::REM_ACCESS_ERR, "seed {seed}: key {:#x}", there.1);
            machines.power_off("b", PowerOff::default());
        });
    }
}

#[test]
fn a_pair_number_from_before_a_crash_is_nobody_s() {
    for seed in 1..=SEEDS {
        run(seed, [RDMA; 2], move |machines| {
            let (side, (pair, there)) = after_a_crash(machines, |(pair, _), (_, there)| (pair, there));
            assert_eq!(written(&side, there), ibv_wc_status::RETRY_EXC_ERR, "seed {seed}: pair {:#x}", pair.0);
            machines.power_off("b", PowerOff::default());
        });
    }
}

/// The key of the writer's own memory, and that of the memory registered with the other card of the
/// target's machine.
#[test]
fn a_neighbour_s_key_reaches_nothing() {
    let nic = |name: &str| format!("{{ nic: {{ name: {name}, driver: mlx5_core }} }}");
    let two = format!("{{ host: {{ devices: [ {}, {} ] }}, libraries: {{ libibverbs.so.1: {{}} }} }}", nic("rdma0"), nic("rdma1"));
    let links = "[ { cable: [a.rdma0, b.rdma0] }, { cable: [a.rdma1, b.rdma1] } ]";
    for (seed, own) in (1..=SEEDS).flat_map(|seed| [(seed, true), (seed, false)]) {
        run_on(links, seed, [&two, &two], move |machines| {
            let (_other, (_, (_, others))) = aimed_at(machines, "rdma1", &quick(), |now| now.0);
            let (side, (_, (at, right))) = aimed_at(machines, "rdma0", &quick(), |now| now.0);
            let wrong = if own { peer(&side).1.1 } else { others };
            assert_eq!(written(&side, (at, wrong)), ibv_wc_status::REM_ACCESS_ERR, "seed {seed}: key {wrong:#x} for {right:#x}");
            machines.power_off("b", PowerOff::default());
        });
    }
}
