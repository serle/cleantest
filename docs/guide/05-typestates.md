# Typestates

A *typestate* is a type that changes as it is used, so that the compiler refuses a step made too
early. A probe that has not been calibrated has no `read`. Reading one is not a bug to test for: it
does not compile.

<!-- diagram -->
```text
   Probe<Raw> ───calibrate───► Probe<Calibrated>
                          ▲        │
                          └────────┘
                     read, offset, trim, zero

   AnyProbe   =   Raw(Probe<Raw>)   |   Calibrated(Probe<Calibrated>)
   what a scenario drives: one type that holds the probe in whichever state it is
```

A script is data, and data has no Rust type that changes from line to line. So `#[sut(states = ..)]`
writes an enum with a variant for each state, and checks every script against the states before it
runs a step.

## One state parameter

`Probe<S>` has one state parameter, `S`. `Probe<Raw>` can only `calibrate`, which takes it and
returns a `Probe<Calibrated>`. That one can `read`, `trim` and `zero`. Three attributes make it
scriptable:

- `#[sut(states = [Raw, Calibrated])]` on the struct lists the states, the start first;
- `#[sut(state)]` goes on each `impl` block that has steps;
- `#[verb]` goes on each step.

<!-- file: tests/runner/fixtures/programs/src/probe.rs -->
```rust
//! A typestate probe: calibrate, then read.
use core::marker::PhantomData;

use cleantest_contract::{Detail, Report, invariants, sut, verb};
use serde::Deserialize;
use thiserror::Error;

/// Uncalibrated.
#[derive(Debug)]
pub enum Raw {}
/// Calibrated.
#[derive(Debug)]
pub enum Calibrated {}

/// A probe in state `S`.
#[sut(states = [Raw, Calibrated])] // the first is the start; writes `AnyProbe`
#[derive(Debug, Deserialize, Report)]
pub struct Probe<S> {
    sensor: String,
    offset: f64,
    #[serde(skip)]
    _s: PhantomData<S>,
}
#[sut(state)]
impl Probe<Raw> {
    /// Creates an uncalibrated probe.
    #[must_use]
    pub fn new(sensor: &str, offset: f64) -> Self {
        Self {
            sensor: sensor.to_owned(),
            offset,
            _s: PhantomData,
        }
    }
    /// Calibrates the probe, which changes its type.
    #[must_use]
    #[verb]
    pub fn calibrate(self, delta: f64) -> Probe<Calibrated> {
        Probe {
            sensor: self.sensor,
            offset: self.offset + delta,
            _s: PhantomData,
        }
    }
}
#[sut(state)]
impl Probe<Calibrated> {
    /// Returns a reading that borrows the probe.
    #[must_use]
    #[verb]
    pub fn read(&self, raw: f64) -> Reading<'_> {
        Reading {
            sensor: &self.sensor,
            celsius: raw + self.offset,
        }
    }
    /// Returns the offset.
    #[must_use]
    #[verb]
    pub fn offset(&self) -> f64 {
        self.offset
    }
    /// Zeroes the offset (a step of no argument).
    #[verb]
    pub fn zero(&mut self) {
        self.offset = 0.0;
    }
    /// Trims the offset by a small `delta` and returns the new offset; a trim larger than
    /// [`TRIM_LIMIT`] is refused (that is a recalibration, not a trim).
    ///
    /// # Errors
    ///
    /// [`TrimRefused::TooLarge`] when `|delta|` exceeds the limit; the offset is unchanged.
    #[verb]
    pub fn trim(&mut self, delta: f64) -> Result<f64, TrimRefused> {
        if delta.abs() > TRIM_LIMIT {
            return Err(TrimRefused::TooLarge { delta, limit: TRIM_LIMIT });
        }
        self.offset += delta;
        Ok(self.offset)
    }
}

/// The largest trim a calibrated probe accepts, in degrees.
pub const TRIM_LIMIT: f64 = 1.0;

/// Why a trim was refused.
#[derive(Debug, Error, Report)]
#[non_exhaustive]
pub enum TrimRefused {
    /// The trim is larger than the limit.
    #[error("a trim of {delta} is larger than the limit, {limit}")]
    TooLarge {
        /// The trim asked for.
        delta: f64,
        /// The largest trim accepted.
        limit: f64,
    },
}
/// A reading borrowing its probe.
#[derive(Debug, Report)]
pub struct Reading<'p> {
    sensor: &'p str,
    celsius: f64,
}
impl Reading<'_> {
    /// Returns the corrected temperature.
    #[must_use]
    pub fn celsius(&self) -> f64 {
        self.celsius
    }
}

/// Every state's offset is a number.
fn offset_is_finite<S>(p: &Probe<S>, why: Detail<'_>) -> bool {
    let ok = p.offset.is_finite();
    if !ok {
        write!(why, "offset {}", p.offset);
    }
    ok
}
invariants!(impl<S> Probe<S>: offset_is_finite);
```

The attribute on the struct writes the enum `AnyProbe`, which holds the probe in whichever state it
is. (`any = Name` gives the enum another name.) A scenario drives the enum:

<!-- file: tests/runner/runner-tests/tests/guide_typestate.rs -->
```rust
//! `Probe<Raw>` becomes `Probe<Calibrated>`, and the steps are
//! still data. `#[sut(states = [Raw, Calibrated])]` on the struct writes `AnyProbe`, the probe in
//! either state; `#[sut(state)]` on each state's impl block makes its `#[verb]` methods that
//! state's verbs.
use cleantest::prelude::*;
use programs::probe::AnyProbe;

#[test]
fn a_probe_calibrates_then_reads() {
    AnyProbe::scenario(
        r"
        sut: { sensor: t1, offset: -0.5 }
        steps:
          - calibrate: 0.25
          - trim: 2.0
            expect_error: { TooLarge: { delta: 2.0, limit: 1.0 } }
          - read: 72.0
            out: { sensor: t1, celsius: 71.75 }
          - zero
        expect: { state: Calibrated, sensor: t1, offset: 0.0 }
        ",
    )
    .run();
}
```

A check has one key more than the fields: `state:`, the state the value must be in.

cleantest goes through the script once before it runs anything. If a step does not exist in the
state that the script has reached, the scenario does not load:

<!-- output: the test's stderr under nextest for `read` before `calibrate`, captured in `tests/runner/runner-tests/tests/goldens/typestate_walk.txt` -->
```text
thread 'goldens::typestate_walk' failed at tests/runner/runner-tests/tests/goldens.rs:265:6:
---- goldens::typestate_walk (tests/runner/runner-tests/tests/goldens.rs:257 (inline)) ----
failed: the scenario did not load
  at steps[0] `read`: `read` is not a verb of state Raw (reached by the start); it is a verb of Calibrated
reproduce: cargo nextest run -p runner-tests -E 'binary_id(runner-tests::runner) & test(=goldens::typestate_walk)'
```

What a step does to the state comes from its signature:

| The method | The step |
|---|---|
| `fn(self) -> Probe<Next>` | moves the value to `Next` |
| `fn(&self, ..)`, `fn(&mut self, ..)` | leaves the state as it is; what it returns is the step's `out:` |
| `fn(self) -> Result<Probe<Next>, (Self, E)>` | moves the value to `Next`; on an error, the value is back where it was |
| `fn(self) -> Result<Probe<Next>, E>` | moves the value to `Next`; on an error, the value is gone |
| `fn(self) -> T`, where `T` is no state | ends the value: its report is now `{ state: Gone, by: release }`, with the name of the step |

An error type of your own can hand the value back too. It implements `GiveBack`, whose one method
returns the value, if there is one, and the error without it.

A step cannot return a state inside something else, such as an `Option<Probe<On>>`: the script could
not tell where the value went. It does not compile.

A probe built in code goes in with `.with_sut(probe)`, in whichever state it is.

If a step is an `async fn`, say so on the struct, `#[sut(states = [..], awaited)]`, and run the
scenario with `.run().await`. The compiler tells you if you forget:

<!-- output: rustc on a probe whose settle is an async fn and whose struct has no awaited key (the compile-fail fixture async_unawaited.rs), `tests/contract/contract-tests/tests/compile_fail/async_unawaited.stderr` -->
```text
error[E0277]: an `async fn` verb of `Probe<Calibrated>`, whose typestate is not awaited
  --> tests/compile_fail/async_unawaited.rs:11:52
   |
11 | #[sut(state)] impl Probe<Calibrated> { #[verb] pub async fn settle(&mut self) { self.offset = 0.0; } }
   |                                                    ^^^^^ an awaited verb
   |
help: the trait `AwaitedMachine` is not implemented for `Probe<Calibrated>`
  --> tests/compile_fail/async_unawaited.rs:8:1
   |
 8 | pub struct Probe<S> { offset: f64, _s: PhantomData<S> }
   | ^^^^^^^^^^^^^^^^^^^
   = note: add `awaited` to the struct's `#[sut(states ..)]`: its scenarios then run with `.run().await`
```

## Several parameters

A type can have more than one state parameter, and parameters that are no state. This block of
memory has three. `S` is how far it has been set up, in eight stages. `A` is who holds it: its
owner, a sharer or a reader. Both are states. `K` is the kind of memory, such as `Anon`, which is
ordinary memory, or `Hugetlb`, which is huge pages. It is no state, because no step changes it:

<!-- file: tests/runner/fixtures/programs/src/block/mod.rs lines 129-146 -->
```rust
/// Bytes of kind `K` at stage `S`, held by `A`. A scenario scripts the kinds it lists, each
/// at its concrete type, so every block below is found for each, `where` bounds included.
#[sut(
    states(S = [Reserved, Placed, Populated, Reachable, Primed, Live, Quiesced, Mapped], A = [Owner, Sharer, Reader]),
    kinds(K = [Anon, Hugetlb, Memfd, #[cfg(feature = "device")] Device]),
)]
#[derive(Debug, Report)]
pub struct Block<K: Kind, S, A = Owner> {
    kind: K,
    len: usize,
    name: Option<String>,
    head: Head,
    #[report(skip)]
    fail_at: Option<Stage>,
    #[report(skip)]
    taken: Vec<String>,
    _s: PhantomData<fn() -> (S, A)>,
}
```

`states(..)` lists the values of each state parameter, the first being the start. `kinds(..)` lists
the kinds that a scenario may name.

This is the `impl` block of one stage. Its error, `StageError`, hands the block back:

<!-- file: tests/runner/fixtures/programs/src/block/stages.rs lines 77-89 -->
```rust
#[sut(state)]
impl<K: Kind> Block<K, Placed> {
    /// Faults every page in.
    ///
    /// # Errors
    ///
    /// [`AllocError::HugePagesUnavailable`] on hugetlb, [`AllocError::Os`] otherwise; the block
    /// comes back.
    #[verb]
    pub fn populate(self) -> Result<Block<K, Populated>, StageError<K, Placed>> {
        self.advance(Stage::Populate)
    }
}
```

The YAML cannot choose a Rust type, so the test names the kind: `AnyBlock::<Hugetlb>::scenario(..)`.
In this type, `sut:` is the plan of the block, and `fail_at: Populate` makes that stage fail once.
The test shows that the block comes back and that the stage can be tried again:

<!-- file: tests/runner/runner-tests/tests/guide_typestate_block.rs -->
```rust
//! A memory library's `Block<K, S, A>`, its stage `S` and its
//! holder `A` the state, its kind `K` fixed. A refused stage hands the block back, so the next
//! step retries it; `release` takes the block, and its report is the step's output.
use cleantest::prelude::*;
use programs::block::{AnyBlock, Hugetlb};

#[test]
fn a_refused_populate_is_retried_then_the_block_is_released() {
    AnyBlock::<Hugetlb>::scenario(
        r"
        sut: { len: 4194304, fail_at: Populate }
        steps:
          - place
          - populate:
            expect_error: { HugePagesUnavailable: { need: 2 } }
          - populate
          - reach
          - prime_zeroed
          - quiesce
          - release:
            out: { zeroed: false, len: 4194304 }
        expect: { state: Gone, by: release }
        ",
    )
    .run();
}
```

Two details matter when you mark such a type:

- **How a state is called.** By its values, without those that are the default in the struct.
  `A = Owner` is a default here, so `Block<K, Reserved, Owner>` is `Reserved`, and
  `Block<K, Mapped, Reader>` is `MappedReader`.
- **Two blocks for one state.** If two `impl` blocks of the same type have steps, number the second
  and later ones: `#[sut(state, part = 2)]`, up to 8. The macro sees one block at a time, and the
  number is how the blocks are found.

## Next

[The world](06-the-world.md): the machine a test runs in.
