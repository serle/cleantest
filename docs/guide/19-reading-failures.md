# Reading failures

A report answers four questions, always in the same order: which test, what differs, what was the
state, and how do I run it again.

## A scenario

This one has two wrong expectations:

<!-- file: tests/runner/runner-tests/tests/guide_failure.rs -->
```rust
//! A scenario with two wrong expectations, run to its report.
use cleantest::prelude::*;
use programs::book::OrderBook;

#[test]
fn a_report_names_every_difference_and_the_state() {
    let failure = OrderBook::scenario(
        r"
        sut: { asks: [[12.10, 2], [12.20, 4]] }
        steps:
          - buy: { qty: 3, limit: 12.20 }
            out: { $len: 1 }
          - buy: { qty: 1, limit: 12.20 }
            out: [{ price: 12.10, .. }]
        ",
    )
    .try_run()
    .unwrap_err();
    println!("{failure}");
    expect(&failure.to_string()).contains_substring("--- sut after steps[0]");
}
```

<!-- output: `cargo nextest run -p runner-tests -E 'test(/^guide_failure::/)' --no-capture`, the report, `tests/runner/runner-tests/tests/captures/failure.txt` -->
```text
---- guide_failure::a_report_names_every_difference_and_the_state (tests/runner/runner-tests/tests/guide_failure.rs:7 (inline)) ----
failed: a value differs from its expectation (and 1 more)
  at steps[0] `buy`: steps[0].out: expected length 1, got 2 items:
      - { price: 12.1, qty: 2, seq: 1 }
      - { price: 12.2, qty: 1, seq: 2 }
  at steps[1] `buy`: steps[1].out[0].price: expected 12.1, got 12.2
--- sut after steps[0]
  bid: 0.0
  ask: 0.0
  asks:
  - - 12.2
    - 3
  fills:
  - price: 12.1
    qty: 2
    seq: 1
  - price: 12.2
    qty: 1
    seq: 2
  seq: 2
reproduce: cargo nextest run -p runner-tests -E 'binary_id(runner-tests::runner) & test(=guide_failure::a_report_names_every_difference_and_the_state)'
```

<!-- diagram -->
```text
   ---- test (file:line) ----                which test, and where its YAML is
   failed: …                                 the first kind of failure (and how many more)
     at steps[0] `buy`: steps[0].out: …      the step, the path into the value, what differs
   --- sut after steps[0]                    the state after the FIRST step that failed
   --- world                                 the calls the program made, with a world (below)
   reproduce: …                              the command that runs this one test
```

All the differences of a run come together. Start at the first one, and at the state under it: the
later ones often follow from it.

A *path* is the way into a value. `steps[1].out[0].price` is the price of the first item of what the
second step returned.

## With a world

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

`journal` is the program's last calls through the world, with the time of each. Did it read the file
you thought? `evidence:` is a folder with the whole journal and the files of the test. It is kept
when the test fails.

Two kinds of failure come only from a world:

| It says | It means |
|---|---|
| a declined call | the program asked for something that the test did not declare ([The world](06-the-world.md#what-a-test-does-not-declare)) |
| a fault that never fired | the program never made that call, or not that often ([Faults](09-faults.md)) |

## With seeds

A sweep's report adds the seed, the schedule and the replay:

<!-- output: part of what a sweep printed, `tests/runner/fixtures/desk/captures/race.txt` -->
```text
cleantest: every_contract_is_counted failed (seed 0x9, strategy random, point 13)
  the steps failed at tests/race.rs:20:9:
  ---- every_contract_is_counted (tests/race.rs:20 (inline)) ----
  failed: a value differs from its expectation
    fills.total(): expected == 20, got 10

  schedule: /work/desk/target/cleantest/schedules/every_contract_is_counted/9-1376693-0.sched
  replay:   CLEANTEST_REPLAY=/work/desk/target/cleantest/schedules/every_contract_is_counted/9-1376693-0.sched cargo nextest run -p desk -E 'binary_id(desk::race) & test(=every_contract_is_counted)'
```

The last line runs that order again.

A run can also be stopped by cleantest itself:

| It says | It means |
|---|---|
| `deadlock` | every thread waits, and nothing can wake one ([Deadlocks](10-finding-races.md#deadlocks)) |
| `made no world call for 10 s` | a thread is blocked on something outside, a `std` mutex say, or it computes for that long |
| `time has not moved for 60 s` | the threads go round in a loop and no one waits on the clock |
| the sweep's wall limit | all the seeds together took more than 60 s: run fewer, or raise `wall_limit:` |

## A child process

`child.wait()` gives one of three values: `exited` with what the function returned, `panicked` with
its message, or `signalled: SIGKILL`. A child that the test expected to stop at a point, and that ended
first, fails `spawn`.

## When the YAML is wrong

A scenario is checked when it is loaded, before any step runs. A misspelt field, step or key fails
there, and the message lists the names that exist.

## Next

[In CI](20-in-ci.md): the same tests on a server, and its failures at home.
