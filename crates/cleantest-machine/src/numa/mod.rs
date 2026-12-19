//! CPU lists in the kernel's `0-3,8-11` form, and the CPU bitmask form `/proc/self/status` shows.

#[cfg(test)]
mod tests;

use std::{collections::BTreeSet, fmt, str::FromStr};

use thiserror::Error;

/// The highest CPU number a list may name (the kernel's largest `NR_CPUS`).
pub(crate) const MAX_CPU: u32 = 8191;

/// A set of CPU (or node) numbers, parsed from and shown in the kernel's list form (`0-3,8-11`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CpuList(BTreeSet<u32>);

impl CpuList {
    /// Returns the empty list.
    #[must_use]
    pub const fn new() -> Self {
        Self(BTreeSet::new())
    }

    /// Returns the list `first..=last`.
    #[must_use]
    pub fn range(first: u32, last: u32) -> Self {
        Self((first..=last).collect())
    }

    /// Returns `true` when the list holds no CPU.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the number of CPUs in the list.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns `true` when `cpu` is in the list.
    #[must_use]
    pub fn contains(&self, cpu: u32) -> bool {
        self.0.contains(&cpu)
    }

    /// Adds `cpu` to the list.
    pub fn insert(&mut self, cpu: u32) {
        self.0.insert(cpu);
    }

    /// Returns the highest CPU in the list.
    #[must_use]
    pub fn last(&self) -> Option<u32> {
        self.0.last().copied()
    }

    /// Returns the CPUs in ascending order.
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        self.0.iter().copied()
    }

    /// Returns the CPUs in both lists.
    #[must_use]
    pub fn intersection(&self, other: &Self) -> Self {
        Self(self.0.intersection(&other.0).copied().collect())
    }

    /// Returns the CPUs in either list.
    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        Self(self.0.union(&other.0).copied().collect())
    }

    /// Returns `true` when every CPU of `self` is in `other`.
    #[must_use]
    pub fn is_subset(&self, other: &Self) -> bool {
        self.0.is_subset(&other.0)
    }

    /// Returns `true` when the two lists share a CPU.
    #[must_use]
    pub fn intersects(&self, other: &Self) -> bool {
        !self.0.is_disjoint(&other.0)
    }

    /// Returns the list as the kernel's bitmask text over `nbits` bits (`fff0000f,fff0000f`):
    /// 32-bit hex groups, most significant first, the first group only as wide as its bits.
    #[must_use]
    pub fn to_mask(&self, nbits: u32) -> String {
        let nbits = nbits.max(1);
        let groups = nbits.div_ceil(32);
        let mut out = String::new();
        for g in (0..groups).rev() {
            let mut word = 0u32;
            for bit in 0..32 {
                if self.contains(g * 32 + bit) {
                    word |= 1 << bit;
                }
            }
            if g + 1 == groups {
                let bits_here = nbits - g * 32;
                let width = usize::try_from(bits_here.div_ceil(4)).unwrap_or(8);
                out.push_str(&format!("{word:0width$x}"));
            } else {
                out.push(',');
                out.push_str(&format!("{word:08x}"));
            }
        }
        out
    }
}

impl FromIterator<u32> for CpuList {
    fn from_iter<I: IntoIterator<Item = u32>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl fmt::Display for CpuList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        let mut iter = self.0.iter().copied().peekable();
        while let Some(start) = iter.next() {
            let mut end = start;
            while iter.peek().is_some_and(|&n| Some(n) == end.checked_add(1)) {
                end = iter.next().unwrap_or(end);
            }
            if !first {
                f.write_str(",")?;
            }
            first = false;
            if start == end {
                write!(f, "{start}")?;
            } else {
                write!(f, "{start}-{end}")?;
            }
        }
        Ok(())
    }
}

/// The refusal of a CPU list that is not in the kernel's list form.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("`{text}` is not a cpulist (expected the form `0-3,8-11`)")]
pub struct ParseCpuListError {
    text: String,
}

impl FromStr for CpuList {
    type Err = ParseCpuListError;

    /// Parses `0-3,8-11`; an empty text (or a lone newline, as an empty sysfs list reads) is the
    /// empty list.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ParseCpuListError { text: s.to_owned() };
        let body = s.strip_suffix('\n').unwrap_or(s);
        let mut set = BTreeSet::new();
        if body.is_empty() {
            return Ok(Self(set));
        }
        for part in body.split(',') {
            let (a, b) = match part.split_once('-') {
                Some((a, b)) => (a, b),
                None => (part, part),
            };
            let digits = |t: &str| !t.is_empty() && t.bytes().all(|c| c.is_ascii_digit());
            if !digits(a) || !digits(b) {
                return Err(err());
            }
            let first: u32 = a.parse().map_err(|_| err())?;
            let last: u32 = b.parse().map_err(|_| err())?;
            if first > last || last > MAX_CPU {
                return Err(err());
            }
            set.extend(first..=last);
        }
        Ok(Self(set))
    }
}
