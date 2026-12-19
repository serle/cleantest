//! DPDK's own table of the ranges it mapped in the container for the program.
//!
//! It is kept beside the container, not read from it: where another library mapped a range first
//! a record is made all the same, and where another unmapped it the record stays.

use super::{EINVAL, Refused, code};

/// One range of the table: one mapping, or several of one length that follow each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Record {
    iova: u64,
    start: usize,
    len: usize,
    /// The length of each mapping in it: none of them is cut.
    chunk: usize,
}

impl Record {
    /// How far into it an address is, its end included: `None` outside.
    fn offset(&self, start: usize, iova: u64) -> Option<usize> {
        let offset = start.checked_sub(self.start).filter(|offset| *offset <= self.len)?;
        (self.iova + offset as u64 == iova).then_some(offset)
    }
}

/// The records, in the order of their addresses.
#[derive(Clone, Debug, Default)]
pub(super) struct Records(Vec<Record>);

impl Records {
    /// Adds a range. Records of the same range become one, and so do those that follow each
    /// other, except at the table's very front, where DPDK's loop does not look.
    pub(super) fn add(&mut self, (start, iova, len): (usize, u64, usize), most: usize) -> Result<(), Refused> {
        if self.0.len() >= most {
            return Err(code(libc::ENOMEM));
        }
        self.0.push(Record { iova, start, len, chunk: len });
        self.0.sort_unstable();
        for left in (1..self.0.len().saturating_sub(1)).rev() {
            let (l, r) = (self.0[left], self.0[left + 1]);
            let follows = l.chunk == r.chunk && (l.start + l.len, l.iova + l.len as u64) == (r.start, r.iova);
            if l == r || follows {
                self.0[left].len += if l == r { 0 } else { r.len };
                self.0.remove(left + 1);
            }
        }
        Ok(())
    }

    /// The table once a range is taken out: `EINVAL` for one it does not cover, `ENOTSUP` for one
    /// that cuts a mapping.
    pub(super) fn without(&self, (start, iova, len): (usize, u64, usize)) -> Result<Self, Refused> {
        let (end, iova_end) = (start + len, iova + len as u64);
        let first = self.0.iter().position(|r| r.offset(start, iova).is_some_and(|o| o < r.len)).ok_or(EINVAL)?;
        let ends = |r: &Record| r.offset(end, iova_end).is_some_and(|o| o > 0);
        let last = first + self.0[first..].iter().position(ends).ok_or(EINVAL)?;
        let (one, other) = (self.0[first], self.0[last]);
        let (before, until) = (start - one.start, end - other.start);
        if !before.is_multiple_of(one.chunk) || !until.is_multiple_of(other.chunk) {
            return Err(code(libc::ENOTSUP));
        }
        let head = Record { len: before, ..one };
        let tail = Record {
            iova: iova_end,
            start: end,
            len: other.len - until,
            ..other
        };
        let mut left = self.0.clone();
        left.splice(first..=last, [head, tail].into_iter().filter(|r| r.len > 0));
        Ok(Self(left))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: usize = 0x20_0000;

    fn page(number: usize) -> (usize, u64, usize) {
        (number * PAGE, (number * PAGE) as u64, PAGE)
    }

    fn table(pages: &[usize]) -> Records {
        let mut table = Records::default();
        pages.iter().for_each(|p| table.add(page(*p), 256).expect("there is room"));
        table
    }

    #[test]
    fn a_range_mapped_twice_is_recorded_twice_only_at_the_front() {
        let front = table(&[4, 4]).without(page(4)).expect("the first");
        assert!(front.without(page(4)).is_ok());
        let behind = table(&[1, 4, 4]).without(page(4)).expect("the first");
        assert_eq!(behind.without(page(4)).err(), Some(EINVAL));
    }

    #[test]
    fn a_range_may_cover_several_mappings_and_cut_none() {
        let (start, iova, len) = page(2);
        let table = table(&[1, 2, 3, 4, 5]);
        assert_eq!(table.0.len(), 2, "all but the first are one");
        assert_eq!(table.without((start, iova, len / 2)).err(), Some(code(libc::ENOTSUP)));
        let left = table.without((start, iova, 2 * len)).expect("two mappings");
        assert!(left.without(page(3)).is_err() && left.without(page(1)).is_ok() && left.without(page(4)).is_ok());
        assert!(table.without((PAGE, PAGE as u64, 5 * PAGE)).is_ok());
    }
}
