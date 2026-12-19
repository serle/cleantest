//! The simulated NVMe namespace a ring's typed commands reach: its facts from the machine's
//! declaration (`host.block[]`, its `nvme:` block), its Identify pages, and the volatile cache a
//! flush covers.

use std::{format, io, os::fd::BorrowedFd, vec::Vec};

use cleantest_machine::{Machine, WriteCache};
use worldports::{Cns, IdentifyPage, NvmeNamespace, Timestamp};

use crate::os::{SimOs, kernel::nvme_generic_rdev};

impl SimOs {
    /// The NVMe namespace `fd` is the generic character device of, as the machine declares it.
    pub(crate) fn nvme_device(&self, fd: BorrowedFd<'_>) -> Option<NvmeDevice> {
        let (c, n) = self.kernel().nvme_generic(fd)?;
        NvmeDevice::of(&self.process.machine.host.lock().machine, c, n)
    }

    /// The namespace `fd` names for `os.<call>`; `InvalidInput` for a descriptor that is no
    /// namespace's character device, as the host answers one that is no character device.
    #[track_caller]
    pub(crate) fn nvme_of(&self, fd: BorrowedFd<'_>, call: &'static str) -> io::Result<NvmeDevice> {
        let d = self.nvme_device(fd);
        let detail = d.map_or_else(|| std::string::String::from("not a namespace"), |d| format!("ng{}n{}", d.controller, d.namespace));
        self.process.journal.record_text("os", call, detail);
        d.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a character device: an NVMe namespace is read from its `/dev/ngXnY`"))
    }
}

/// The facts of one NVMe namespace, read from the machine's declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NvmeDevice {
    pub(crate) controller: u32,
    pub(crate) namespace: u32,
    /// The block size, the declaration's `logical_block`.
    pub(crate) lba: u32,
    /// Metadata bytes per block of the format in use.
    pub(crate) metadata: u16,
    /// The size in bytes.
    pub(crate) size: u64,
    /// Whether the drive has a volatile cache (`write_cache: write_back`).
    pub(crate) cached: bool,
    /// Whether the controller completes commands in any order.
    pub(crate) out_of_order: bool,
    /// Whether the driver gave it poll queues.
    pub(crate) polled: bool,
}

impl NvmeDevice {
    /// The namespace `nvme<controller>n<namespace>` the machine declares, if it does.
    pub(crate) fn of(machine: &Machine, controller: u32, namespace: u32) -> Option<Self> {
        let spec = machine.spec().block.iter().find(|b| b.nvme_numbers() == Some((controller, namespace)))?;
        let facts = machine.blocks().facts(&spec.name)?;
        Some(Self {
            controller,
            namespace,
            lba: facts.logical_block,
            metadata: spec.nvme.metadata,
            size: facts.size,
            cached: facts.write_cache == WriteCache::WriteBack,
            out_of_order: spec.nvme.complete_out_of_order,
            polled: facts.polled,
        })
    }

    /// The device number of the namespace's generic character device.
    pub(crate) fn rdev(&self) -> u64 {
        let (major, minor) = nvme_generic_rdev(self.controller, self.namespace);
        libc::makedev(major, minor)
    }

    /// `nvme_namespace`: the namespace as the program's operations are checked against it.
    pub(crate) fn to_namespace(self) -> NvmeNamespace {
        // SAFETY: every value is the declared device's own, the device the descriptor names:
        // its device number, its namespace id, its block size and its metadata format, which the
        // simulated namespace runs operations by.
        unsafe { NvmeNamespace::from_parts(self.rdev(), self.namespace, self.lba, self.metadata, false) }
    }

    /// Whether `ns`, as a program read it, is this namespace's.
    pub(crate) fn names(&self, ns: &NvmeNamespace) -> bool {
        ns.rdev() == self.rdev() && ns.nsid() == self.namespace
    }

    /// The Identify page `cns` names; `namespaces` are the active namespace ids of its
    /// controller, `model` and `firmware` the drive's.
    pub(crate) fn identify(&self, cns: Cns, namespaces: &[u32], model: &str, firmware: &str) -> io::Result<IdentifyPage> {
        let mut page = [0u8; IdentifyPage::LEN];
        match cns {
            Cns::Namespace => {
                let blocks = self.size / u64::from(self.lba.max(1));
                // NSZE, NCAP and NUSE: the namespace is all in use.
                for at in [0, 8, 16] {
                    page[at..at + 8].copy_from_slice(&blocks.to_le_bytes());
                }
                // NLBAF (zero-based) 0 and FLBAS 0: the one format, index 0, in use.
                page[128..130].copy_from_slice(&self.metadata.to_le_bytes());
                #[expect(clippy::cast_possible_truncation, reason = "a power of two's exponent below 32")]
                {
                    page[130] = self.lba.max(512).trailing_zeros() as u8;
                }
            }
            Cns::Controller => {
                // SN (4..24), MN (24..64) and FR (64..72): space-padded ASCII.
                fill(&mut page[4..24], &format!("CT{:08}", self.controller));
                fill(&mut page[24..64], model);
                fill(&mut page[64..72], firmware);
                // NN: the number of namespaces.
                let nn = namespaces.iter().copied().max().unwrap_or(0);
                page[516..520].copy_from_slice(&nn.to_le_bytes());
                // VWC bit 0: a volatile write cache is present.
                page[525] = u8::from(self.cached);
            }
            Cns::ActiveNamespaces => {
                let mut ids: Vec<u32> = namespaces.to_vec();
                ids.sort_unstable();
                for (k, id) in ids.iter().take(IdentifyPage::LEN / 4).enumerate() {
                    page[4 * k..4 * k + 4].copy_from_slice(&id.to_le_bytes());
                }
            }
            _ => return Err(io::Error::from_raw_os_error(libc::EINVAL)),
        }
        Ok(IdentifyPage::from_bytes(page))
    }
}

/// `field` holding `text`, space-padded, cut at its length.
fn fill(field: &mut [u8], text: &str) {
    field.fill(b' ');
    for (d, s) in field.iter_mut().zip(text.bytes()) {
        *d = s;
    }
}

/// The active namespace ids of `controller` the machine declares.
pub(crate) fn namespaces_of(machine: &Machine, controller: u32) -> Vec<u32> {
    machine.spec().block.iter().filter_map(|b| b.nvme_numbers()).filter(|(c, _)| *c == controller).map(|(_, n)| n).collect()
}

/// The NVMe writes of a world's rings in its namespaces' volatile caches: the crash model's
/// record of each, its namespace, and its completion's instant.
#[derive(Debug, Default)]
pub(crate) struct Cache {
    writes: Vec<CachedWrite>,
}

/// One write in a volatile cache.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CachedWrite {
    /// `(controller, namespace)`.
    pub(crate) device: (u32, u32),
    pub(crate) record: u64,
    pub(crate) due: Timestamp,
}

impl Cache {
    pub(crate) fn add(&mut self, w: CachedWrite) {
        self.writes.push(w);
    }
    /// The records a flush of `device`, submitted at `at`, covers: every write to the namespace
    /// completed by then (a Flush names its namespace).
    pub(crate) fn covered(&self, device: (u32, u32), at: Timestamp) -> Vec<u64> {
        self.writes.iter().filter(|w| w.device == device && w.due <= at).map(|w| w.record).collect()
    }
    /// The records of `device` that `covered` made durable, forgotten.
    pub(crate) fn flushed(&mut self, device: (u32, u32), covered: &[u64]) {
        self.writes.retain(|w| !(w.device == device && covered.contains(&w.record)));
    }
}
