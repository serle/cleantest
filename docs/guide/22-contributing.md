# Contributing

This page is for work on cleantest itself: where things are, how to check a change, and what every
change must keep.

## Set up

You need Linux 7.0 or later, the Rust version in `rust-toolchain.toml` (rustup installs it) and
[cargo-nextest](https://nexte.st).

<!-- diagram -->
```text
   git clone https://github.com/serle/cleantest
   cd cleantest
   cargo nextest run -p cleantest                    one crate
   cargo nextest run --workspace --all-features      everything, as CI does
```

No card is needed. Every test of a device runs on the simulated one. The same cases can run on a real
card, when you name it in an environment variable; they are skipped otherwise.

## Where things are

A crate may use the crates below it, and never one above:

<!-- diagram -->
```text
   bins        cargo-cleantest                          the command
      │
   families    cleantest-sim-ibverbs, -cuda, -nvml, …   one crate for each family of devices
      │
   runner      cleantest                                expect, Scenario, sweeps, generate
      │
   contract    cleantest-contract                       what a library depends on
               cleantest-sim                            SimWorld: the simulated machine
               cleantest-report, -machine, -process, -conformance
      │
   macros      cleantest-macros                         #[sut], #[verb], Report, …

   xtask       the checks (below)          tests/<tier>/   test programs, and the samples they test
```

`cargo xtask layercheck` holds the order. The samples of this guide are in `tests/runner/fixtures/`:
`programs` has the order book, the gateway and others, and `desk` the options desk.

## The checks

A check is a *lane* of `cargo xtask`. `cargo xtask --help` lists them. These you will meet first:

| Lane | Holds |
|---|---|
| `fmt`, `clippy` | format and lints |
| `file-length` | no Rust file is longer than 750 lines |
| `layercheck` | the order above |
| `prod-graph` | a production build has no YAML parser and nothing simulated |
| `must-fail` | code that must not compile does not, with the message we want |
| `goldens` | each kind of failure prints the report we want |
| `readme-sync` | this guide shows what is in the repository |

`cargo xtask ci` runs all that CI does.

## Change the guide

Every program and every output in the README and the guide is a copy of a file that the tests run or
that a run wrote. A comment above each block names the file:

<!-- diagram -->
```text
   <!-- file: tests/runner/…/guide_first.rs -->          the block is that file, or some lines of it
   <!-- output: how it was made, `…/captures/race.txt` --> the lines are in that file, in this order
   <!-- diagram -->                                      a drawing, at most 100 columns wide
```

Change the file first, then the block. `cargo xtask readme-sync` compares them, and follows every link
between pages. A new page needs a line in `docs/README.md`.

## Change a simulated card

What a simulated card does comes from a measurement of the real one, not from its manual alone. Add a
conformance case: a test that is written once and run against both. If you do not have the card, say
so in the pull request, and a maintainer will run the case.

## Send a change

- One change in one pull request, with the test that fails without it.
- An error is a type with a message that says what to do. Look at the messages near yours.
- A function says what it does in one sentence, and `unsafe` says why it is sound.
