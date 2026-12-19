//! The host model a test world's modelled calls answer from: the machine (`cleantest-machine`),
//! with what the world's devices and files add to it. What the kernel keeps per process (limits,
//! locked bytes, affinity, policies) is in [`ProcessState`](super::process::ProcessState).

use std::{
    borrow::ToOwned,
    collections::BTreeMap,
    env::consts::ARCH,
    format, io,
    string::{String, ToString},
    sync::{Mutex, MutexGuard, PoisonError},
    vec::Vec,
};

use cleantest_machine::{self as m, Errno, Machine, ObjectKey, PageSize as MPage, Slot};
use worldports::{CapSet, EthtoolDrvInfo, NodeMask, Prot, Uname};

/// The slot the test process holds in the machine's objects, whichever of the processes in it
/// made one.
pub(crate) const SELF_SLOT: Slot = Slot(0);

/// The host model.
pub(crate) struct Host {
    state: Mutex<State>,
}

/// What the lock holds.
pub(crate) struct State {
    pub(crate) machine: Machine,
    /// Whether this is the test process's, whose map is the world's: a child's map numbers no
    /// one, and the world's PIDs are in the shared table.
    pub(crate) authority: bool,
    /// Each participant the test process started, by name, and the model PID of its last life.
    pub(crate) names: BTreeMap<String, u32>,
    /// The huge-page stand-in files (memfds made with `MFD_HUGETLB`, files of a modelled
    /// hugetlbfs), by object, with their page size.
    pub(crate) huge_files: BTreeMap<ObjectKey, usize>,
    /// What the simulated cards project under `/sys`, by path, over the machine's own.
    shown: BTreeMap<String, m::Projection>,
}

/// A machine refusal as an `io::Error`.
pub(crate) fn err(e: Errno) -> io::Error {
    io::Error::from_raw_os_error(e.raw())
}

impl Host {
    /// The host model of `machine`; `authority` for the test process's.
    pub(crate) const fn new(machine: Machine, authority: bool) -> Self {
        Self {
            state: Mutex::new(State {
                machine,
                authority,
                names: BTreeMap::new(),
                huge_files: BTreeMap::new(),
                shown: BTreeMap::new(),
            }),
        }
    }
    /// The model's state, locked.
    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The machine's answers to `Os`'s calls. A method that answers one call is named after that call
/// (`getpid`, `getrlimit`, `get_mempolicy`), as `Os` names it, so a reader finds the model of a
/// call by the call's own name.
impl State {
    /// `uname` from the model's kernel.
    pub(crate) fn uname(&self) -> Uname {
        let spec = self.machine.spec();
        Uname {
            sysname: "Linux".to_string(),
            nodename: "cleantest".to_string(),
            release: spec.kernel.release.clone(),
            version: spec.kernel.version_signature.clone().unwrap_or_else(|| "#1 SMP PREEMPT_DYNAMIC".to_string()),
            machine: ARCH.to_string(),
        }
    }
    pub(crate) fn caps(&self) -> CapSet {
        CapSet::from_bits(self.machine.caps().mask())
    }
    pub(crate) fn uid(&self) -> u32 {
        self.machine.uid()
    }
    /// The node IDs of `nodes`, checked against the model's nodes: `EINVAL` when none is online.
    pub(crate) fn nodes(&self, nodes: &NodeMask) -> io::Result<Vec<u32>> {
        let ids: Vec<u32> = nodes.nodes();
        self.machine.check_nodemask(&ids).map_err(err)?;
        Ok(ids)
    }
    pub(crate) fn node_online(&self, n: i32) -> bool {
        u32::try_from(n).is_ok_and(|n| self.machine.node_online(n))
    }
    /// Whether the model's kernel has secret memory on.
    pub(crate) fn has_secretmem(&self) -> bool {
        self.machine.spec().kernel.secretmem
    }
    /// The driver facts of interface `ifname`, from the device inventory; `ENODEV` for none.
    pub(crate) fn drvinfo(&self, ifname: &str) -> io::Result<EthtoolDrvInfo> {
        // The loopback every machine has: no driver to ask, as the kernel's `lo` answers.
        if ifname == "lo" {
            return Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP));
        }
        let d = self
            .machine
            .spec()
            .devices
            .iter()
            .find(|d| d.interfaces.iter().any(|i| i == ifname))
            .ok_or_else(|| io::Error::from_raw_os_error(libc::ENODEV))?;
        Ok(EthtoolDrvInfo {
            driver: d.driver.clone().unwrap_or_default(),
            version: self.machine.spec().kernel.release.clone(),
            fw_version: String::new(),
            bus_info: d.pci.clone(),
        })
    }
    /// Whether the model accounts huge pages at all (a declared machine).
    pub(crate) fn is_accounted(&self) -> bool {
        self.machine.pools().is_accounted()
    }
    /// Whether the model accounts huge pages of `size` bytes (a declared pool).
    pub(crate) fn has_pool(&self, size: usize) -> bool {
        MPage::new(size as u64).is_some_and(|p| self.machine.pools().offers(p))
    }
    /// The default huge page size.
    pub(crate) fn default_huge(&self) -> usize {
        usize::try_from(self.machine.pools().default_size().bytes()).unwrap_or(2 << 20)
    }
    /// A huge-page object made: its record in the pools.
    pub(crate) fn huge_object(&mut self, key: ObjectKey, size: usize, named: bool) -> io::Result<()> {
        let p = MPage::new(size as u64).ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
        self.machine.pools_mut().create_object(key, p, None, named).map_err(err)?;
        self.machine.pools_mut().hold(key, SELF_SLOT).map_err(err)
    }
    /// A reserving `mmap` of `pages` of the object: `ENOMEM` past what the pool has.
    pub(crate) fn huge_reserve(&mut self, key: ObjectKey, pages: u64) -> io::Result<u64> {
        self.machine.pools_mut().reserve(key, pages).map_err(err)
    }
    /// A `MAP_NORESERVE` grant: what the pool can give now.
    pub(crate) fn huge_grant(&mut self, key: ObjectKey, pages: u64) -> io::Result<u64> {
        self.machine.pools_mut().grant_noreserve(key, pages).map_err(err)
    }
    /// Pages fallocated: taken, reserving none.
    pub(crate) fn huge_fallocate(&mut self, key: ObjectKey, first: u64, pages: u64) -> io::Result<u64> {
        self.machine.pools_mut().fallocate(key, first, pages).map_err(err)
    }
    /// The windows of the object that hold data: touched.
    pub(crate) fn huge_touch(&mut self, key: ObjectKey, windows: Vec<u64>) {
        let _ = self.machine.pools_mut().touch(key, windows);
    }
    /// This process let go of the object.
    pub(crate) fn huge_release(&mut self, key: ObjectKey) {
        let _ = self.machine.pools_mut().release(key, SELF_SLOT);
    }
    /// A pool's counters, for a test's check.
    pub(crate) fn pool(&self, size: usize) -> Option<m::PoolView> {
        self.machine.pool(MPage::new(size as u64)?, None)
    }
    /// `under`, the machine's answer for `path`, with what the cards project laid over it.
    pub(super) fn over(&self, path: &str, under: Option<m::Projection>) -> Option<m::Projection> {
        if let Some(p) = self.shown.get(path) {
            return Some(p.clone());
        }
        let below = format!("{}/", path.trim_end_matches('/'));
        let names = self
            .shown
            .range(below.clone()..)
            .take_while(|(p, _)| p.starts_with(&below))
            .filter_map(|(p, _)| p[below.len()..].split('/').next());
        let mut names: Vec<String> = names.map(String::from).collect();
        if names.is_empty() {
            return under;
        }
        if let Some(m::Projection::Dir(own)) = under {
            names.extend(own);
        }
        names.sort_unstable();
        names.dedup();
        Some(m::Projection::Dir(names))
    }
    /// Projects a file with `text` at `path`, as a sysfs attribute reads.
    pub(crate) fn show(&mut self, path: String, mut text: String) {
        if !text.ends_with('\n') {
            text.push('\n');
        }
        self.shown.insert(path, m::Projection::File { text, size: 4096 });
    }
    /// Projects a symbolic link at `path`.
    pub(crate) fn show_link(&mut self, path: String, target: String) {
        self.shown.insert(path, m::Projection::Link(target));
    }
    /// The machine's crash and reboot: a new boot, the pools back to their declared
    /// state, the runtime knobs back to the declaration.
    pub(super) fn reboot(&mut self) {
        self.machine.crash();
        self.huge_files.clear();
    }
    /// The model's boot id (`/proc/sys/kernel/random/boot_id`).
    pub(crate) fn boot_id(&self) -> String {
        self.machine.boot_id()
    }
    /// The model mount point holding `path`, if any.
    pub(crate) fn mount_point(&self, path: &str) -> Option<String> {
        self.machine.mounts().mount_point_of(path).map(ToOwned::to_owned)
    }
    /// The facts of the model mount holding `path`.
    pub(crate) fn mount_of(&self, path: &str) -> Option<m::MountFacts> {
        self.machine.mount_of(path)
    }
    /// Pages of a huge-page object punched out.
    pub(crate) fn huge_punch(&mut self, key: ObjectKey, first: u64, pages: u64) -> io::Result<u64> {
        self.machine.pools_mut().punch(key, first, pages).map_err(err)
    }
    /// A name of a huge-page object removed.
    pub(crate) fn huge_unname(&mut self, key: ObjectKey) {
        let _ = self.machine.pools_mut().unname(key);
    }
}

/// Formats a byte count as the journal writes it.
pub(crate) fn bytes(n: usize) -> String {
    match n {
        n if n >= 1 << 30 && n.is_multiple_of(1 << 30) => format!("{}GiB", n >> 30),
        n if n >= 1 << 20 && n.is_multiple_of(1 << 20) => format!("{}MiB", n >> 20),
        n if n >= 1 << 10 && n.is_multiple_of(1 << 10) => format!("{}KiB", n >> 10),
        n => format!("{n}B"),
    }
}

/// Formats a mapping's protection as the journal writes it: each flag once, without the name that
/// `READ` and `WRITE` have together.
pub(crate) fn protection(prot: Prot) -> String {
    format!("{prot:?}").replace(" | READ_WRITE", "")
}
