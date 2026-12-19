# Generated tests

The order of steps that breaks a type is often one that nobody thought of. This page lets cleantest
draw the orders, compares each with a simple version of the same type, and cuts a failure down to the
few steps that matter.

Turn the feature on:

<!-- file: tests/runner/runner-tests/tests/guide_generate_manifest.toml -->
```toml
[dev-dependencies]
cleantest = { git = "https://github.com/serle/cleantest", features = ["generate"] }
```

## A model

A *model* is a second implementation that is obviously right, and may be slow. The type here is a
ring: a fixed array whose end joins its start, so that a push after the last slot goes to the first.
Its model is a `VecDeque`.

<!-- diagram -->
```text
                      ┌──► the ring ──► what it returned, and its state ──┐
   push 7, pop, … ────┤                                                   ├─► equal at each step?
                      └──► the model ─► what it returned, and its state ──┘
```

The ring, which names its steps as in [Scripts](04-scripts.md):

<!-- file: tests/runner/runner-tests/tests/against/sample.rs lines 54-84 -->
```rust
#[sut(labels = ["ring.wrapped", "refused.full", "ring.overwrote_live"])]
impl Ring {
    /// Add a value at the back.
    ///
    /// # Errors
    /// [`RingRefused::Full`] when the ring holds `capacity` values.
    #[verb]
    pub fn push(&mut self, value: u32) -> Result<(), RingRefused> {
        if self.len == self.capacity {
            self.reached.push("refused.full");
            return Err(RingRefused::Full);
        }
        if self.head + self.len >= self.capacity {
            self.reached.push("ring.wrapped");
        }
        let at = (self.head + self.len) % self.capacity;
        self.slots[at] = value;
        self.len += 1;
        Ok(())
    }
    /// Take the oldest value out, if any.
    #[verb]
    pub fn pop(&mut self) -> Option<u32> {
        if self.len == 0 {
            return None;
        }
        let v = self.slots[self.head];
        self.head = (self.head + 1) % self.capacity;
        self.len -= 1;
        Some(v)
    }
```

The model takes the same steps. It implements `Sut` by hand, over the ring's own step type:

<!-- file: tests/runner/runner-tests/tests/against/models.rs lines 18-26 -->
```rust
/// The model: a `VecDeque` with a capacity. It reports as the ring does.
#[derive(Debug, Deserialize, Report)]
#[serde(from = "Cfg")]
pub struct Reference {
    capacity: usize,
    len: usize,
    #[report(skip)]
    q: VecDeque<u32>,
}
```

<!-- file: tests/runner/runner-tests/tests/against/models.rs lines 38-58 -->
```rust
impl Sut for Reference {
    type Step = <Real as Sut>::Step;
    type Refusal = RingRefused;
    fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::deserialize(d)
    }
    fn apply(&mut self, step: &RingStep) -> Result<(), RingRefused> {
        self.perform(step, &mut Emit::new(&mut |_| {}))
    }
    fn perform(&mut self, step: &RingStep, out: &mut Emit<'_>) -> Result<(), RingRefused> {
        match step {
            RingStep::Push(_) if self.q.len() == self.capacity => return Err(RingRefused::Full),
            RingStep::Push(v) => self.q.push_back(*v),
            RingStep::Pop => {
                out.output(&self.q.pop_front());
            }
        }
        self.len = self.q.len();
        Ok(())
    }
}
```

`.against::<Model>()` compares the two after every step of a script. No `out:` and no `expect:` is
needed, because the model says what is right:

<!-- file: tests/runner/runner-tests/tests/against/differential.rs lines 12-16 -->
```rust
fn a_scenario_with_no_expectation_runs_against_the_model() {
    Ring::scenario("{ sut: { capacity: 2 }, steps: [ { push: 1 }, { push: 2 }, { push: 3 }, pop, pop, pop ] }")
        .against::<Reference>()
        .run();
}
```

## Draw the steps

`generate:` takes the place of `steps:`. It says which steps there are and from what their arguments
are drawn:

<!-- file: tests/runner/runner-tests/tests/scenarios/ring/generated.yaml -->
```yaml
# The ring's steps, drawn: each case checked against the model after every step, the first
# failure shrunk and saved to `regressions/`; the batch must wrap the ring and fill it,
# and never overwrite a value not yet popped.
sut: { capacity: 3 }
generate:
  steps:
    - push: { $int: 0..100 }
      weight: 3
    - pop
  len: 0..24
invariants: [len_le_capacity]
cover:
  ring.wrapped: ">= 5%"
  refused.full: ">= 1"
  never: [ring.overwrote_live]
```

<!-- file: tests/runner/runner-tests/tests/against/generated.rs lines 93-95 -->
```rust
fn a_batch_against_the_model_draws_every_entry_and_passes() {
    Ring::scenario_file("tests/scenarios/ring/generated.yaml").against::<Reference>().run();
}
```

- `steps:` lists the steps to draw from. `weight: 3` draws a push three times as often as a pop.
- `{ $int: 0..100 }` is a whole number from 0 to 99. `{ $one_of: [bid, ask] }` is one of a list.
- `len: 0..24` is how many steps a case has.
- `cover:` is explained below.

Each *case* is one drawn script. `PROPTEST_CASES` sets how many are run, and `PROPTEST_RNG_SEED` which.

## A failure, cut down

When a case fails, cleantest *shrinks* it. It leaves out steps and lowers numbers for as long as the
same failure stays, and writes the result as an ordinary scenario, in `regressions/` beside the file
that drew it:

<!-- diagram -->
```text
   drawn      many steps ──► fails: the ring and the model disagree
   shrunk     fewer, and fewer ──► 8 steps: the same failure, and no step can go
   saved      regressions/generated.mismatch.steps.out.pop.yaml
```

Here is one, from a ring with a bug planted in it. Its write went one slot past the end
before it came back to the start:

<!-- file: tests/runner/runner-tests/tests/scenarios/ring/regressions/generated.mismatch.steps.out.pop.yaml -->
```yaml
# Found by `generate:` in tests/scenarios/ring/generated.yaml: shrunk to 8 steps, the model's outcomes written as checks.
# The planted wrap bug (`against::models::planted::Ring`, seed above); the real ring passes it.
type: Ring
meta:
  found_by: generate
  seed: 1029740086209862967
  signature: 'Mismatch: steps[].out @pop'
sut:
  capacity: 3
invariants:
- len_le_capacity
steps:
- push: 0
- push: 0
- pop: null
  out: 0
- push: 0
- push: 1
- pop: null
  out: 0
- pop: null
  out: 0
- pop: null
  out: 1
- expect:
    capacity: 3
    len: 0
expect:
  capacity: 3
  len: 0
```

The file needs no model. The model's answers are written in it as `out:`. Commit it, and the test that
runs the folder ([Scripts](04-scripts.md#run-a-directory-of-scenarios)) runs it from then on.

## Did the batch reach what matters?

A thousand cases that never fill the ring prove little about a full ring. So the type names what it
reached, with *labels*: `#[sut(labels = [..])]` declares them, and `emitted` reports those of the last
step. `cover:` then sets goals for the batch:

| Written | Means |
|---|---|
| `ring.wrapped: ">= 5%"` | at least one case in twenty wrapped |
| `refused.full: ">= 1"` | at least one case was refused for being full |
| `never: [ring.overwrote_live]` | a case that overwrites a live value fails |

A goal that is not met fails the test, and the report says how many cases reached it. A step in
`steps:` that no case drew fails it too, unless `strict: false` is written.

## What it does not do

It draws steps for a type with plain methods. A typestate, a type with `async` steps and a type with a
seed of its own are refused, each with the reason.

## Next

[Reading failures](19-reading-failures.md).
