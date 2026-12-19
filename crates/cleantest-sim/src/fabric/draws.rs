//! What the links draw: losses, lateness, repeats.
//!
//! The links of several machines draw for each way from one end to another by itself, from a stream
//! named by the two: a machine more changes nothing of what passes between the others. A machine
//! alone draws all from one stream.

use std::{collections::BTreeMap, vec::Vec};

use super::EndSpec;
use crate::{machine_seed, os::ring::Stream};

/// Tells the fabric's streams of random numbers from the others of its machine.
const STREAM: u64 = 0x6661_6272_6963;

pub(super) enum Draws {
    All(u64, Stream),
    EachWay {
        /// The seed of each end, by its name.
        ends: Vec<u64>,
        run: u64,
        ways: BTreeMap<(usize, usize), Stream>,
    },
}

impl Draws {
    pub(super) fn new(ends: &[EndSpec], seed: u64, shared: bool) -> Self {
        let seed = seed ^ STREAM;
        if !shared {
            return Self::All(seed, Stream::new(seed, 0, 0));
        }
        Self::EachWay {
            ends: ends.iter().map(|e| machine_seed(seed, &e.name)).collect(),
            run: 0,
            ways: BTreeMap::new(),
        }
    }
    /// Starts again, for a run of seed `run`.
    pub(super) fn restart(&mut self, seed: u64) {
        match self {
            Self::All(own, stream) => *stream = Stream::new(*own, seed, 0),
            Self::EachWay { run, ways, .. } => {
                *run = seed;
                ways.clear();
            }
        }
    }
    /// The stream of what goes from one end to another.
    pub(super) fn of(&mut self, from: usize, to: usize) -> &mut Stream {
        match self {
            Self::All(_, stream) => stream,
            Self::EachWay { ends, run, ways } => {
                let seed = ends[from].rotate_left(17) ^ ends[to];
                ways.entry((from, to)).or_insert_with(|| Stream::new(seed, *run, 0))
            }
        }
    }
}
