# cleantest

A Rust test framework for programs that meet the outside world: threads, processes, files, networks
and devices. It runs them in a simulated one, where a test decides what happens, and where a failure
happens again exactly.

> **Status: 0.1, the first release.** It runs on Linux 7.0 or later with Rust 1.100 or later, and
> its API may change in any 0.x release.

## Why it exists

cleantest was born out of low-latency and high-performance computing, where one computation runs across
many machines, GPUs and network cards that pass memory to each other, and networking and storage that
bypass the kernel. The bugs that matter there depend on timing, on failures and on real devices, and
most tests never ask about them:

- What does the other machine read, if this one loses power halfway through an RDMA write?
- After a restart, does anybody still use a memory key from before it?
- When the disk is full, do we ever say "saved"?
- Which order of two threads loses an update, and can I see that order again?

On real machines most of these take a lab, good timing and luck, and the failure is gone when you look
for it. In cleantest each is an ordinary `#[test]`, and a failure comes back every time you ask for it.
Any program that uses files, threads, processes, sockets or time can be tested the same way.

**What your tests gain:**

- **Clarity.** The machines, the links, the fault and the expected outcome stand together in one short
  document. A reader sees what is being tested without reading the code that sets it up.
- **Scope.** One test can hold a single function, a process, or several machines with their cards and
  the cables between them. The same program runs in each, unchanged.
- **Depth.** Each call that can fail, a crash at each step, and hundreds of orders of events, from one
  test body.
- **No hardware in CI.** Simulated devices (CUDA, NVML, Vulkan, RDMA, DPDK, SPDK, BPF, Wayland) and the
  links that join them keep state and answer as the real ones do. The cases that check them also run on
  real cards. An RDMA transfer out of a GPU's memory is tested on every push, on a hosted runner that has
  neither card.

## Why it is possible

A program meets the outside world only through calls: read a file, send a packet, give work to a
card. Whoever answers those calls decides everything that the program sees. So the program takes its
calls from a value, its *world*. In production that is the real machine, and in a test a simulated
one:

<!-- diagram -->
```text
   in production                              in a test

   ┌──────────────┐                           ┌──────────────┐
   │ your program │                           │ your program │      the same code
   └──────┬───────┘                           └──────┬───────┘
          │ clock, files, threads, sockets, devices  │
   ┌──────▼───────┐                           ┌──────▼───────┐
   │     Host     │  the real machine         │   SimWorld   │  a machine the test declares:
   └──────────────┘                           └──────────────┘  its faults, kills and thread order
```

That puts the test in charge. The calls are a limited set, and each has a known list of ways to fail, so
a test can have a disk fill up, a cable come out or a machine lose power at exactly the step it is about.
It decides what time it is too: an hour of timeouts takes no real time.

**It costs nothing at run time.** `Host` is a type with no size, and the compiler turns each call into
the plain one. What you pay is a type parameter, `W: World`, on the types that touch the outside.

**It ends where the calls do.** A library that calls the system by itself goes past the world, and the
simulation does not see it. Give such a library its bytes, its socket or its clock from the world if
it lets you, or put it behind a trait of your own and test the real one separately ([more below](#what-is-still-being-explored)).

**It can grow.** You can describe the functions of a C library of your own, with the errors each can
give, or write a simulated card. Faults then work on them too
([Devices](docs/guide/13-devices.md), [Catalogues](docs/guide/21-catalogues.md)).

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

Failures can be tried one by one, but there are far too many orders of events for that. So
`SimWorld::each_seed(200, ..)` tries many: it runs the body 200 times. In each run only one thread moves at a time,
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

This is known as deterministic simulation testing. The fix is to make the add one step, `self.contracts.fetch_add(contracts, SeqCst)`. Then every seed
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

## Three repositories

Each answers one question, and knows nothing of the one below it in this table:

| | Its question | What it holds | You depend on it |
|---|---|---|---|
| [worldports](https://github.com/serle/worldports) | what can a program ask of a machine? | the `World` trait and its parts, and `Host`, the real machine | in production |
| [devlib](https://github.com/serle/devlib) | how does a program talk to a device? | typed calls to CUDA, NVML, Vulkan, ibverbs, DPDK, SPDK and others, made through a world | in production, if you use devices |
| cleantest | what if the machine answered differently? | `SimWorld`, the simulated cards, the checks and scenarios | in tests only |

<!-- diagram -->
```text
                     your program
                      │        │
                      │        ▼
                      │      devlib          typed calls to the libraries that drive devices
                      ▼        ▼
                     worldports              what may be asked of a machine: the `World` trait
                      ▲        ▲
                      │        │             who answers
          production  │        │  tests
                    Host     SimWorld        cleantest: the simulated machine,
               real kernel,  and its         its faults, and its cards
               real cards    cards
```

Neither your program nor devlib can tell which of the two answers it.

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

You can use cleantest's checks alone. This test has no world in it.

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

## Every step is a target

A typical integration test says "save the quote, then read it back", and shows that it works. The question
here is what that test can do once the steps inside "save the quote" have names. A library names its own,
each with the call it makes:

<!-- file: tests/runner/fixtures/desk/src/points.rs lines 3-7 -->
```rust
worldports::sites! {
    desk.half: point,
    desk.stage: fs.write,
    desk.publish: fs.rename,
}
```

It makes the calls under those names, which costs nothing on a real machine:

<!-- file: tests/runner/fixtures/desk/src/quote_file.rs lines 27-28 -->
```rust
        self.world.at(points::STAGE).write("/desk/quote.new", quote)?;
        self.world.at(points::PUBLISH).rename("/desk/quote.new", "/desk/quote")
```

Now a test can aim at any of them. This one is still "save the quote, then read it back", but it runs once
for each error that each step can meet:

<!-- file: tests/runner/fixtures/desk/tests/sweeps.rs lines 35-46 -->
```rust
#[test]
fn a_step_that_fails_leaves_a_whole_quote() {
    let report = faults(Scenario::from_yaml(DESK), points::TABLE)
        .run(|w| -> io::Result<()> {
            let saved = QuoteFile::new(w.clone()).save("4810");
            is_whole(w).map_err(io::Error::other)?;
            saved
        })
        .expect("every failure leaves a whole quote");
    // Every error the kernel may answer to the write or to the rename.
    expect(&report.covered).eq(33);
}
```

Two names gave 33 failures, and nobody listed them. A test can also aim at one step: fail `desk.publish`,
or kill the process there. The name still holds when the code around it changes, and a user of the library
can aim at it without knowing which calls it makes.

### What is still being explored

**Libraries that do their own I/O.** A step can be a target only if its call goes through the world:

| The library | What works today |
|---|---|
| does no I/O of its own, as many protocol crates do | feed it bytes from the world |
| lets you supply its socket, clock or runtime | supply one that calls the world |
| is a C library that is opened at run time | open it through the world, and fake its functions or put a simulated card behind them |
| opens its own sockets and files, as most database clients do | put it behind a trait of your own, and run the same tests on your fake and on the real one |

**Steps that operations share.** Two operations soon arrive at the same step, and its name does not say for
whom it runs:

<!-- diagram -->
```text
   save the quote ────► desk.publish
                  └───► store.flush  ◄──┐      "fail store.flush": for which of the two?
   book the trade ────► trades.append   │
                  └─────────────────────┘
```

Today a test tells them apart by count (`nth: 2`), by file (`path:`) or by process (`of:`), and a count
breaks when the code changes. One candidate is a *scope*, a named stretch of a run whose name every call
inside it carries. **It does not exist yet.** A fault might then be aimed like this:

<!-- diagram -->
```text
   save_quote / store.flush      fail: EIO
   book_trade / store.flush      left alone
```

The calls made inside a scope would also be the operation's full list of targets. What has to be found out
is how a scope follows its operation to another thread or machine, whose a flush is when it serves two
operations at once, and how all of it costs nothing in production. This is being worked on now, together
with tests that span several machines.

## Licence

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
