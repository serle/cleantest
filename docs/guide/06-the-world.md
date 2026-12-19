# The world

A test that lets the program read the real machine passes or fails by accident of the machine. This
page gives each test a machine of its own: what that is, how a program takes it, how a test declares
it, and what happens when the program asks for something the test did not declare.

<!-- diagram -->
```text
   Limits<W: World = Host>                       the parts of a world

   ┌───────────────────────┐   w.clock()    ───► time
   │ your type             │   w.env()      ───► environment variables
   │                       │   w.fs()       ───► files, /proc, /sys
   │   w: W  ──────────────┼─► w.threads()  ───► threads, locks, atomics
   │                       │   w.shm()      ───► shared memory
   └───────────────────────┘   w.net()      ───► sockets
                               w.os()       ───► the other system calls
        in production          w.loader()   ───► C libraries
        W = Host               w.processes()───► programs it starts
        in a test              w.signals()  ───► signals
        W = SimWorld           w.random()   ───► random bytes
```

## How a program takes its world

A type that touches anything outside itself takes one parameter for all of it, `W: World = Host`,
and keeps the value in a field. `w.fs().read_to_string(..)` stands where `std::fs::read_to_string`
would, and `w.clock().now()` where the system's time would.

`World`, its parts and `Host` are [worldports](https://github.com/serle/worldports)'s.
`Host` is the real machine. It is a type with no size, and the compiler resolves every call through
it, so a call costs what the plain one does. `SimWorld` is cleantest's.

<!-- file: tests/runner/fixtures/programs/src/limits.rs -->
```rust
//! An SPX options desk's position limits: its region from the environment, its limit per
//! strike from a file. Everything outside the type comes through its world: production writes
//! `Limits::new(cfg)` on the real machine, a test builds it in the test's world.
use std::path::PathBuf;

use cleantest_contract::{Report, sut, verb};
use serde::Deserialize;
use thiserror::Error;
use worldports::{Env, Fs, World};
use worldports_host::Host;

/// Where the limits are: `sut:` in a scenario.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsConfig {
    /// The file holding the contracts allowed per strike.
    pub file: PathBuf,
}

/// Why the limits would not load.
#[derive(Clone, Debug, PartialEq, Eq, Error, Report)]
#[non_exhaustive]
pub enum NotLoaded {
    /// `DESK_REGION` is not set.
    #[error("`DESK_REGION` is not set")]
    NoRegion,
    /// The file could not be read: its errno.
    #[error("the limits file could not be read (errno {errno})")]
    Unreadable {
        /// The OS error number.
        errno: i32,
    },
    /// The file is not UTF-8 text.
    #[error("the limits file is not UTF-8 text")]
    NotText,
    /// The file does not hold a whole number of contracts.
    #[error("the limits file holds `{text}`, not a number of contracts")]
    Unparseable {
        /// What the file holds, trimmed.
        text: String,
    },
}

/// The desk's limits, loaded at construction. Its report is `region` and `per_strike` (the
/// world is the SUT's door to the outside, not its state: the derive leaves it out).
#[derive(Debug, Report)]
pub struct Limits<W: World = Host> {
    w: W,
    region: String,
    per_strike: u32,
}

impl Limits {
    /// Loads the limits on the real machine.
    ///
    /// # Errors
    ///
    /// [`NotLoaded::NoRegion`] when `DESK_REGION` is unset; [`NotLoaded::Unreadable`] or
    /// [`NotLoaded::NotText`] when the file cannot be read; [`NotLoaded::Unparseable`] when it
    /// holds no number.
    pub fn new(cfg: LimitsConfig) -> Result<Self, NotLoaded> {
        Self::in_world(Host, cfg)
    }
}

#[sut]
impl<W: World> Limits<W> {
    /// Loads the limits in world `w`.
    ///
    /// # Errors
    ///
    /// [`NotLoaded::NoRegion`] when `DESK_REGION` is unset; [`NotLoaded::Unreadable`] or
    /// [`NotLoaded::NotText`] when the file cannot be read; [`NotLoaded::Unparseable`] when it
    /// holds no number.
    pub fn in_world(w: W, cfg: LimitsConfig) -> Result<Self, NotLoaded> {
        let region = w.env().var("DESK_REGION").ok_or(NotLoaded::NoRegion)?;
        let text = w.fs().read_to_string(&cfg.file).map_err(|e| match e.raw_os_error() {
            Some(errno) => NotLoaded::Unreadable { errno },
            None => NotLoaded::NotText,
        })?;
        let text = text.trim();
        let per_strike = text.parse().map_err(|_| NotLoaded::Unparseable { text: text.to_owned() })?;
        Ok(Self { w, region, per_strike })
    }
    /// Allows `n` more contracts per strike.
    #[verb]
    pub fn raise(&mut self, n: u32) {
        self.per_strike += n;
    }
    /// Returns `true` when an order of `qty` contracts fits.
    #[must_use]
    #[verb]
    pub fn allows(&self, qty: u32) -> bool {
        qty <= self.per_strike
    }
}
```

Two constructors are enough. `new` is for production, on the default world. `in_world` is generic,
and takes the world first. `#[sut]` finds it by that name, so a scenario can build the type in its
own world: `sut:` in the YAML becomes the second argument. A type with no configuration writes
`in_world(w: W)`.

The world is how the type reaches the outside. It is not the type's state, so the derived `Report`
leaves it out.

Keep the part that needs a world thin. Parsing, protocols and rules can live in types that are fed
bytes and times and call nothing. They need no world and no scenario. The shell around them makes the
calls, and only the shell is tested in a world.

The rule holds for a whole crate: one call to `std::fs` in a corner goes round the world, and no test
can see it or make it fail. [Time](07-time.md#keep-the-wall-clock-out) shows the lint that finds such
calls.

## In code

<!-- file: tests/runner/runner-tests/tests/guide_world_code.rs -->
```rust
//! A test builds its SUT in the scenario's world. The environment and the
//! files are the ones the scenario declares, and nothing from the machine.
use cleantest::prelude::*;
use programs::limits::{Limits, LimitsConfig};

#[test]
fn the_desk_loads_its_limits_from_its_world() {
    let s = Scenario::from_yaml(
        r#"
        world:
          env: { DESK_REGION: us-east }
          fs: { files: { /etc/desk/limits.txt: "50" } }
        "#,
    );
    let cfg = LimitsConfig { file: "/etc/desk/limits.txt".into() };
    let limits = Limits::in_world(s.world(), cfg).expect("the limits load");
    expect(&limits.allows(50)).eq(true);
    expect(&limits.allows(51)).eq(false);
}
```

`s.world()` is the test's world, made fresh for this test. A test with nothing to declare writes
`SimWorld::new()`.

## In a scenario

<!-- file: tests/runner/runner-tests/tests/guide_world_scenario.rs -->
```rust
//! A scenario builds a world SUT from `sut:` in its world; a declared fault
//! makes a read fail, and the start returns that `Err`.
use cleantest::prelude::*;
use programs::limits::Limits;

#[test]
fn the_limits_load_and_rise() {
    Limits::scenario(
        r#"
        world:
          env: { DESK_REGION: us-east }
          fs: { files: { /etc/desk/limits.txt: "50" } }
        sut: { file: /etc/desk/limits.txt }
        steps:
          - raise: 10
        expect: { region: us-east, per_strike: 60 }
        "#,
    )
    .run();
}

#[test]
fn an_unreadable_file_refuses_the_start() {
    let f = Limits::scenario(
        r#"
        world:
          env: { DESK_REGION: us-east }
          fs:
            files: { /etc/desk/limits.txt: "50" }
          faults:
            fs.read_to_string: { fail: EIO, path: /etc/desk/limits.txt }
        sut: { file: /etc/desk/limits.txt }
        steps:
          - raise: 10
        "#,
    )
    .try_run()
    .unwrap_err();
    expect(&f.to_string()).contains_substring("the start: `Limits::in_world` refused with Unreadable { errno: 5 }");
}
```

The second test makes the read of the limits file fail with `EIO`, the error of a disk that cannot
read. `fs.read_to_string` is the name of the call, and `path:` picks the file. [Faults](09-faults.md)
has the rest. The value of a variable reaches the program as written: `VERSION: 1.10` is the text
`1.10`.

## The keys of `world`

Everything a test needs is declared under `world:`. What it leaves out has one plain answer.

| Key | What it declares | Left out | Page |
|---|---|---|---|
| `clock:` | when the test starts, `{ at: 0 }` or `{ at: 2026-12-04T14:30:00Z }`, and the rule by which a sweep moves time | stopped at 0 | [Time](07-time.md) |
| `env:` | environment variables | none | this one |
| `fs:` | `files:`, a path and its contents | no files | this one |
| `host:` | the machine: memory, processors, limits, users, devices | a plain machine | this one |
| `faults:` | which calls fail, stop or kill, and when | none | [Faults](09-faults.md) |
| `threads:` | how many orders of the threads to try | threads run free | [Finding races](10-finding-races.md) |
| `links:` | the cables and switches between ports and cards | no link | [Network links](12-network-links.md) |
| `libraries:` | each C library, by file name | every library absent | [Devices](13-devices.md) |

A key that the world does not read fails the test when the YAML is loaded, and the message names the
keys that it does read. A misspelt `hugepage:` never passes as "nothing declared".

## Declare a machine

`host:` describes the machine the program finds. This function asks the kernel for huge pages (memory
in pages of 2 MiB), and uses however many it gets:

<!-- file: tests/runner/fixtures/desk/src/pool.rs -->
```rust
//! The desk's pool of huge pages: it asks the kernel for what it wants, and takes what it gets.

use std::io;

use worldports::{World, prelude::*};

const COUNT: &str = "/sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages";

/// Asks for `want` huge pages of 2 MiB, and returns how many the machine has afterwards.
///
/// # Errors
///
/// Returns the error of the write or of the read. A machine with too little free memory gives no
/// error: the count is lower.
pub fn reserve_huge_pages<W: World>(world: &W, want: u32) -> io::Result<u32> {
    world.fs().write(COUNT, want.to_string())?;
    let got = world.fs().read_to_string(COUNT)?;
    got.trim().parse().map_err(io::Error::other)
}
```

On a machine with too little free memory, the write succeeds and the count is lower. That is hard to
arrange on a laptop. In a test it is one key, `allocatable: 128`:

<!-- file: tests/runner/fixtures/desk/tests/machine.rs -->
```rust
//! The desk on machines it does not have.

use cleantest::prelude::*;
use desk::reserve_huge_pages;

#[test]
fn a_machine_short_of_memory_gives_fewer_huge_pages_and_no_error() {
    let s = Scenario::from_yaml(
        "
world:
  host:
    user: { uid: 0 }
    numa:
      - { cpus: 0-7, memory: 16GiB, hugepages: { 2MiB: { nr: 0, allocatable: 128 } } }
checks: { pages: 128 }
",
    );
    let pages = reserve_huge_pages(&s.world(), 256).expect("the write is taken");
    s.check("pages", &pages);
}

#[test]
fn a_user_with_no_right_to_them_is_refused() {
    let w = Scenario::from_yaml("world: { host: { user: { uid: 1000 } } }").world();
    let refused = reserve_huge_pages(&w, 256).expect_err("only root may");
    expect(&refused.raw_os_error()).eq(Some(13));
}
```

The world answered the write and the read of `/sys` as the kernel does, from the one description. The
keys of `host:`:

| Key | Holds |
|---|---|
| `kernel:` | version, command line, options |
| `numa:` | one entry for each memory node: its processors, its memory, its huge pages |
| `cpus:`, `thp:`, `vm:` | which processors are online or isolated, transparent huge pages, the `/proc/sys/vm` settings |
| `user:`, `rlimits:`, `cgroup:` | who runs the program, and its limits |
| `mounts:`, `block:` | file systems and block devices |
| `devices:` | network cards and GPUs ([Devices](13-devices.md)) |
| `commands:` | the programs that `w.processes()` may start, and what each answers |

`cargo cleantest capture-host` writes such a description of the machine it runs on. The command is
installed as [In CI](20-in-ci.md) shows:

<!-- output: part of what it printed on one machine, `tests/runner/fixtures/desk/captures/capture_host.txt` -->
```text
$ cargo cleantest capture-host
world:
  host:
    kernel:
      version: "7.0.0-48-generic"
      version_signature: "Ubuntu 7.0.0-48.48-generic 7.0.14"
      options: { io_uring_disabled: 0 }
    numa:
      - cpus: "0-63"
        memory: 131958747136
        distances: [10]
        hugepages: { 1GiB: { nr: 12 }, 2MiB: { nr: 0 } }
    cpus:
      online: "0-63"
      isolated: "4-19,36-51"
    thp:
      enabled: madvise
      defrag: madvise
      shmem_enabled: never
```

Paste it into your scenario, and delete what the test does not need. The block is for a file that others
read, so it has no host name, serial number or MAC address. The names of the network ports and the
kernel command line are left out too, until you ask for them with `--port-names` and `--cmdline`. The
command lists on standard error all that it left out.

## What a test does not declare

A missing file, variable or library gets the answer a real machine would give, so the program's own
fallback runs. `w.loader()` on a library the test does not declare says
`libcuda.so.1: cannot open shared object file: No such file or directory`.

Some calls have no such answer: the test must say what it wants. The world then *declines* the call.
It records the call, and panics where the call was made. The program may catch that panic, in a
fallback or on a helper thread, so the world checks again at its end: a declined call that no test
expected fails the test.

<!-- diagram -->
```text
   program calls the world
            │
            ▼
   is it declared? ──yes──► the answer, or the fault
            │
            no
            │
            ▼
   has a real machine an answer for "not there"? ──yes──► that answer (ENOENT, "cannot open …")
            │
            no
            │
            ▼
   declined: recorded, and a panic ──► expected by the test?  yes: passes    no: the test fails
```

A test that is about the fallback says that it expects the call. Here a cache asks a pricing service
for an SPX mark on a helper thread, and keeps its last mark when the call fails. `SimWorld` has no
pricing service, so the call is declined:

<!-- file: tests/runner/runner-tests/tests/guide_world_declined.rs -->
```rust
//! A fallback the test exercises. The cache asks the pricing service for an
//! SPX mark on a helper thread and keeps its last mark when the call fails. The test's world
//! declares no pricing endpoint, so the world declines the call; the test expects that declined
//! call, and checks the fallback.
use std::{
    net::SocketAddr,
    thread::{self, JoinHandle},
};

use cleantest::prelude::*;
use serde::Deserialize;
use worldports::{CallError, Endpoint, LiveEndpoint, Port, World};
use worldports_host::Host;

/// The pricing service's port: a contract's name in, its mark out.
struct Pricing;
// `Live` and `connect` take the world for a client that makes its sockets or timers through
// it; this client needs neither, so it ignores the world.
impl Port for Pricing {
    const NAME: &'static str = "pricing";
    type Req = String;
    type Resp = f64;
    type Live<W: World> = PricingClient;
    fn connect<W: World>(_w: &W, addr: SocketAddr) -> PricingClient {
        PricingClient(addr)
    }
}

/// The production client (its network code is not shown).
struct PricingClient(SocketAddr);
impl LiveEndpoint<Pricing> for PricingClient {
    async fn call(&self, _contract: String) -> Result<f64, CallError> {
        Err(CallError::Unavailable(format!("{} not reached", self.0)))
    }
}

#[derive(Deserialize)]
struct MarkCacheConfig {
    pricer: SocketAddr,
    mark: f64,
}

#[derive(Debug, Report)]
struct MarkCache<W: World = Host> {
    w: W,
    pricer: SocketAddr,
    mark: f64,
}

#[sut]
impl<W: World> MarkCache<W> {
    fn in_world(w: W, cfg: MarkCacheConfig) -> Self {
        Self {
            w,
            pricer: cfg.pricer,
            mark: cfg.mark,
        }
    }
    /// Asks for a new mark; on any failure, keeps the last one.
    #[verb]
    pub fn refresh(&mut self) {
        let pricing = self.w.endpoint(Pricing, self.pricer);
        // Named, so a declined call says which thread made it.
        let pricer = thread::Builder::new().name("pricer".into());
        let asked = pricer.spawn(move || pollster::block_on(pricing.call("SPX 5800C".to_owned())));
        if let Ok(Ok(Ok(mark))) = asked.map(JoinHandle::join) {
            self.mark = mark;
        }
    }
}

#[test]
fn the_cache_keeps_its_last_mark_when_pricing_is_down() {
    MarkCache::scenario(
        r#"
        sut: { pricer: "10.0.0.7:9000", mark: 12.40 }
        steps: [ refresh ]
        expect: { mark: 12.40, .. }
        expect_declined: [ { part: pricing, call: 'call "SPX 5800C"', .. } ]
        "#,
    )
    .run();
}

#[test]
fn the_same_in_a_world_built_in_code() {
    let w = SimWorld::new();
    let mut cache = MarkCache::in_world(
        w.clone(),
        MarkCacheConfig {
            pricer: "10.0.0.7:9000".parse().expect("an address"),
            mark: 12.40,
        },
    );
    cache.refresh();
    expect(&cache.mark).eq(12.40);
    expect(&w.take_declined()).len(1).at("[0]").is("{ part: pricing, .. }");
}

#[test]
fn a_declined_call_nobody_expects_fails_the_test() {
    let f = MarkCache::scenario(
        r#"
        sut: { pricer: "10.0.0.7:9000", mark: 12.40 }
        steps: [ refresh ]
        expect: { mark: 12.40, .. }
        "#,
    )
    .try_run()
    .unwrap_err()
    .to_string();
    for line in [
        "failed: the test never checked part of its scenario",
        r#"the SUT's call `pricing.call "SPX 5800C"` (at tests/runner/runner-tests/tests/guide_world_declined.rs:65, thread pricer) was declined: cleantest simulates no endpoint, so a call to `pricing` has no answer: give the SUT a client that the test writes; nothing failed the test with it (a fallback, a spawned thread or task, a `catch_unwind` or a `Drop` caught its panic): a test that expects it takes it with `expect_declined:` in a scenario's YAML, `s.expect_declined()` in a scenario in code, or `w.take_declined()` on a world built in code"#,
        "pricing.connect 10.0.0.7:9000 @0s",
        r#"pricing.declined call "SPX 5800C" @0s"#,
    ] {
        expect(&f).contains_substring(line);
    }
}
```

There are three ways to expect one: `expect_declined:` in YAML, `s.expect_declined()` on a scenario in
code, and `w.take_declined()` on a world from `SimWorld::new()`.

## The journal and the files

The world keeps a *journal*: a line for every call made through it, with the time. A test reads it
with `w.journal().lines()`. When a test fails, its report ends with the last lines:

<!-- output: the `world` golden, `tests/runner/runner-tests/tests/goldens/world.txt` -->
```text
thread 'goldens::world' failed at tests/runner/runner-tests/tests/goldens.rs:128:13:
---- goldens::world (tests/runner/runner-tests/tests/goldens.rs:128 (inline)) ----
failed: a value differs from its expectation
  expect.limit: expected 6, got 5
--- world
  test: goldens::world
  evidence: target/cleantest/goldens-world-66621d147c40a161-0/ (kept when the test fails)
  journal (2 of 2 events, the last):
    env.var DESK_REGION "us-east" @0s
    fs.read_to_string /etc/desk/limit.txt @0s
reproduce: cargo nextest run -p runner-tests -E 'binary_id(runner-tests::runner) & test(=goldens::world)'
```

The files a test declares are real files in memory, in a folder of the test's own, so a library that
needs a path can have one (`w.fs().real_path(..)`). When the test passes they are removed. When it
fails they are kept, with the journal, in the folder that the `evidence:` line names.

## How a world ends

A world ends with its scenario, or when the value that `SimWorld::new()` returned is dropped. It then
checks what the program left behind:

- a declined call that nobody expected;
- a fault that never fired;
- shared memory still mapped, which is a leak (`region.leak()` says that it is meant).

A thread that still holds the world after that finds it closed. Its calls are written to the journal
and to standard error.

## Next

[Time](07-time.md): the clock of a world, and how a test moves it.
