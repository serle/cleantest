//! A bounded ring of values: the single-threaded core of an SPSC ring, as production code would
//! write it.
//!
//! `push` refuses when the ring is full; `pop` returns the oldest value. The differential and
//! generated lane's sample: its directory runs it `.against` a `VecDeque` model and
//! draws its steps, and its labels say what a drawn batch reached (`cover:`).
use cleantest::{Detail, Emit, Report, invariants, sut, verb};
use serde::Deserialize;

/// A ring of `capacity` slots. It reports its capacity and how many values it holds; the
/// values themselves show only when they are popped.
#[derive(Debug, Deserialize, Report)]
#[serde(from = "RingConfig")]
pub struct Ring {
    capacity: usize,
    len: usize,
    #[report(skip)]
    head: usize,
    #[report(skip)]
    slots: Vec<u32>,
    /// The coverage labels the last step reached, emitted after it.
    #[report(skip)]
    reached: Vec<&'static str>,
}

/// What `sut:` gives a ring: its capacity.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RingConfig {
    capacity: usize,
}

impl From<RingConfig> for Ring {
    fn from(c: RingConfig) -> Self {
        Self {
            capacity: c.capacity,
            len: 0,
            head: 0,
            slots: vec![0; c.capacity],
            reached: vec![],
        }
    }
}

/// Why the ring refused a step.
#[derive(Debug, Report)]
pub enum RingRefused {
    /// It holds `capacity` values already.
    Full,
}

// The ring's coverage labels: a push that wrapped past the end, a push refused because the ring
// was full, and a write over a value not yet popped (which a correct ring never makes).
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
    /// The labels the step reached, as coverage labels.
    fn emitted(&mut self, out: &mut Emit<'_>) {
        for l in self.reached.drain(..) {
            out.label(l);
        }
    }
}

// The ring's invariants: production calls `verify`, a scenario checks them after every step.
invariants!(Ring: len_le_capacity);

/// The ring never holds more than its capacity.
fn len_le_capacity(r: &Ring, why: Detail<'_>) -> bool {
    let ok = r.len <= r.capacity;
    if !ok {
        write!(why, "len {} > capacity {}", r.len, r.capacity);
    }
    ok
}
