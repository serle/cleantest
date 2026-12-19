//! What a drive keeps: [`Media`], its blocks by number, those never written all zeros.

use std::collections::BTreeMap;

/// The blocks of one namespace.
#[derive(Clone, Debug)]
pub(crate) struct Media {
    block: usize,
    count: u64,
    written: BTreeMap<u64, Box<[u8]>>,
}

impl Media {
    pub(crate) const fn new(block: usize, count: u64) -> Self {
        Self {
            block,
            count,
            written: BTreeMap::new(),
        }
    }
    pub(crate) const fn count(&self) -> u64 {
        self.count
    }
    /// Whether `[lba, lba + count)` is inside.
    pub(crate) fn has(&self, lba: u64, count: u32) -> bool {
        lba.checked_add(count.into()).is_some_and(|end| end <= self.count)
    }
    pub(crate) fn read(&self, lba: u64, count: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        for at in lba..lba + u64::from(count) {
            match self.written.get(&at) {
                Some(block) => bytes.extend_from_slice(block),
                None => bytes.resize(bytes.len() + self.block, 0),
            }
        }
        bytes
    }
    /// Writes whole blocks from `lba` on.
    pub(crate) fn write(&mut self, lba: u64, bytes: &[u8]) {
        for (at, block) in (lba..).zip(bytes.chunks_exact(self.block)) {
            self.written.insert(at, block.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Media;

    #[test]
    fn blocks_are_kept_and_the_rest_are_zeros() {
        let mut media = Media::new(4, 8);
        media.write(2, &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(media.read(1, 3), [0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(media.has(7, 1) && media.has(8, 0) && !media.has(7, 2) && !media.has(u64::MAX, 2));
    }
}
