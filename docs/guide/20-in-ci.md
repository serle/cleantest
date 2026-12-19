# In CI

A CI server runs your tests after every push, on a machine that is not yours. Two things matter
there: a test that could not run must not look like one that passed, and a failure must be one that
you can run again at home. This page sets up both on GitHub.

<!-- diagram -->
```text
   push ──► GitHub runs the workflow
              │
              ├── cargo nextest run --profile ci       fewer seeds, every test, no retries
              │        │
              │        ├── all pass ──► cargo cleantest coverage
              │        │
              │        └── a seed fails ──► target/cleantest/schedules/ kept as an artifact
              │                                          │
   at home  ◄─┴──────────── download it ─────────────────┘
      CLEANTEST_REPLAY=<the file>   the same order of threads, under your debugger
```

## The nextest file

[nextest](https://nexte.st) runs each test in a process of its own. `.config/nextest.toml` holds its
settings:

<!-- file: tests/runner/fixtures/desk/.config/nextest.toml -->
```toml
# A test still running after 30 s is named as slow; after four such periods it is ended and fails.
[profile.default]
slow-timeout = { period = "30s", terminate-after = 4 }

# In CI one failure does not stop the rest, and a test that fails is not tried again.
[profile.ci]
fail-fast = false
retries = 0
```

- **The slow limit** ends a test that hangs, and names it: one still running after four 30 s periods.
  Without one, a test that waits for something
  that never comes holds the server until GitHub stops the job.
- **No retries.** A retry turns a race into a pass. A test of a world gives the same answer each time,
  so there is nothing to try again.

`cargo nextest run` uses the first profile, and `--profile ci` the second.

cleantest's own file shows two more habits. A *tag* is a module: the tests in `mod shm` share
`/dev/shm`, and run one at a time. A test that is slow by design sits in `mod slow`, which gets four
120 s periods.

<!-- file: .config/nextest.toml -->
```toml
# The snippet the README ships: tags are name segments, so filters match real names.
[test-groups]
shm = { max-threads = 1 }

[[profile.default.overrides]]
filter = 'test(/(^|::)shm::/)'
test-group = 'shm'

[[profile.default.overrides]]
filter = 'test(/(^|::)hardware::/)'
retries = 2
flaky-result = "fail"

# A test that is slow by design (a pack's populate tests) gets a longer limit.
[[profile.default.overrides]]
filter = 'test(/(^|::)slow::/)'
slow-timeout = { period = "120s", terminate-after = 4 }

[profile.default]
slow-timeout = { period = "30s", terminate-after = 4 }

# CI runs every test even after a failure or a timeout: `cargo nextest run --profile ci`.
[profile.ci]
fail-fast = false
```

## Fewer seeds

Each push waits for the sweeps. `CLEANTEST_SEEDS=50` makes them shorter: no sweep runs more than 50
seeds, whatever number its test gives. Each sweep it shortens says so in the test's output:

<!-- output: `CLEANTEST_SEEDS=50`, one test, part of what it printed, `tests/runner/fixtures/desk/captures/capped.txt` -->
```text
$ CLEANTEST_SEEDS=50 cargo nextest run --no-capture -E 'test(=every_contract_is_counted_when_the_add_is_one_step)'
cleantest: every_contract_is_counted_when_the_add_is_one_step: CLEANTEST_SEEDS=50 caps its 500 seeds at 50
test every_contract_is_counted_when_the_add_is_one_step ... ok
```

A nightly job leaves the variable out, and runs every seed the tests ask for.

The simulator built with `opt-level = 1` makes every sweep quicker, here and at home:
[How many seeds](10-finding-races.md#how-many-seeds) has the two lines for your `Cargo.toml`.

## The workflow

This is a whole `.github/workflows/ci.yml`:

<!-- file: tests/runner/fixtures/desk/.github/workflows/ci.yml -->
```yaml
name: ci

on:
  push:
    branches: [main]
  pull_request:

jobs:
  test:
    runs-on: ubuntu-26.04
    env:
      # A test that finds its hardware missing fails here, where it would be skipped on a laptop.
      CLEANTEST_SKIPS: fail
      # Every push waits for the sweeps: each runs at most 50 seeds here.
      CLEANTEST_SEEDS: 50
    steps:
      - uses: actions/checkout@v5
      - uses: taiki-e/install-action@v2
        with:
          tool: cargo-nextest
      - run: cargo nextest run --profile ci
      - name: Keep the schedules of the seeds that failed
        if: failure()
        uses: actions/upload-artifact@v4
        with:
          name: schedules
          path: target/cleantest/schedules/
          if-no-files-found: ignore
      - run: cargo install --git https://github.com/serle/cleantest cargo-cleantest
      - run: cargo cleantest coverage
```

The runner must have Linux 7.0 or later. Here is the test step, run by hand on the project of this guide:

<!-- output: the command a workflow runs, `tests/runner/fixtures/desk/captures/ci.txt` -->
```text
$ CLEANTEST_SKIPS=fail CLEANTEST_SEEDS=50 cargo nextest run --profile ci
    Starting 10 tests across 7 binaries (6 tests skipped)
        PASS [   0.006s] ( 1/10) desk::machine a_machine_short_of_memory_gives_fewer_huge_pages_and_no_error
        PASS [   0.006s] ( 2/10) desk::machine a_user_with_no_right_to_them_is_refused
        PASS [   0.007s] ( 3/10) desk::processes a_feed_killed_half_way_leaves_no_wrong_quote
        PASS [   0.014s] ( 4/10) desk::sweeps a_crash_at_any_step_leaves_a_whole_quote
        PASS [   0.016s] ( 5/10) desk::processes a_reader_is_told_of_a_quote_half_written
        PASS [   0.027s] ( 6/10) desk::sweeps a_step_that_fails_leaves_a_whole_quote
        PASS [   0.043s] ( 7/10) desk::race every_contract_is_counted_when_the_add_is_one_step
        PASS [   0.063s] ( 8/10) desk::processes whatever_the_order_and_wherever_the_feed_dies_a_quote_is_whole_or_none
        PASS [   0.080s] ( 9/10) desk::links quotes_sent_while_the_cable_is_cut_are_missed_and_counted
        PASS [   0.099s] (10/10) desk::links a_lossy_cable_never_makes_the_counts_disagree
────────────
     Summary [   0.100s] 10 tests run: 10 passed, 6 skipped
```

## Skip a test

A test for an FPGA card cannot run where there is none. It returns `skip(why)`. A scenario says
`requires: [fpga]`, and the type says how to find out:

<!-- file: tests/runner/runner-tests/tests/guide_skip.rs -->
```rust
//! In code, `return skip(..)`; in a scenario, `requires:` a capability the
//! type declares.
use std::path::Path;

use cleantest::{Capability, prelude::*};
use serde::Deserialize;

const FPGA: Capability = Capability::probed("fpga", || Path::new("/dev/xdma0_user").exists());

#[derive(Deserialize, Report)]
struct Pricer {
    priced: u32,
}

#[sut(capabilities = [FPGA])]
impl Pricer {
    #[verb]
    pub fn price(&mut self) {
        self.priced += 1;
    }
}

#[test]
fn an_spx_price_on_the_fpga() {
    if !FPGA.is_present() {
        return skip("no FPGA card on this host");
    }
    let mut p = Pricer { priced: 0 };
    p.price();
    expect(&p.priced).eq(1);
}

#[test]
fn a_scenario_that_needs_the_fpga() {
    Pricer::scenario("sut: { priced: 0 }\nrequires: [fpga]\nsteps: [ price ]\nexpect: { priced: 1 }").run();
}
```

Rust's test harness has no word for "skipped" once a test has started, so the test passes:

<!-- output: `cargo nextest run -p runner-tests -E 'test(/^guide_skip::/)'` on a machine without an FPGA card, `tests/runner/runner-tests/tests/captures/skip.txt` -->
```text
   PASS [   0.003s] (1/2) runner-tests::runner guide_skip::an_spx_price_on_the_fpga
   PASS [   0.003s] (2/2) runner-tests::runner guide_skip::a_scenario_that_needs_the_fpga
Summary [   0.004s] 2 tests run: 2 passed, 769 skipped
```

(The "769 skipped" in that line are the tests that the filter left out.) The truth is in a file,
`target/cleantest/skips/<run>.tsv`, with a line for each:

<!-- output: the newest file in `target/cleantest/skips/` after that run, `tests/runner/runner-tests/tests/captures/skip_ledger.txt` -->
```text
runner-tests::runner	guide_skip::an_spx_price_on_the_fpga	skip	no FPGA card on this host
runner-tests::runner	guide_skip::a_scenario_that_needs_the_fpga	requires	requires fpga, which this host lacks
```

On a server nobody reads that file. `CLEANTEST_SKIPS=fail` makes each skip a failure:

<!-- output: the same with `CLEANTEST_SKIPS=fail`, part of what it printed, `tests/runner/runner-tests/tests/captures/skip_fail.txt` -->
```text
    FAIL [   0.003s] (1/2) runner-tests::runner guide_skip::an_spx_price_on_the_fpga
guide_skip::an_spx_price_on_the_fpga: skipped (no FPGA card on this host), and CLEANTEST_SKIPS=fail
    FAIL [   0.004s] (2/2) runner-tests::runner guide_skip::a_scenario_that_needs_the_fpga
guide_skip::a_scenario_that_needs_the_fpga: skipped (requires fpga, which this host lacks), and CLEANTEST_SKIPS=fail
 Summary [   0.005s] 2 tests run: 0 passed, 2 failed, 769 skipped
```

So every test that the job runs must be able to run there. Put the tests that need a card in
`mod hardware`, and leave them out by name where there is no card:

<!-- diagram -->
```text
   the hosted job         cargo nextest run --profile ci -E 'not test(/(^|::)hardware::/)'
   the machine with one   cargo nextest run --profile ci
                          both with CLEANTEST_SKIPS=fail: what runs, must run
```

## A failure, at home

Open the run on GitHub and download the artifact `schedules`. It has a folder for each test, with a
file for each seed that failed. Check out the same commit, and name the file and the test:

<!-- output: the command, as it was run, `tests/runner/fixtures/desk/captures/replay.txt` -->
```text
$ CLEANTEST_REPLAY=/work/desk/target/cleantest/schedules/every_contract_is_counted/9-1376693-0.sched cargo nextest run -E 'test(=every_contract_is_counted)'
```

<!-- output: part of what it printed, `tests/runner/fixtures/desk/captures/replay.txt` -->
```text
    FAIL [   0.004s] (1/1) desk::race every_contract_is_counted
cleantest: every_contract_is_counted failed (seed 0x9, strategy random, point 13)
    fills.total(): expected == 20, got 10
 Summary [   0.005s] 1 test run: 0 passed, 1 failed, 15 skipped
```

A schedule fits the build that made it. If your compiler or your profile differs from the server's,
the replay says that it does not fit. Then take the seed from the log: `CLEANTEST_SEED=0x9`.

## Coverage

The last steps of the workflow print which named points no test reached ([Faults](09-faults.md#what-the-sweeps-covered)):

<!-- output: after the tests, `tests/runner/fixtures/desk/captures/coverage.txt` -->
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

It prints and does not fail. Read it when you add a site.

## Next

[Catalogues](21-catalogues.md): for a library that binds its own C functions.
