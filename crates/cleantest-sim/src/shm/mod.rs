//! `SimShm`: a test world's shared memory, `Host`'s own regions (`PosixShm`) over the world's
//! kernel, which keeps each region's name a file in the world's directory, journals its calls and
//! fires the faults declared on them; and the test's own reads and writes of a region by name.

use core::fmt;
use std::{
    borrow::ToOwned,
    format, io,
    string::{String, ToString},
    sync::Arc,
};

mod inspect;

pub use self::inspect::ShmView;
use super::{
    Process, SimKernel,
    os::{announce_create, begin_call},
};
use worldports::{PageSize, Shm};
use worldports_host::{PosixRegion, PosixShm};

use crate::catalogue::errno::ERRNOS;
#[cfg(test)]
pub(crate) use inspect::Window;

/// A test's shared memory: real regions in the world's directory (`shm/<name>`).
///
/// They are removed on pass and kept on failure, under `Host`'s rules: a base-page region is
/// named and opens by name; a huge-page region's length is a whole number of its pages (else
/// `EINVAL`), and it is anonymous, shared by its descriptor only, so opening or unlinking it by
/// name is `ENOENT`.
///
/// Its pages are ordinary shared pages; a huge-page region is accounted as huge pages in the host
/// model's pools on a machine that declares them (`ENOMEM` when the pool cannot reserve it).
///
/// A wrapper and not `PosixShm` itself for the test's inspection calls (`view`, `write_at`,
/// `read_at`), which name a region the way the system under test does.
#[derive(Clone)]
pub struct SimShm {
    process: Arc<Process>,
    inner: PosixShm<SimKernel>,
}
impl fmt::Debug for SimShm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimShm").finish_non_exhaustive()
    }
}

impl SimShm {
    pub(crate) fn new(process: Arc<Process>, kernel: SimKernel) -> Self {
        Self {
            process,
            inner: PosixShm::with_kernel(kernel),
        }
    }
}

impl Shm for SimShm {
    type Region = PosixRegion<SimKernel>;
    #[track_caller]
    fn create(&self, name: &str, len: usize, pages: PageSize) -> io::Result<Self::Region> {
        let _call = begin_call();
        announce_create(Some((len, pages)));
        let r = self.inner.create(name, len, pages);
        announce_create(None);
        r
    }
    #[track_caller]
    fn open(&self, name: &str) -> io::Result<Self::Region> {
        let _call = begin_call();
        self.inner.open(name)
    }
    #[track_caller]
    fn unlink(&self, name: &str) -> io::Result<()> {
        let _call = begin_call();
        self.inner.unlink(name)
    }
}

/// An error's errno by its name (`ENOENT`), as the journal writes a negative answer. An error a
/// part read as a kind (`ENODEV` as `NotFound`) keeps the kernel's error inside, which is named.
pub(crate) fn errno_name(e: &io::Error) -> String {
    let inside = || e.get_ref().and_then(|s| s.downcast_ref::<io::Error>()).and_then(io::Error::raw_os_error);
    match e.raw_os_error().or_else(inside) {
        Some(n) => ERRNOS.iter().find(|(_, v)| *v == n).map_or_else(|| format!("errno {n}"), |(name, _)| (*name).to_owned()),
        None => e.kind().to_string(),
    }
}
