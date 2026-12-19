//! A UMEM's bytes as the simulated card reaches them: through `/proc/self/mem`, so a page the
//! program unmapped or protected is a lost access, never a fault.

use std::{
    fs::{File, OpenOptions},
    io,
    os::unix::fs::FileExt as _,
    vec,
    vec::Vec,
};

/// The process's memory, by address.
#[derive(Debug)]
pub(super) struct Bytes(File);

impl Bytes {
    pub(super) fn open() -> io::Result<Self> {
        OpenOptions::new().read(true).write(true).open("/proc/self/mem").map(Self)
    }

    /// Reads `len` bytes at `addr`.
    pub(super) fn read(&self, addr: usize, len: usize) -> io::Result<Vec<u8>> {
        let mut out = vec![0; len];
        self.0.read_exact_at(&mut out, addr as u64)?;
        Ok(out)
    }

    /// Writes `bytes` at `addr`.
    ///
    /// # Safety
    ///
    /// `[addr, addr + bytes.len())` is memory a device was given to write: a mapping the caller
    /// knows to be the one given, or no mapping at all. No Rust reference reaches it.
    pub(super) unsafe fn write(&self, addr: usize, bytes: &[u8]) -> io::Result<()> {
        self.0.write_all_at(bytes, addr as u64)
    }
}
