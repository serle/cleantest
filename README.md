# cleantest

A Rust test framework for programs that use threads, processes, files, networks and devices.
You write ordinary `#[test]` functions. cleantest gives them two things:

- **Checks that say what differs.** A failure names the value, the path into it, what was expected
  and what came, and ends with the command that runs that one test again.
- **A world to run in.** The program under test takes its clock, files, threads, sockets and
  devices from a value called the *world*. In production that value is the real machine. In a test
  it is a simulated one, where you choose what fails, who dies and in what order threads run, and
  where a failure happens again exactly, from a number.

> **Status: 0.1, the first release.** It runs on Linux 7.0 or later with Rust 1.100 or later, and
> its API may change in any 0.x release.

## Why

Some code is hard to test because what breaks it comes from outside. Two threads meet in an order
that happens once a week. A disk refuses a write. A process is killed between two steps. A cable is
pulled. On a real machine a test cannot ask for any of these, so the code that handles them is the
code nobody has run.

<!-- diagram -->
```text
   in production                              in a test

   ┌──────────────┐                           ┌──────────────┐
   │ your program │                           │ your program │      the same code
   └──────┬───────┘                           └──────┬───────┘
          │ clock, files, threads, sockets, …        │
   ┌──────▼───────┐                           ┌──────▼───────┐
   │     Host     │  the real machine         │   SimWorld   │  a machine the test declares:
   └──────────────┘                           └──────────────┘  its faults, kills and thread order
```

The world is [worldports](https://github.com/serle/worldports), a small crate that your program
depends on. cleantest is a dev-dependency: none of it reaches your release build.

You can also use the checks alone. The [first test](#a-first-test) below has no world in it.

## Add it

cleantest is not on crates.io. Take it from its repository:

<!-- file: tests/runner/runner-tests/tests/guide_world_manifest.toml -->
```toml
[dependencies]
worldports = { git = "https://github.com/serle/worldports", features = ["std", "macros"] }
worldports-host = { git = "https://github.com/serle/worldports" }

[dev-dependencies]
cleantest = { git = "https://github.com/serle/cleantest" }
```

The two `[dependencies]` lines are for a program that takes a world. Leave them out if you only want
the checks.

The examples run under [cargo-nextest](https://nexte.st), which runs each test in a process of its
own. `cargo test` works too.

## A first test

An order book holds sells. A buy takes the cheapest first, and each trade it makes is a *fill*.

<!-- file: tests/runner/runner-tests/tests/guide_first.rs -->
```rust
//! A plain `#[test]` with fluent checks.
use cleantest::prelude::*;
use programs::book::OrderBook;

#[test]
fn a_buy_fills_the_best_sells_first() {
    let mut book = OrderBook::default();
    book.place_sell(12.20, 4);
    book.place_sell(12.10, 2);
    book.place_sell(12.15, 1);

    let fills = book.buy(3, 12.15);

    expect(&fills).len(2).each(m::is("{ price: { $le: 12.15 }, .. }"));
    expect(&book.best_ask()).some(12.20);
}
```

`expect(&value)` starts a chain of checks on a value, and `m::is(..)` is a check written as YAML:
here, a map whose `price` is at most 12.15. Change the order to `book.buy(4, 12.20)` and the test
says what is wrong with the fills, and where:

<!-- output: nextest with `book.buy(3, 12.15)` changed to `book.buy(4, 12.20)`, the test's stderr, `tests/runner/runner-tests/tests/captures/first_planted.txt` -->
```text
failed: a value differs from its expectation (and 1 more)
  fills: expected length 2, got 3 items:
      - { price: 12.1, qty: 2, seq: 1 }
      - { price: 12.15, qty: 1, seq: 2 }
      - { price: 12.2, qty: 1, seq: 3 }
  fills[2].price: expected <= 12.15, got 12.2
reproduce: cargo nextest run -p runner-tests -E 'binary_id(runner-tests::runner) & test(=guide_first::a_buy_fills_the_best_sells_first)'
```

A test can also hold its data, its steps and its expectations as YAML. The
[guide](docs/README.md) starts there.

## Find a race

Two threads of an options desk add the contracts they bought to one count. The count takes its
world as a type parameter, `W`, which is the real machine unless a test says otherwise:

<!-- file: tests/runner/fixtures/desk/src/racy_fills.rs lines 8-14 -->
```rust
type Counter<W> = <<W as World>::Threads as Threads>::Atomic<u32>;

/// A count that every thread of the desk adds to.
#[derive(Debug)]
pub struct RacyFills<W: World = Host> {
    contracts: Counter<W>,
}
```

<!-- file: tests/runner/fixtures/desk/src/racy_fills.rs lines 21-25 -->
```rust
    /// Adds the contracts of one fill.
    pub fn add(&self, contracts: u32) {
        let so_far = self.contracts.load(SeqCst);
        self.contracts.store(so_far + contracts, SeqCst);
    }
```

`add` reads the count and writes it back in two steps. If the other thread adds between them, its
contracts are lost. A normal test passes almost every time.

`SimWorld::each_seed(200, ..)` runs the body 200 times. In each run only one thread moves at a time,
and the *seed*, a number, decides which one moves next:

<!-- file: tests/runner/fixtures/desk/tests/race.rs lines 10-23 -->
```rust
#[test]
fn every_contract_is_counted() {
    SimWorld::each_seed(200, |w| {
        let fills = Arc::new(RacyFills::<SimWorld>::new());
        let fillers = ["filler-a", "filler-b"].map(|name| {
            let fills = Arc::clone(&fills);
            w.threads().spawn(name, move || fills.add(10)).expect("a thread")
        });
        for mut filler in fillers {
            w.threads().join_by(&mut filler, Timestamp::MAX).expect("joined").expect("in time").expect("no panic");
        }
        expect(&fills.total()).eq(20);
    });
}
```

The ninth seed finds the order that loses a fill:

<!-- output: `cargo nextest run` on the test above, part of its stderr, `tests/runner/fixtures/desk/captures/race.txt` -->
```text
cleantest: every_contract_is_counted failed (seed 0x9, strategy random, point 13)
  the steps failed at tests/race.rs:20:9:
  failed: a value differs from its expectation
    fills.total(): expected == 20, got 10
  schedule: /work/desk/target/cleantest/schedules/every_contract_is_counted/9-1376693-0.sched
  replay:   CLEANTEST_REPLAY=/work/desk/target/cleantest/schedules/every_contract_is_counted/9-1376693-0.sched cargo nextest run -p desk -E 'binary_id(desk::race) & test(=every_contract_is_counted)'
```

For the same build, the same seed gives the same order every time. The *schedule* is that order in a
file. Run the test with it, and the failing run alone happens again, as often as you like, under a
debugger if you wish:

<!-- output: the test run again with the schedule, part of what it printed, `tests/runner/fixtures/desk/captures/replay.txt` -->
```text
$ CLEANTEST_REPLAY=/work/desk/target/cleantest/schedules/every_contract_is_counted/9-1376693-0.sched cargo nextest run -E 'test(=every_contract_is_counted)'
        FAIL [   0.004s] (1/1) desk::race every_contract_is_counted
        fills.total(): expected == 20, got 10
────────────
     Summary [   0.005s] 1 test run: 0 passed, 1 failed, 15 skipped
```

The fix is to make the add one step, `self.contracts.fetch_add(contracts, SeqCst)`. Then every seed
passes.

[Finding races](docs/guide/10-finding-races.md) explains what a seed decides, how many to run, and
what a sweep does not prove.

## What else a world can do

| You want to know | You write | Page |
|---|---|---|
| what happens when a write fails | a fault on that call, or a sweep that fails every call in turn | [Faults](docs/guide/09-faults.md) |
| what a crash leaves behind | a child process killed at a named step | [Processes](docs/guide/11-processes.md) |
| what a lost or late datagram does | a cable with a latency and a loss, which the test can cut | [Network links](docs/guide/12-network-links.md) |
| what programs on several machines do to each other, in an order that a seed draws | a cluster in YAML, and steps over it | [Several machines](docs/guide/14-several-machines.md) |
| whether the standby takes over when a machine is cut off, stands still or loses its power | one call for each, at any instant of the run | [Faults between machines](docs/guide/15-faults-between-machines.md) |
| how the program meets a GPU or an RDMA card you do not have | a simulated card, and a simulated copy of its C library | [Devices](docs/guide/13-devices.md) |
| whether a timeout fires at 2000 ms and not at 1999 | a clock that moves when the test says | [Time](docs/guide/07-time.md) |

## The command

`cargo cleantest` is a separate program. Install it once:

<!-- output: the line a workflow runs, `tests/runner/fixtures/desk/.github/workflows/ci.yml` -->
```text
cargo install --git https://github.com/serle/cleantest cargo-cleantest
```

**`coverage`** reads what the last test run recorded, and says which named steps of your library no
test reached or made fail:

<!-- output: after `cargo nextest run`, `tests/runner/fixtures/desk/captures/coverage.txt` -->
```text
$ cargo cleantest coverage
library: desk
binaries: [desk/links, desk/machine, desk/processes, desk/race, desk/sweeps]
sites:
  declared: { count: 3, calls: 2, points: 1 }
  hit: { count: 3, of: 3, never: [] }
  armed: { count: 2, of: 2, never: [] }
pairs:
  reached: { count: 33, of: 33 }
  not reached: {}
```

Three steps have names, two of them are calls that can fail, and the tests reached and failed them
all.

**`capture-host`** describes the machine it runs on, so that a test can declare one like it. Its
output is the start of a scenario, to paste as it stands. It leaves out what identifies the machine,
such as serial numbers and the host name, and says what it left out.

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

## In CI

Run the tests with `cargo nextest run`, set `CLEANTEST_SKIPS=fail` so that a test which finds its
hardware missing fails there rather than passes unseen, set `CLEANTEST_SEEDS=50` so that no sweep runs
more than 50 seeds, and keep the folder
`target/cleantest/schedules/` when a run fails: it holds the schedule of each failing seed, which you
can replay at home. [In CI](docs/guide/20-in-ci.md) has the whole GitHub workflow.

## The guide

[docs/README.md](docs/README.md) lists the pages in reading order. Good places to start:

- [Overview](docs/guide/00-overview.md): the ideas in one place, with pictures.
- [Your first test](docs/guide/01-first-test.md): from an empty project.
- [Reading a failure](docs/guide/19-reading-failures.md): what each line of a report tells you.
- [Contributing](docs/guide/22-contributing.md): to work on cleantest itself.

## What it is not for

| To do this | Use |
|---|---|
| prove that no order of threads breaks an algorithm | loom for a small piece of code, TLA+ for a protocol: a sweep tries many orders, not all |
| measure performance | a benchmark: simulated time is not real time |
| know that a real card or kernel behaves as its simulation does | a test on the real one |
| compare with a stored snapshot | insta |
| check that code does not compile | trybuild |
| generate inputs for a plain function | proptest; cleantest generates *steps* for a type that takes them |

It does not run on macOS or Windows.

## Licence

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
