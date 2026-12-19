# Several machines

Some programs talk to others on other machines: a feed sends prices, a standby takes over when it
dies, and a desk reads whichever is alive. What goes wrong between them is rare on a real network, and
hard to repeat. This page puts the three on three simulated machines in one test, finds a bug in the
desk and brings back the run that failed. The [next page](15-faults-between-machines.md) kills the feed, cuts
it off, and takes its power away.

## What a run of several machines is

<!-- diagram -->
```text
                  one test, one process, one seed
   ┌──────────────────────────────────────────────────────────────────┐
   │   machine feed         machine standby       machine desk        │
   │   ┌──────────────┐     ┌──────────────┐      ┌──────────────┐    │
   │   │ program main │     │ program main │      │ program main │    │
   │   │ files  clock │     │ files  clock │      │ files  clock │    │
   │   └──────┬───────┘     └──────┬───────┘      └──────┬───────┘    │
   │          │ eth0               │ eth0                │ eth0       │
   │          │ 10.0.0.1           │ 10.0.0.2            │ 10.0.0.3   │
   │          └────────────────────┴── switch ───────────┘            │
   │                                                                  │
   │   the test's own thread: starts, kills, cuts, waits              │
   └──────────────────────────────────────────────────────────────────┘
```

- A *machine* is a [world](06-the-world.md) with a name. It has its own files, memory, processes,
  cards and clock. Two machines share nothing but the links between them.
- A *program* is a [process](11-processes.md) on one of them. It gets its machine's world, and runs the
  code you ship.
- The *test's thread* is on no machine. It is the hand that pulls cables.

All this is one scheduled run, as in [Finding races](10-finding-races.md): one thread of all the machines moves
at a time, in an order drawn from the seed, and time costs nothing.

Everything is in `cleantest::several`. Its names may change in any 0.x release, as all of cleantest's
may.

## Declare the machines

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 17-23 -->
```rust
/// Three machines on one switch.
const TRIO: &str = "
cluster:
  machines: { feed: {}, standby: {}, desk: {} }
  links: [ { switch: [feed, standby, desk], latency: [5us, 50us] } ]
  threads: { seeds: 50 }
";
```

- Under a machine's name goes what a scenario's `world:` takes for one machine: `host`, `libraries`,
  `fs`, `env`, `faults`. Beside them it may have a `clock:`. `{}` is an empty machine.
- `switch:` joins all three, and `cable: [feed, desk]` would join two. The keys of a link are those of
  [Network links](12-network-links.md#a-bad-cable).
- A machine that declares no card has one port, `eth0`, and its name stands for it. Of a machine with
  more ports a link names the one: `feed.eth1`.
- `seeds: 50` is how many runs there are, each with new machines.

A port that declares no address gets one: 10.0.0.1, .2 and .3 here, in the order of the machines, and
10.0.1.x on a second link. A test need not know them: `c.machine("feed").address()` is the feed's, and
`c.machine("feed").at(7000)` is port 7000 of it.

What all machines have in common goes under `all:`, beside `machines:`. A machine's own keys win over it.

`Cluster::from_file("tests/trio.yaml")` reads the same from a file, and `.set("cluster.links[0].latency",
"1ms")` changes one value. Machines that a program computes are Rust structs: see
[`ClusterDecl`](https://docs.rs/cleantest/latest/cleantest/several/struct.ClusterDecl.html).

## The programs

The feed sends the whole option chain every 10 ms: what is bid for the SPX call at each of 1000
strikes, 4000 bytes.

<!-- file: tests/runner/fixtures/desk/src/chain.rs lines 20-34 -->
```rust
/// Sends `chain` every 10 ms to the desk that calls `at`, and once it has left to the next one.
///
/// # Errors
///
/// Returns the kernel's refusal to listen.
pub fn serve<W: World>(world: &W, at: SocketAddr, chain: &Chain) -> io::Result<()> {
    let bytes = chain.map(u32::to_le_bytes);
    let listener = world.net().tcp_listen(at, 8, &[])?;
    loop {
        let Some((desk, _)) = world.net().tcp_accept_by(&listener, Timestamp::MAX)? else { continue };
        while send_all(world, &desk, bytes.as_flattened()).is_ok() {
            world.clock().sleep_by(world.clock().now() + Duration::from_millis(10));
        }
    }
}
```

It is ordinary code over a world, and knows nothing of the test. The test starts it as a program:

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 25-31 -->
```rust
/// Starts the feed on `machine`, whose chains bid `bid`, and waits until it listens.
fn start_feed(c: &SimCluster, machine: &str, bid: u32) -> Program {
    let own = c.machine(machine).at(7000);
    let feed = c.start(machine, "main", move |w| serve(&w, own, &[bid; _]));
    c.wait_until_listening(own, 5 * MS);
    feed
}
```

- `c` is the whole cluster, a `SimCluster`, in the hands of the test.
- `c.start(machine, name, main)` takes a function or a closure that gets the machine's world. It may
  return a number, a text, a `Vec`, a `Result` or [a type of yours](16-your-own-types.md). The test reads it with
  `expect(&program.value()).is("Ok: 1240")`, or as a number with `program.value().as_i64()`.
  A closure whose last line is an `expect` ends in `;`. One that uses `?` ends in
  `io::Result::Ok(..)`, since nothing else tells the compiler its error type.
- A program fails the run if it panics or returns an `Err`, even when nobody waits for it.
- Programs start in any order, and a desk that calls before the feed listens is refused, as on a real
  network. `wait_until_listening` waits until a TCP socket listens there or a UDP socket is bound, and
  fails the test when none is after 5 ms.

A program can also say by itself when it is ready, with a file for example. Any condition can be waited
for, with [`expect_eventually`](07-time.md) on the machine's clock. `several::Cluster` is the same
`Cluster`, and `w.fs()` the files of the machine:

<!-- file: tests/runner/runner-tests/tests/world/clusters.rs lines 113-127 -->
```rust
/// A program says that it is ready in a way of its own, here with a file.
#[test]
fn a_test_waits_for_what_a_program_says() {
    several::Cluster::from_yaml(TRIO).each_seed(|c| {
        c.start("feed", "main", |w| {
            w.clock().sleep_by(w.clock().now() + Duration::from_millis(3));
            w.fs().write("/feed.ready", "")
        });
        let feed = c.machine("feed").world();
        expect_eventually(&feed.clock(), || feed.fs().read("/feed.ready").is_ok())
            .eq(true)
            .every(Duration::from_micros(100))
            .within(Duration::from_millis(5));
    });
}
```

## The first test finds a bug

This desk reads a chain with one `recv`:

<!-- file: tests/runner/fixtures/desk/src/hasty_subscriber.rs lines 32-36 -->
```rust
    pub fn next_chain(&self) -> io::Result<Chain> {
        let mut bytes = [0; SIZE];
        self.world.net().recv_by(&self.line, &mut bytes, Timestamp::MAX)?;
        Ok(decoded(&bytes))
    }
```

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 35-48 -->
```rust
fn the_desk_reads_whole_chains() {
    Cluster::from_yaml(TRIO).each_seed(|c| {
        start_feed(&c, "feed", FEED);
        let feed = c.machine("feed").at(7000);
        let desk = c.start("desk", "main", move |w| {
            let line = HastySubscriber::new(&w, feed).expect("connected");
            for _ in 0..5 {
                let chain = line.next_chain().expect("a chain");
                expect(&chain[999]).eq(FEED);
            }
        });
        desk.wait();
    });
}
```

`each_seed` builds new machines for each seed and runs the steps over them. They are a plain function or
a closure that captures nothing.

<!-- output: part of what the run printed, `tests/runner/fixtures/desk/captures/machines.txt` -->
```text
$ cargo nextest run -E 'test(=the_desk_reads_whole_chains)'
    cleantest: the_desk_reads_whole_chains failed (seed 0x1, strategy random, point 43)
      the program `desk/main` failed at tests/machines.rs:43:17:
      ---- the_desk_reads_whole_chains (tests/machines.rs:43 (inline)) ----
      failed: a value differs from its expectation
        chain[999]: expected == 1240, got 0
```

`desk/main` is the program `main` on the machine `desk`. The last strike was 0, because the chain was
not all there yet:

<!-- diagram -->
```text
   feed     send(4000 bytes)
               │
               ├── packets with the first bytes ──────► recv() answers what has come
               │                                                 ▲ the bug: taken for a chain
               └── packets with the rest ─────────────────► still on their way
```

TCP carries bytes, not messages. One `send` may arrive in several pieces, and `recv` answers with those
that are there. On a quiet network that is rare. Here the seed cuts them where a real network may.

## Run it again

`each_seed` writes the schedule and prints the command, as a sweep of one machine does:

<!-- output: the test run again with the schedule, part of what it printed, `tests/runner/fixtures/desk/captures/machines_replay.txt` -->
```text
$ CLEANTEST_REPLAY=/work/desk/target/cleantest/schedules/the_desk_reads_whole_chains/1-1582915-0.sched cargo nextest run -E 'test(=the_desk_reads_whole_chains)'
        chain[999]: expected == 1240, got 0
      keep:     .set("cluster.threads.seed", 0x1_u64)
      (recorded end: Panicked at point 43)
```

The replay repeats every machine: the order of the threads, what each link did, and how far each clock
was off. The variables of [Finding races](10-finding-races.md#run-it-again) work too. To keep the seed in
the test, paste what the report says after `keep:`.

## The steps

The test's thread is on no machine, so it has no clock of its own. `c.sleep(55 * MS)` is how it lets
time pass: all machines go on for 55 ms. To *measure* time, read the clock of a machine,
`c.machine("desk").world().clock()`. When the steps return, the programs that still run are killed, here
the feed.

| Call | Does |
|---|---|
| `c.start(machine, name, main)` | starts a program, and answers a handle on it |
| `program.wait()`, `value()`, `ended()` | how it ended; what it returned; whether it has ended |
| `c.sleep(time)` | lets time pass for all machines |
| `c.wait_until_listening(address, within)` | waits until a program takes calls there |
| `c.machine(name)` | one machine: `world()`, `address()`, `at(port)`, `address_of(other)`, `addresses_of(other)` |
| `c.journal()` | what every machine did, in one order |

## UDP between machines

The numbered quotes of [Network links](12-network-links.md#the-program) need no change to go from
machine to machine. `datagram: { loss: 10% }` on the switch loses some, and the test sets it over the
same document:

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 148-165 -->
```rust
fn the_desk_counts_the_datagrams_that_are_lost() {
    let lossy = Cluster::from_yaml(TRIO).set("cluster.links[0].datagram.loss", "10%");
    lossy.each_seed(|c| {
        let [feed, desk] = ["feed", "desk"].map(|m| c.machine(m).at(7000));
        let hears = c.start("desk", "main", move |w| {
            let heard = Receiver::new(&w, desk).expect("bound").listen_for(50 * MS).expect("heard");
            // The last ones may be lost too, and no later number tells of them.
            expect(&(heard.came + heard.missed)).le(20);
            expect(&heard.price).eq(1240 + heard.came + heard.missed - 1);
        });
        c.wait_until_listening(desk, 5 * MS);
        c.start("feed", "main", move |w| {
            let mut feed = Sender::new(&w, feed, desk)?;
            (1240..1260).try_for_each(|price| feed.send(price))
        });
        hears.wait();
    });
}
```

A datagram is lost and stays lost. Under TCP, `loss:` on the link costs time and no bytes: the sender
sends them again.

## Each machine has its own clock

Two real clocks never agree. Each runs a little fast or slow, its *drift*, and shows another date. A
quarter of a second between two machines is nothing unusual, and 100 ppm of drift, a hundred millionths,
is 8.6 seconds a day.

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 167-175 -->
```rust
/// As [`TRIO`], with a feed whose date is 300 ms ahead and whose clock is up to 100 ppm off.
const BAD_CLOCK: &str = "
cluster:
  machines:
    feed: { clock: { drift: [-100ppm, 100ppm], wall: { offset: { ahead: 300ms } } } }
    desk: {}
  links: [ { cable: [feed, desk] } ]
  threads: { seeds: 50 }
";
```

`drift: [-100ppm, 100ppm]` is a range, and the seed draws one value for each run. `40ppm` is one value,
and `0.5ppm` may be written too. `wall: { steps: [ { at: 2s, back: 200ms } ] }` steps the date during the
run, as a time server does. Two machines that declare no clock have the same, perfect one.

<!-- file: tests/runner/fixtures/desk/tests/machines.rs lines 178-188 -->
```rust
fn two_clocks_never_agree() {
    Cluster::from_yaml(BAD_CLOCK).each_seed(|c| {
        let [feed, desk] = ["feed", "desk"].map(|m| c.machine(m).world().clock());
        let began = (feed.now(), desk.now());
        c.sleep(Duration::from_secs(10));
        let passed = (feed.now() - began.0, desk.now() - began.1);
        expect(&passed.0.abs_diff(passed.1)).le(MS);
        let dates = feed.wall_now().saturating_since(desk.wall_now());
        expect(&dates.abs_diff(300 * MS)).le(MS);
    });
}
```

<!-- diagram -->
```text
   feed's clock    now()  ├──────────── 10.0007 s ─────────────┤     date  +300.7 ms
   desk's clock    now()  ├──────────── 10 s ──────────────────┤     date   0
                          ▲ the same 10 seconds, as each measures them
```

So a desk that subtracts the date in a feed's message from its own date does not learn how old the
message is. Measure on one clock: the desk's program takes both its instants from its own.

## The limits that matter

- **The sender does not slow down.** Real TCP sends less when packets are lost: *congestion control*.
  The simulated one always sends as much as the receiver has room for, up to 64 KiB. On a link with
  `bandwidth:` and a `queue:` shorter than that, the end of each burst is lost and sent again after
  200 ms or more, which looks like a very slow line. Give the queue 128 KiB, and measure no throughput.
- **IPv4 only** between machines.

## Next

[Faults between machines](15-faults-between-machines.md): kill, cut, pause, and take the power away.
