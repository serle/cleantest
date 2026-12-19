//! The shared files of a world with children: the clock block, the wait table, the host block and
//! one ring per child, made by the test process before its first child exists and mapped by each
//! child as it joins.

use std::{
    fs::{self},
    io,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use super::{super::pids::PidTable, waits::WaitTable};
use crate::PoolCounters;
use cleantest_process::{
    clock_block::{ClockBlock, Conductor},
    host_block::{HOST_WORDS, HostBlock},
    mapped::MappedBlock,
};

/// The blocks every participant of a world maps.
pub(crate) struct Blocks {
    pub(crate) dir: PathBuf,
    pub(crate) clock: MappedBlock<ClockBlock>,
    /// The clock block's one committer: in the test process, which made the block; `None` in a
    /// child, which joined it and never commits.
    conductor: Option<Mutex<Conductor>>,
    pub(crate) waits: MappedBlock<WaitTable>,
    /// The machine's shared counters: each huge page pool, as the test process models it.
    pub(crate) host: MappedBlock<HostBlock>,
    /// The world's PID map, as the test process publishes it.
    pub(crate) pids: MappedBlock<PidTable>,
}

impl Blocks {
    /// Makes the blocks in the world directory `dir`, the clock at `now_ns`, and takes slot 0 for
    /// the test process.
    pub(crate) fn create(dir: &Path, now_ns: u64) -> io::Result<Self> {
        let (clock, conductor) = ClockBlock::create(&dir.join("clock"), now_ns).map_err(io::Error::other)?;
        // SAFETY: `WaitTable` is `#[repr(C)]` atomics, valid for any bits and touched only through
        // atomic operations.
        let waits = unsafe { MappedBlock::create(&dir.join("waits"), WaitTable::new()) }?;
        let host = HostBlock::create(&dir.join("host"), [0; HOST_WORDS]).map_err(io::Error::other)?;
        // SAFETY: `PidTable` is `#[repr(C)]` atomics, valid for any bits and touched only through
        // atomic operations; all zero is a table with no life.
        let pids = unsafe { MappedBlock::create_zeroed(&dir.join("pids")) }?;
        clock.reserve();
        fs::create_dir_all(dir.join("rings"))?;
        fs::create_dir_all(dir.join("peers"))?;
        fs::create_dir_all(dir.join("logs"))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            clock,
            conductor: Some(Mutex::new(conductor)),
            waits,
            host,
            pids,
        })
    }
    /// Maps the blocks of the world directory `dir`, made by its test process.
    pub(crate) fn join(dir: &Path) -> io::Result<Self> {
        let clock = ClockBlock::join(&dir.join("clock")).map_err(io::Error::other)?;
        // SAFETY: as in `create`; the table has no header to check, its size is checked by `join`.
        let waits = unsafe { MappedBlock::join(&dir.join("waits")) }?;
        let host = HostBlock::join(&dir.join("host")).map_err(io::Error::other)?;
        // SAFETY: as in `create`; the table has no header, its size is checked by `join`.
        let pids = unsafe { MappedBlock::join(&dir.join("pids")) }?;
        Ok(Self {
            dir: dir.to_path_buf(),
            clock,
            conductor: None,
            waits,
            host,
            pids,
        })
    }
    /// Publishes the test's time in the clock block, `now` read under the conductor's lock;
    /// nothing in a child, which never commits.
    pub(crate) fn publish_time(&self, now: impl FnOnce() -> u64) {
        let Some(conductor) = &self.conductor else { return };
        let mut conductor = conductor.lock().unwrap_or_else(PoisonError::into_inner);
        let published = self.clock.publish(&mut conductor, now());
        debug_assert!(published, "invariant: the conductor's lock admits one commit at a time");
    }
}

/// The host block's words: one entry per pool, each `[page size, nr, free, rsvd]`.
const POOL_WORDS: usize = 4;

impl Blocks {
    /// Publishes the pool of `page_size`'s counters in the host block, so every participant
    /// reads the machine the test process models.
    pub(crate) fn publish_pool(&self, page_size: usize, c: PoolCounters) {
        let size = page_size as u64;
        let _ = self.host.write(|w| {
            let (entries, _) = w.as_chunks_mut::<POOL_WORDS>();
            let i = entries.iter().position(|e| e[0] == size).or_else(|| entries.iter().position(|e| e[0] == 0));
            if let Some(e) = i.and_then(|i| entries.get_mut(i)) {
                *e = [size, c.nr, c.free, c.rsvd];
            }
        });
    }
    /// Returns the pool of `page_size` as the test process last published it.
    pub(crate) fn pool(&self, page_size: usize) -> Option<PoolCounters> {
        let size = page_size as u64;
        let w = self.host.read();
        w.as_chunks::<POOL_WORDS>()
            .0
            .iter()
            .find(|e| e[0] == size)
            .map(|&[_, nr, free, rsvd]| PoolCounters::new(nr, free, rsvd))
    }
}
