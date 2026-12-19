//! The ring's model, and the ring with a planted bug: each a hand `impl Sut` over the real
//! ring's step enum (a model names `type Step = <Ring as Sut>::Step`).

use std::collections::VecDeque;

use cleantest::{Detail, Emit, Invariant, Invariants, Report, Sut, invariants};
use serde::{Deserialize, Deserializer};

use super::sample::{Ring as Real, RingRefused, RingStep};

/// What `sut:` gives a ring and its models: its capacity.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cfg {
    capacity: usize,
}

/// The model: a `VecDeque` with a capacity. It reports as the ring does.
#[derive(Debug, Deserialize, Report)]
#[serde(from = "Cfg")]
pub struct Reference {
    capacity: usize,
    len: usize,
    #[report(skip)]
    q: VecDeque<u32>,
}

impl From<Cfg> for Reference {
    fn from(c: Cfg) -> Self {
        Self {
            capacity: c.capacity,
            len: 0,
            q: VecDeque::new(),
        }
    }
}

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

/// A model that never refuses: it disagrees with the ring at the first push past capacity.
#[derive(Debug, Deserialize, Report)]
#[serde(from = "Cfg")]
pub struct Unbounded {
    capacity: usize,
    len: usize,
}

impl From<Cfg> for Unbounded {
    fn from(c: Cfg) -> Self {
        Self { capacity: c.capacity, len: 0 }
    }
}

impl Sut for Unbounded {
    type Step = <Real as Sut>::Step;
    type Refusal = RingRefused;
    fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::deserialize(d)
    }
    fn apply(&mut self, step: &RingStep) -> Result<(), RingRefused> {
        match step {
            RingStep::Push(_) => self.len += 1,
            RingStep::Pop => self.len = self.len.saturating_sub(1),
        }
        Ok(())
    }
}

/// A model that reads `sut:` as twice the capacity: it disagrees with the ring's state before
/// any step.
#[derive(Debug, Report)]
pub struct Doubled {
    capacity: usize,
    len: usize,
}

impl Sut for Doubled {
    type Step = <Real as Sut>::Step;
    type Refusal = RingRefused;
    fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let c = Cfg::deserialize(d)?;
        Ok(Self { capacity: c.capacity * 2, len: 0 })
    }
    fn apply(&mut self, _: &RingStep) -> Result<(), RingRefused> {
        Ok(())
    }
}

pub mod planted {
    //! The ring with a planted wrap bug (the prior-art probe's): its write index wraps only
    //! when it is past the end, so when `head + len == capacity` it writes into a spare slot
    //! the reader never visits. Named `Ring`, as the real one, so a file saved from it
    //! (`type: Ring`) runs under the real ring's directory function once the bug is fixed.

    use super::*;

    /// The planted ring. It reports as the real one does.
    #[derive(Debug, Deserialize, Report)]
    #[serde(from = "Cfg")]
    pub struct Ring {
        capacity: usize,
        len: usize,
        #[report(skip)]
        head: usize,
        #[report(skip)]
        slots: Vec<u32>,
    }

    impl From<Cfg> for Ring {
        fn from(c: Cfg) -> Self {
            Self {
                capacity: c.capacity,
                len: 0,
                head: 0,
                slots: vec![0; c.capacity + 1],
            }
        }
    }

    impl Sut for Ring {
        type Step = <Real as Sut>::Step;
        type Refusal = RingRefused;
        const LIFTED_INVARIANTS: &'static [Invariant<Self>] = <Self as Invariants>::INVARIANTS;
        const LABELS: &'static [&'static str] = <Real as Sut>::LABELS;
        fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            Self::deserialize(d)
        }
        fn verb_names() -> Vec<String> {
            <Real as Sut>::verb_names()
        }
        fn apply(&mut self, step: &RingStep) -> Result<(), RingRefused> {
            self.perform(step, &mut Emit::new(&mut |_| {}))
        }
        fn perform(&mut self, step: &RingStep, out: &mut Emit<'_>) -> Result<(), RingRefused> {
            match step {
                RingStep::Push(_) if self.len == self.capacity => return Err(RingRefused::Full),
                RingStep::Push(v) => {
                    let i = self.head + self.len;
                    let i = if i > self.capacity { i - self.capacity } else { i }; // the bug: `>=`
                    self.slots[i] = *v;
                    self.len += 1;
                }
                RingStep::Pop if self.len == 0 => {
                    out.output(&None::<u32>);
                }
                RingStep::Pop => {
                    let v = self.slots[self.head];
                    self.head = (self.head + 1) % self.capacity;
                    self.len -= 1;
                    out.output(&Some(v));
                }
            }
            Ok(())
        }
    }

    invariants!(Ring: len_le_capacity);

    /// The ring never holds more than its capacity.
    fn len_le_capacity(r: &Ring, why: Detail<'_>) -> bool {
        let ok = r.len <= r.capacity;
        if !ok {
            write!(why, "len {} > capacity {}", r.len, r.capacity);
        }
        ok
    }
}

pub mod overwriting {
    //! The ring with a planted overwrite: a push into a full ring overwrites the oldest value
    //! instead of refusing, and says so with the label a correct ring never emits,
    //! `ring.overwrote_live`. A hand `impl Sut` declaring the real ring's labels.

    use super::*;

    /// The overwriting ring. It reports as the real one does.
    #[derive(Debug, Deserialize, Report)]
    #[serde(from = "Cfg")]
    pub struct Ring {
        capacity: usize,
        len: usize,
        #[report(skip)]
        head: usize,
        #[report(skip)]
        slots: Vec<u32>,
    }

    impl From<Cfg> for Ring {
        fn from(c: Cfg) -> Self {
            Self {
                capacity: c.capacity,
                len: 0,
                head: 0,
                slots: vec![0; c.capacity],
            }
        }
    }

    impl Sut for Ring {
        type Step = <Real as Sut>::Step;
        type Refusal = RingRefused;
        const LIFTED_INVARIANTS: &'static [Invariant<Self>] = <Self as Invariants>::INVARIANTS;
        const LABELS: &'static [&'static str] = <Real as Sut>::LABELS;
        fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            Self::deserialize(d)
        }
        fn verb_names() -> Vec<String> {
            <Real as Sut>::verb_names()
        }
        fn apply(&mut self, step: &RingStep) -> Result<(), RingRefused> {
            self.perform(step, &mut Emit::new(&mut |_| {}))
        }
        fn perform(&mut self, step: &RingStep, out: &mut Emit<'_>) -> Result<(), RingRefused> {
            match step {
                RingStep::Push(v) if self.len == self.capacity => {
                    // The bug: full, it overwrites the oldest value rather than refuse.
                    self.slots[self.head] = *v;
                    self.head = (self.head + 1) % self.capacity;
                    out.label("ring.overwrote_live");
                }
                RingStep::Push(v) => {
                    self.slots[(self.head + self.len) % self.capacity] = *v;
                    self.len += 1;
                }
                RingStep::Pop if self.len == 0 => {
                    out.output(&None::<u32>);
                }
                RingStep::Pop => {
                    let v = self.slots[self.head];
                    self.head = (self.head + 1) % self.capacity;
                    self.len -= 1;
                    out.output(&Some(v));
                }
            }
            Ok(())
        }
    }

    invariants!(Ring: len_le_capacity);

    /// The ring never holds more than its capacity.
    fn len_le_capacity(r: &Ring, why: Detail<'_>) -> bool {
        let ok = r.len <= r.capacity;
        if !ok {
            write!(why, "len {} > capacity {}", r.len, r.capacity);
        }
        ok
    }
}
