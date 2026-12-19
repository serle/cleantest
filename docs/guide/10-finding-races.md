# Finding races

A *race* is a bug that depends on which thread moves first. A test of threads on a real machine runs
them in one order out of many, usually the same one, and passes. This page runs them in hundreds of
orders, and brings back the one that failed.

## The bug

Two threads add the contracts they bought to one count:

<!-- file: tests/runner/fixtures/desk/src/racy_fills.rs lines 21-25 -->
```rust
    /// Adds the contracts of one fill.
    pub fn add(&self, contracts: u32) {
        let so_far = self.contracts.load(SeqCst);
        self.contracts.store(so_far + contracts, SeqCst);
    }
```

<!-- diagram -->
```text
   an order that works                        an order that loses a fill

   filler-a        filler-b     count         filler-a        filler-b     count
   load  → 0                      0           load  → 0                      0
   store 10                      10                           load  → 0      0
                   load  → 10    10           store 10                      10
                   store 20      20                           store 10      10   ◄── 20 expected
```

The threads' steps must fall between each other to show it. On a real machine they are a few
nanoseconds long, so they almost never do.

## One thread at a time, in an order drawn from a number

In a *scheduled run* the threads are real threads, but only one of them moves at a time. Each time a
thread calls the world, it stops, and cleantest chooses who moves next. Such a place is a *scheduling
point*. The choice is drawn from the *seed*, a number: the same seed makes the same choices.

<!-- diagram -->
```text
   a seed ──► draws ──►  b   a   a   b   a  …       who moves at each scheduling point
                         │   │   │   │   │
   main       ░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░        ░ waits, █ moves
   filler-a   ░░░░░░░████████░░░░████               never two █ in one column
   filler-b   ███████░░░░░░░░████░░░░
                  ▲       ▲      ▲
                  └───────┴──────┴── each is a call through the world:
                                     a load, a store, a lock, a read of the clock, a send
```

`SimWorld::each_seed(200, ..)` does it for seeds 1 to 200, each in a new world. That is a *sweep*:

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

Everything in the body goes through `w`: the threads are started with `w.threads().spawn(..)`, and
`Fills` takes its atomic from the world's type. What does not go through the world is no scheduling
point, so two plain `std` atomics are never seen out of order.

The body is a plain function. It cannot capture a variable of the test, because each run must start
from nothing.

## Read the failure

<!-- output: part of what the run printed, `tests/runner/fixtures/desk/captures/race.txt` -->
```text
$ cargo nextest run -E 'test(=every_contract_is_counted)'
    cleantest: every_contract_is_counted failed (seed 0x9, strategy random, point 13)
      the steps failed at tests/race.rs:20:9:
      ---- every_contract_is_counted (tests/race.rs:20 (inline)) ----
      failed: a value differs from its expectation
        fills.total(): expected == 20, got 10

      schedule: /work/desk/target/cleantest/schedules/every_contract_is_counted/9-1376693-0.sched
      replay:   CLEANTEST_REPLAY=/work/desk/target/cleantest/schedules/every_contract_is_counted/9-1376693-0.sched cargo nextest run -p desk -E 'binary_id(desk::race) & test(=every_contract_is_counted)'
```

- `seed 0x9` is the run that failed: the ninth. `point 13` is how many choices it had made.
- The lines below are the check's own report.
- `schedule:` is a file with every choice of the run.
- `replay:` is a command that makes those choices again.

## Run it again

<!-- output: the test run again with the schedule, part of what it printed, `tests/runner/fixtures/desk/captures/replay.txt` -->
```text
$ CLEANTEST_REPLAY=/work/desk/target/cleantest/schedules/every_contract_is_counted/9-1376693-0.sched cargo nextest run -E 'test(=every_contract_is_counted)'
        FAIL [   0.004s] (1/1) desk::race every_contract_is_counted
    cleantest: every_contract_is_counted failed (seed 0x9, strategy random, point 13)
        fills.total(): expected == 20, got 10
      (recorded end: Panicked at point 13)
```

Only that run happens, and it ends as it was recorded to end. Add a `println!`, or run it under a
debugger: the order of the threads does not change.

<!-- diagram -->
```text
                      ┌────────────► CLEANTEST_REPLAY=<file>   the exact run, for this build
   a failing seed ────┤
                      └────────────► CLEANTEST_SEED=0x9        that seed, also after you change
                                                               the code
```

A schedule belongs to the test and the build that recorded it. Change the program, and the choices no
longer fit. The seed still works, but after a change it may give another order. So when you have
fixed a race, run the whole sweep, not only the seed that failed.

Name one test when you replay a schedule. nextest runs each test in a process of its own, and a process
whose sweeps do not take the replay fails, so that a wrong name is noticed. `CLEANTEST_SEED` may be
set for a whole suite: every sweep runs that one seed, and a test without a sweep runs as always.

## Deadlocks

Two threads each hold a lock and wait for the other's. No thread can move, and in a scheduled run
cleantest knows it at once. There is no timeout to wait for:

<!-- file: tests/runner/fixtures/desk/tests/deadlock.rs lines 9-32 -->
```rust
#[test]
fn both_books_are_updated() {
    SimWorld::each_seed(200, |w| {
        let calls = Arc::new(w.threads().mutex(0_u32));
        let puts = Arc::new(w.threads().mutex(0_u32));
        let hedger = {
            let (w, calls, puts) = (w.clone(), Arc::clone(&calls), Arc::clone(&puts));
            move || {
                let mut first = w.threads().lock_by(&puts, Timestamp::MAX).expect("no deadline");
                let mut second = w.threads().lock_by(&calls, Timestamp::MAX).expect("no deadline");
                *first += 1;
                *second += 1;
            }
        };
        let mut hedger = w.threads().spawn("hedger", hedger).expect("a thread");
        {
            let mut first = w.threads().lock_by(&calls, Timestamp::MAX).expect("no deadline");
            let mut second = w.threads().lock_by(&puts, Timestamp::MAX).expect("no deadline");
            *first += 1;
            *second += 1;
        }
        w.threads().join_by(&mut hedger, Timestamp::MAX).expect("joined").expect("in time").expect("no panic");
    });
}
```

<!-- output: part of what the run printed, `tests/runner/fixtures/desk/captures/deadlock.txt` -->
```text
cleantest: both_books_are_updated failed (seed 0x1, strategy random, point 7)
  deadlock: no thread is runnable and nothing is pending
    `main`: in `threads.lock_by`, waiting for mutex #2, held by `hedger` (no deadline before the horizon)
    `hedger`: in `threads.lock_by`, waiting for mutex #1, held by `main` (no deadline before the horizon)
    cycle: `hedger` waits for mutex #1, held by `main` (deadline never); `main` waits for mutex #2, held by `hedger` (deadline never): no wait of it can end
```

The report names each thread, what it waits for and who holds it. `main` is the thread that runs the
body.

## Time in a sweep

A scheduled run has its own clock, and no test waits for it. While any thread can move, time stands
still. When every thread waits, time jumps to the first instant at which one of them can go on.

<!-- diagram -->
```text
   real time      a few microseconds
   ─────────────────────────────────────────────────────────►
   simulated      t+0 ─────────── t+0 ──► jumps to t+1s ─── t+1s ──► …
                  threads move    all of them wait    the one whose sleep is over moves
```

So `sleep_by(now + 1s)` costs no real time, however many seeds there are.

A thread that polls the clock in a loop never waits. cleantest notices that it makes no progress and
moves time on, in steps that grow. Give a spin loop a deadline on the world's clock and it ends.

## In a scenario

A scenario with a world runs under seeds too. `world.threads` says how many:

<!-- diagram -->
```text
   world:
     threads: { seeds: 200 }              200 runs, seeds 1 to 200
     threads: { seed: 0x9 }               this one, always: a regression test

   Scenario::from_yaml(yaml).each_seed(|s| { .. })      steps in Rust
   Fills::scheduled(yaml).run()                         steps in YAML
```

[Network links](12-network-links.md) has a whole one. The other keys of `threads:`:

| Key | Says | Left out |
|---|---|---|
| `cycles:` | `fail`: a cycle of waits fails the run even when a timeout would break it | `note` |
| `wall_limit:` | the real time a whole sweep may take | 60 s |
| `stall_after:` | the real time a thread may compute without calling the world | 10 s |
| `still_after:` | the real time a run may go on while its clock stands still | 60 s |
| `max_unyielding:` | how many scheduling points may pass while the clock stands still | 100,000,000 |

## How many seeds

Each run tries one order, and more runs find rarer orders. The race of this page fell at the ninth
seed. One that needs several rare events in a row can need thousands. Two habits work well:

- **Few on every push, many at night.** Write the number for the night in the test. On a push, set
  `CLEANTEST_SEEDS=50`: no sweep then runs more than 50 seeds, and each one it shortens says so in the
  test's output. The variable never raises a number, and a sweep that names its one seed keeps it.
- **Keep a seed that found something** as its own test, with `seed:` in the YAML.

A run is the simulator's own work, so build that part optimised. Put `[profile.dev.package."*"]` with
`opt-level = 1` in your workspace's `Cargo.toml`. It holds for dependencies only: your own crates stay
unoptimised and quick to rebuild.

## What must hold for a replay

The same seed gives the same run only if nothing outside the world decides anything. These break it:

- a thread started with `std::thread::spawn`, a `std` mutex or channel between threads;
- the real clock, the real random source, the address of an allocation used as a key;
- the order of a `HashMap`, which `std` randomises in each process;
- a `static` that one run changes and the next one reads.

`CLEANTEST_CHECK_DETERMINISM=1` runs every seed twice, and fails at the first one whose two runs
differ. It may be set for a whole suite too.

## What a sweep does not show

- **It is not a proof.** It tries many orders, not all of them. [loom](https://docs.rs/loom) tries all
  of them for a small piece of code, and TLA+ checks a protocol before you write it.
- **Memory orderings are not weakened.** One thread moves at a time, so every thread sees the last
  store. A `Relaxed` that should be `Release` passes here. loom and Miri look for those.
- **It says nothing about speed.**

## Next

[Processes](11-processes.md): the same, for programs that are more than one process.
