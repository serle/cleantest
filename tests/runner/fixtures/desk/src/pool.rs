//! The desk's pool of huge pages: it asks the kernel for what it wants, and takes what it gets.

use std::io;

use worldports::{World, prelude::*};

const COUNT: &str = "/sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages";

/// Asks for `want` huge pages of 2 MiB, and returns how many the machine has afterwards.
///
/// # Errors
///
/// Returns the error of the write or of the read. A machine with too little free memory gives no
/// error: the count is lower.
pub fn reserve_huge_pages<W: World>(world: &W, want: u32) -> io::Result<u32> {
    world.fs().write(COUNT, want.to_string())?;
    let got = world.fs().read_to_string(COUNT)?;
    got.trim().parse().map_err(io::Error::other)
}
