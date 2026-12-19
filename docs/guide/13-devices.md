# Devices

A program that drives a GPU or an RDMA card calls a C library, and the library drives the card. Most
machines have neither. This page gives a test both: a simulated card, and a simulated copy of its
library.

<!-- diagram -->
```text
   your program
        │   binds libnvidia-ml.so.1 through w.loader(), calls its functions
        ▼
   ┌─────────────────────────────┐        ┌─────────────────────────────────────┐
   │ in production               │        │ in a test                           │
   │   the real C library        │        │   fakes: Rust functions with the    │
   │        │                    │        │   library's names and C types       │
   │        ▼                    │        │        │                            │
   │   the driver, the card      │        │        ▼                            │
   └─────────────────────────────┘        │   an engine: the card's state, its  │
                                          │   memory, its time, its failures    │
                                          └─────────────────────────────────────┘
```

A *fake* answers one function of the library. An *engine* is the card behind the fakes: it keeps
state, takes time and fails as the card does.

## What there is

Each family of devices is a crate of its own. Add the one you need to `[dev-dependencies]`, from the
same repository as cleantest.

| Crate | Simulates |
|---|---|
| `cleantest-sim-ibverbs` | RDMA cards, and `libibverbs` |
| `cleantest-sim-mlx5dv` | the queues of a ConnectX card in memory, and `libmlx5` |
| `cleantest-sim-dpdk` | Ethernet cards driven from user space, and DPDK |
| `cleantest-sim-bpf` | XDP programs on a port, and `libbpf` |
| `cleantest-sim-cuda` | a GPU that runs kernels, and `libcuda` |
| `cleantest-sim-vulkan` | a GPU that copies and presents, and `libvulkan` |
| `cleantest-sim-nvml` | what NVIDIA's management library says of a GPU |
| `cleantest-sim-spdk` | NVMe drives and targets, and SPDK |
| `cleantest-sim-wayland` | a desktop's compositor |

They answer programs written on [devlib](https://github.com/serle/devlib), whose crates bind each
library through the world.

## A GPU that is not there

A processor can write straight into a GPU's memory, through a window called BAR1. The window may be
small, and others use it too. This check asks whether a table of SPX prices still fits:

<!-- file: tests/families/families-tests/tests/nvml/window.rs lines 10-17 -->
```rust
/// The functions the check calls, found in the library by name.
#[devlib::table(library = devlib_nvml::Nvml)]
struct Lib {
    nvmlInit_v2: _,
    nvmlShutdown: _,
    nvmlDeviceGetHandleByUUID: _,
    nvmlDeviceGetBAR1MemoryInfo: _,
}
```

<!-- file: tests/families/families-tests/tests/nvml/window.rs lines 19-25 -->
```rust
/// Returns whether `bytes` more of the GPU's memory fit in the window the processor sees it by.
fn fits_in_window<W: World>(world: &W, uuid: [u8; 16], bytes: u64) -> Result<bool, CallError> {
    let lib = Lib::resolve(world).expect("the machine has NVIDIA's management library");
    let session = Session::start(&lib)?;
    let window = session.device(&lib, uuid)?.bar1(&lib)?;
    Ok(bytes <= window.free)
}
```

The test declares the GPU and the library. 256 MiB of window, of which 1 MiB is taken:

<!-- file: tests/families/families-tests/tests/nvml/window.rs lines 27-39 -->
```rust
const UUID: [u8; 16] = 0x4f3a_91c2_7b60_4d5e_9a18_0c6d_2e5f_b713_u128.to_be_bytes();

const ONE_GPU: &str = "
host:
  devices:
    - gpu:
        name: gpu0
        driver: nvidia
        uuid: GPU-4f3a91c2-7b60-4d5e-9a18-0c6d2e5fb713
        bar1: 256MiB
        others_bar1: 1048576
libraries: { libnvidia-ml.so.1: {} }
";
```

<!-- file: tests/families/families-tests/tests/nvml/window.rs lines 41-43 -->
```rust
fn one_gpu(faults: &str) -> SimWorld {
    world_from(&format!("{ONE_GPU}{faults}"), "nvml-window")
}
```

This file is from cleantest's own tests, where `world_from` builds a world from the text. In your test,
put the text under `world:` and write `Scenario::from_yaml(..).world()`. Name the crate once, so that
it is linked: `use cleantest_sim_nvml as _;`.

<!-- file: tests/families/families-tests/tests/nvml/window.rs lines 46-50 -->
```rust
fn a_table_fits_only_beside_what_others_have_mapped() {
    let w = one_gpu("");
    assert!(fits_in_window(&w, UUID, 255 << 20).expect("the GPU answers"));
    assert!(!fits_in_window(&w, UUID, 256 << 20).expect("the GPU answers"));
}
```

A program that took the size of the window for what is free would pass on a quiet machine and fail
here.

## A card that fails

Each card has points of its own ([Faults](09-faults.md)), named by the card: `gpu0.nvml`, `rdma0.wc`. Here the GPU
falls off the bus at the second question:

<!-- file: tests/families/families-tests/tests/nvml/window.rs lines 53-57 -->
```rust
fn a_lost_gpu_is_an_error_and_not_a_no() {
    let w = one_gpu("faults: { gpu0.nvml: { nth: 2, lost: true } }");
    let lost = fits_in_window(&w, UUID, 1 << 20).expect_err("the GPU is lost at the second call");
    assert_eq!(lost.to_string(), "nvml.nvmlDeviceGetBAR1MemoryInfo answered NVML_ERROR_GPU_IS_LOST");
}
```

Each crate's documentation lists its card's points and keys. What the cards do was measured on real
ones, and each crate has *conformance cases*: tests that the real card and the simulated one both
pass.

## A library that is missing, old or broken

`world.libraries` names each library by its file:

| Written | The program finds |
|---|---|
| nothing | no such library |
| `libcuda.so.1: absent` | no such library, said on purpose |
| `libcuda.so.1: {}` | the simulated one |
| `libcuda.so.1: { missing: [cuMemCreate] }` | one that lacks that function |
| `libnccl.so.2: { fails: "..." }` | one that the loader cannot load, with that message |
| `libsqlite3.so.0: { backend: real }` | the machine's own library, called for real |

A real library keeps time by the real clock, so a sweep over one is written
`.on_clock::<RealClock>()` before `.each_seed(..)`, and a seed that failed may not fail again.

## Cards and time

A card works beside the program. A request goes in, time passes, the answer comes. In a sweep the
seed draws each delay from the card's range, so that the program meets the answer early and late. The
bytes of a transfer land a piece at a time, and a program that reads them before it is told to finds
some of them missing.

<!-- diagram -->
```text
   the program    post ──────── polls ── polls ── polls ──► completion ──► reads the buffer
   the card            └─► travels ─► lands ░░▒▒▓▓██ ──► says so ┘
                                           ▲
                                           a read here sees part of it
```

Cards are joined with [links](12-network-links.md) as ports are. Two RDMA cards with no link between
them do not connect.

## A card of your own

A device that no crate has can be written in a page of code. This one stamps quotes. Each comes back
after a delay drawn from the card's range, or is lost if a fault says so:

<!-- file: tests/runner/fixtures/tickcard/src/card.rs -->
```rust
//! The card: one stream of quotes, one point.

use std::{collections::VecDeque, mem};

use cleantest_sim::{
    device::{Declared, Engine, FaultPoint, Outbox, PointRow, Turn, Window},
    provider::{KeysError, library_fakes},
};
use serde::{Deserialize, Deserializer, de::Error as _};

library_fakes! {
    /// The card, with no library of its own.
    name: PROVIDERS,
    cards: [TickCard],
}

/// What can happen to a quote.
#[derive(Clone, Copy, Debug)]
enum Quote {
    /// It comes back as lost.
    Lost,
}

impl FaultPoint for Quote {
    const NAME: &'static str = "quote";
    const OUTCOMES: &'static [&'static str] = &["lost"];
    fn outcome<'de, D: Deserializer<'de>>(_key: &str, value: D) -> Result<Self, D::Error> {
        if bool::deserialize(value)? { Ok(Self::Lost) } else { Err(D::Error::custom("write `lost: true`")) }
    }
}

/// The card's keys in a device entry.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    latency: Window,
}

/// A quote that came back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stamped {
    /// With its price.
    Price(u64),
    /// Lost on the way.
    Lost,
}

/// The card.
#[derive(Debug)]
pub struct TickCard {
    latency: Window,
    back: VecDeque<Stamped>,
}

impl TickCard {
    /// Posts `price`.
    pub fn post(&self, price: u64, out: &mut Outbox<'_, Self>) {
        out.in_order(("quotes", 0), self.latency, price);
    }
    /// Takes every quote that has come back.
    pub fn take(&mut self) -> VecDeque<Stamped> {
        mem::take(&mut self.back)
    }
}

impl Engine for TickCard {
    const KIND: &'static str = "nic";
    const DRIVERS: &'static [&'static str] = &["tickcard"];
    const POINTS: &'static [PointRow] = &[Quote::ROW];
    type Keys = Keys;
    type Work = u64;

    fn plug(_: &Declared, keys: Keys, _: &mut Outbox<'_, Self>) -> Result<Self, KeysError> {
        Ok(Self {
            latency: keys.latency,
            back: VecDeque::new(),
        })
    }
    fn look(&mut self, _: &Turn<'_>, _: &mut Outbox<'_, Self>) {}
    fn run(&mut self, price: u64, out: &mut Outbox<'_, Self>) {
        self.back.push_back(match out.reach::<Quote>() {
            Some(Quote::Lost) => Stamped::Lost,
            None => Stamped::Price(price),
        });
    }
}
```

- `Keys` is what a test may write in the device's entry, read with serde.
- `Quote` is a point of the card, and `Lost` what can happen there. The fault is
  `ticks0.quote: { nth: 2, lost: true }`.
- `post` hands work to the card, to be done after a time from `latency`.
- `run` is called when that time has come.

The test has two of them, and loses the second quote of one:

<!-- file: tests/runner/runner-tests/tests/world/cards.rs lines 13-23 -->
```rust
const QUOTES: &str = r"
world:
  threads: { seeds: 50 }
  host:
    devices:
      - nic: { name: ticks0, driver: tickcard, latency: [1us, 5us] }
      - nic: { name: ticks1, driver: tickcard, latency: [1us, 5us] }
  faults: { ticks0.quote: { nth: 2, lost: true } }
  fs: { files: { /etc/desk.yaml: 'strike: 4500' } }
checks: { ticks0: [5900, 0, 5910, 5915], ticks1: [5900, 5905, 5910, 5915], desk: 'strike: 4500' }
";
```

<!-- file: tests/runner/runner-tests/tests/world/cards.rs lines 25-40 -->
```rust
fn stamp_quotes(s: Scenario) {
    let w = s.world();
    for (name, card) in w.cards::<TickCard>() {
        w.on_card(card, |c, out| [5900, 5905, 5910, 5915].map(|price| c.post(price, out)));
        let mut back = Vec::new();
        while back.len() < 4 {
            w.clock().sleep_by(w.clock().now() + Duration::from_micros(1));
            back.extend(w.on_card(card, |c, _| c.take()).into_iter().map(|q| match q {
                Stamped::Price(price) => price,
                Stamped::Lost => 0,
            }));
        }
        s.check(&name, &back);
    }
    s.check("desk", &w.fs().read_to_string("/etc/desk.yaml").expect("declared"));
}
```

<!-- file: tests/runner/runner-tests/tests/world/cards.rs lines 42-45 -->
```rust
#[test]
fn every_seed_has_the_cards_and_fires_the_fault() {
    Scenario::from_yaml(QUOTES).each_seed(stamp_quotes);
}
```

## What a simulated card does not tell you

Whether the real one does the same today, with your driver and your firmware. Run the program on the
real card too, in a test that is skipped where there is none ([In CI](20-in-ci.md#skip-a-test)).

## Next

[Several machines](14-several-machines.md): programs on machines of their own, and the network between them.
