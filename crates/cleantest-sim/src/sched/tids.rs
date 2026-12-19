//! A set of threads, a bit each: the scheduler makes and compares several at every point, so one of
//! the first 64 threads allocates nothing.

use core::iter;
use std::vec::Vec;

/// The threads of a run, by their place in it.
#[derive(Clone, Debug, Default)]
pub(super) struct Tids {
    first: u64,
    /// Those from 64 on.
    more: Vec<u64>,
}

impl Tids {
    pub(super) fn insert(&mut self, t: usize) {
        let bit = 1 << (t % 64);
        let Some(at) = (t / 64).checked_sub(1) else {
            self.first |= bit;
            return;
        };
        if self.more.len() <= at {
            self.more.resize(at + 1, 0);
        }
        self.more[at] |= bit;
    }
    pub(super) fn remove(&mut self, t: usize) {
        let bit = 1 << (t % 64);
        match (t / 64).checked_sub(1) {
            None => self.first &= !bit,
            Some(at) => {
                if let Some(word) = self.more.get_mut(at) {
                    *word &= !bit;
                }
            }
        }
    }
    pub(super) fn is_empty(&self) -> bool {
        self.words().all(|word| word == 0)
    }
    /// Whether any thread is in both.
    pub(super) fn meets(&self, other: &Self) -> bool {
        self.words().zip(other.words()).any(|(one, two)| one & two != 0)
    }
    /// The threads, in their order.
    pub(super) fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.words().zip((0..).step_by(64)).flat_map(|(word, base)| {
            let rest = iter::successors(Some(word), |left| Some(left & left.wrapping_sub(1)));
            rest.take_while(|left| *left != 0).map(move |left| base + left.trailing_zeros() as usize)
        })
    }
    fn words(&self) -> impl Iterator<Item = u64> + '_ {
        iter::once(self.first).chain(self.more.iter().copied())
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, vec, vec::Vec};

    use super::Tids;

    #[test]
    fn a_set_holds_what_was_put_in_on_either_side_of_a_word() {
        let (mut set, mut kept) = (Tids::default(), BTreeSet::new());
        for t in [0, 63, 64, 5, 127, 128, 300, 64] {
            set.insert(t);
            kept.insert(t);
        }
        for t in [63, 128, 129, 900] {
            set.remove(t);
            kept.remove(&t);
        }
        assert!(set.iter().eq(kept.iter().copied()));
        for t in kept {
            let mut one = Tids::default();
            one.insert(t);
            assert!(set.meets(&one) && one.meets(&set), "{t}");
            set.remove(t);
            assert!(!set.meets(&one) && !one.meets(&set), "{t}");
        }
        assert!(set.is_empty());
        assert_eq!(set.iter().collect::<Vec<_>>(), vec![0; 0]);
    }
}
