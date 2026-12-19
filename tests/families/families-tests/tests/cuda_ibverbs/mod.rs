//! A GPU's memory under two network cards: the simulated ones, and real ones under `test_hw`.

pub mod bench;
mod cases;
#[cfg(feature = "test_hw")]
mod real;

use std::sync::atomic::{AtomicU32, Ordering};

use cases::{After, Landed, Way};
use cleantest_contract::SimWorld;
use cleantest_sim_ibverbs::conformance::Port;

use crate::support::{each_seed, world_from};

/// Two cards and a GPU whose entry has `rule` beside its name.
fn world(rule: &str, name: &str) -> SimWorld {
    let yaml = format!(
        "{{ host: {{ devices: [ {{ gpu: {{ name: gpu0, driver: nvidia{rule} }} }}, \
           {{ nic: {{ name: rdma0, driver: mlx5_core, address: 192.168.7.1 }} }}, \
           {{ nic: {{ name: rdma1, driver: mlx5_core, address: 192.168.7.2 }} }} ] }}, \
           links: [ {{ cable: [rdma0, rdma1], latency: [1us, 4us] }} ], libraries: {{ libcuda.so.1: {{}}, libibverbs.so.1: {{}} }} }}"
    );
    world_from(&yaml, name)
}

fn ports() -> [Port; 2] {
    ["rdma0", "rdma1"].map(|device| Port { device: device.into(), gid: 3 })
}

#[test]
fn a_gpu_s_memory_goes_from_card_to_card() {
    each_seed(
        500,
        || world("", "cuda-ibverbs"),
        |w, _| {
            assert!(cases::is_offered(w), "the simulated GPU exports its memory");
            let [a, b] = ports();
            cases::all(w, (&a, &b));
        },
    );
}

/// The fault the flush is there for: without it the GPU's work finds what was there before.
#[test]
fn without_the_flush_the_gpu_finds_old_bytes() {
    static STALE: AtomicU32 = AtomicU32::new(0);
    each_seed(
        500,
        || world("", "cuda-ibverbs-no-flush"),
        |w, seed| {
            let [a, b] = ports();
            let way = if seed % 2 == 0 { Way::Write } else { Way::Read };
            let Landed { sent, found } = cases::moved(w, (&a, &b), way, After::Nothing);
            STALE.fetch_add(u32::from(sent != found), Ordering::Relaxed);
        },
    );
    let stale = STALE.load(Ordering::Relaxed);
    assert!(stale > 0, "no seed shows that the flush was left out");
}

/// On a card that orders the writes itself, which the world may say, nothing is lost without it.
#[test]
fn a_card_that_orders_the_writes_needs_no_flush() {
    each_seed(
        8,
        || world(", card_writes: { visible_to_kernels: at_completion }", "cuda-ibverbs-ordered"),
        |w, _| {
            let [a, b] = ports();
            let Landed { sent, found } = cases::moved(w, (&a, &b), Way::Write, After::Nothing);
            assert!(sent == found, "the bytes are there at the completion");
        },
    );
}
