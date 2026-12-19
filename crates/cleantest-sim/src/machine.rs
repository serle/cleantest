//! The test's handle on its machine: `w.machine().crash()`, and the record of what the test
//! process holds of the machine (a crash is refused while it holds anything).

use core::{
    mem,
    ops::Range,
    panic::Location,
    sync::atomic::{AtomicU64, Ordering},
};
use std::{
    borrow::ToOwned,
    collections::BTreeMap,
    format, fs, io,
    os::fd::{AsRawFd as _, BorrowedFd, RawFd},
    string::String,
    sync::{Arc, Mutex, PoisonError, Weak},
    vec::Vec,
};

use cleantest_machine::PoolView;
use worldports::Signal;

use super::{
    Process, SimWorld,
    os::{children::ChildOutcome, declined_panic},
};

/// A descriptor a process holds: what it is, its number, and where it was made.
struct HeldFd {
    what: String,
    number: RawFd,
    at: &'static Location<'static>,
}

/// The descriptors the test process holds (files, directories, descriptors, sockets), each
/// with where it was made: kept ones too, which never drop.
#[derive(Default)]
pub(crate) struct Holds {
    next: AtomicU64,
    held: Mutex<BTreeMap<u64, HeldFd>>,
}
impl Holds {
    fn list(&self) -> Vec<String> {
        self.held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .map(|h| format!("{} (made at {}:{})", h.what, h.at.file(), h.at.line()))
            .collect()
    }
    /// The numbers of the descriptors held, and no longer: the process has ended.
    pub(crate) fn take(&self) -> Vec<RawFd> {
        let held = mem::take(&mut *self.held.lock().unwrap_or_else(PoisonError::into_inner));
        held.into_values().map(|h| h.number).collect()
    }
}

/// One held descriptor's entry, removed when it drops.
pub(crate) struct Hold {
    id: u64,
    process: Arc<Process>,
}
impl Hold {
    /// Records that the process holds `fd`, `what`.
    #[track_caller]
    pub(crate) fn new(process: &Arc<Process>, fd: BorrowedFd<'_>, what: String) -> Self {
        let held = HeldFd {
            what,
            number: fd.as_raw_fd(),
            at: Location::caller(),
        };
        let id = process.holds.next.fetch_add(1, Ordering::Relaxed);
        process.holds.held.lock().unwrap_or_else(PoisonError::into_inner).insert(id, held);
        Self { id, process: Arc::clone(process) }
    }
}
impl Drop for Hold {
    fn drop(&mut self) {
        self.process.holds.held.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.id);
    }
}

/// A huge page pool's counters as the model shows them (`HugePages_Total`, `_Free`, `_Rsvd`,
/// `_Surp` in `/proc/meminfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct PoolCounters {
    /// `nr_hugepages`, `HugePages_Total`.
    pub nr: u64,
    /// `free_hugepages`, `HugePages_Free`: the pages no mapping has touched.
    pub free: u64,
    /// `resv_hugepages`, `HugePages_Rsvd`: pages reserved and not yet touched.
    pub rsvd: u64,
    /// `surplus_hugepages`, `HugePages_Surp`: always 0, as overcommit is not modelled.
    pub surplus: u64,
}

impl PoolCounters {
    /// Returns the counters `nr`, `free` and `rsvd`, with no surplus.
    pub(crate) const fn new(nr: u64, free: u64, rsvd: u64) -> Self {
        Self { nr, free, rsvd, surplus: 0 }
    }
}

impl From<PoolView> for PoolCounters {
    fn from(v: PoolView) -> Self {
        Self {
            nr: v.nr,
            free: v.free,
            rsvd: v.rsvd,
            surplus: v.surplus,
        }
    }
}

/// What a directory's sync answers on a filesystem that has aborted
/// ([`SimMachine::fail_commit`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum DirSync {
    /// The abort, where the filesystem reports it there: `EROFS` on btrfs, `EIO` on xfs. ext4
    /// answers `Ok` either way.
    #[default]
    Reports,
    /// `Ok`, having made nothing durable, as xfs and btrfs were each seen to.
    Lies,
}

/// The test's handle on the machine its world simulates.
#[derive(Debug)]
pub struct SimMachine<'w> {
    world: &'w SimWorld,
}

impl SimWorld {
    /// Returns the world's machine: `w.machine().crash()`.
    #[must_use]
    pub fn machine(&self) -> SimMachine<'_> {
        SimMachine { world: self }
    }
}

impl SimMachine<'_> {
    /// Makes the next participant this world starts report the PID of `of`, a participant it
    /// started that has died, with a new start time and a new pidfs inode: a dead owner's PID
    /// coming back, which a real kernel does only once its PID space cycles.
    ///
    /// ```ignore
    /// creator.kill();
    /// creator.wait();
    /// w.machine().reuse_pid("creator");
    /// let retry = w.child("retry").spawn(create);   // its getpid() is creator's
    /// ```
    ///
    /// # Panics
    ///
    /// In a child (only the test process starts participants); when this world started no
    /// participant named `of`; when `of` is still running, or its death not yet seen (wait for
    /// it, or kill it and wait, first).
    #[track_caller]
    pub fn reuse_pid(&self, of: &str) {
        self.world.process().machine.pid_reuse(of);
    }
    /// Returns the model's boot id, as `/proc/sys/kernel/random/boot_id` reads it: a crash makes
    /// a new one.
    #[must_use]
    pub fn boot_id(&self) -> String {
        self.world.process().machine.host.lock().boot_id()
    }
    /// Crashes the machine: every file back to its durable image and every pending namespace
    /// operation reverted; its RAM-backed state wiped (`/dev/shm` and every model mount, the
    /// world's regions, every memfd); a reboot (a new `boot_id`, the pools and runtime knobs back
    /// to the declaration); every value `w.cached` holds computed again at its next call.
    ///
    /// # Panics
    /// While the test process holds any resource of the machine (a mapping, a region, a
    /// descriptor, a kept one too): the test fails, naming each and where it was made, since the
    /// crash would wipe them from under it. Run the code that must die in a child.
    #[track_caller]
    pub fn crash(&self) {
        self.stop("crash");
    }
    /// Reboots the machine cleanly: every file's bytes written back first, so nothing a crash
    /// would lose is lost (but the pages a writeback error dropped, which no page cache holds any
    /// more, and what an aborted filesystem could not write); then what [`crash`](Self::crash)
    /// does: its RAM-backed state wiped, a new boot, every `w.cached` value computed again. What
    /// survives a reboot and not a crash is what the code under test never made durable.
    ///
    /// # Panics
    /// While the test process holds any resource of the machine, as [`crash`](Self::crash) does.
    #[track_caller]
    pub fn reboot(&self) {
        self.stop("reboot");
    }
    /// Fails the cache flush of the block device `device` (a name under `world.host.block`) with
    /// no call of the code under test failing: the unflushed writes of every file on a device
    /// that shares its cache are dropped, and each file's next sync answers `Ok` without them.
    /// The fault `flush: EIO` does the same under a durability point, which answers `EIO`.
    ///
    /// # Panics
    /// When the machine declares no such device; the test fails, naming it.
    #[track_caller]
    pub fn fail_flush(&self, device: &str) {
        let done = self.world.fs_sim().fail_flush(device);
        self.failed("fail_flush", device, done);
    }
    /// Fails the own commit of the filesystem holding `path`, with no call of the code under
    /// test failing (ext4's periodic journal commit): its device's unflushed writes are dropped
    /// and it aborts until the machine's next boot. Each filesystem then answers as it was
    /// measured to: ext4 and btrfs `EROFS` to every call that changes them, xfs `EIO` to every
    /// call; `dir_sync` says what a directory's sync answers on xfs and btrfs.
    ///
    /// # Panics
    /// When `path` is on a RAM-backed mount; the test fails, saying so.
    #[track_caller]
    pub fn fail_commit(&self, path: &str, dir_sync: DirSync) {
        let done = self.world.fs_sim().fail_commit(path, dir_sync == DirSync::Lies);
        self.failed("fail_commit", path, done);
    }
    /// Says that the words of `object` at the bytes `offsets` hold addresses on purpose. A world
    /// of several processes fails the test for any other: each process maps the object at an
    /// address of its own, so one process's address means nothing in the next.
    ///
    /// `object` is the region's name, the file's path, or the name a memory file was made with.
    ///
    /// ```ignore
    /// w.machine().allow_addresses("/board", 64..72);   // the owner's own pointer, read by it alone
    /// ```
    pub fn allow_addresses(&self, object: &str, offsets: Range<u64>) {
        self.world.process().machine.addresses.allow(object, offsets);
    }
    /// Journals the device failure `what` of `on`, or declines one the machine cannot have.
    #[track_caller]
    fn failed(&self, what: &'static str, on: &str, done: io::Result<()>) {
        let journal = &self.world.process().journal;
        match done {
            Ok(()) => journal.record_text("machine", what, on.to_owned()),
            Err(e) => declined_panic(journal.decline("machine", what.into(), format!("`machine.{what}`: {e}"), Location::caller())),
        }
    }
    #[track_caller]
    fn stop(&self, how: &'static str) {
        if self.world.refuses_to_stop(how) {
            return;
        }
        // Every process ends with the machine, before the files go back to what the disk holds.
        self.world.end_processes();
        self.world.starts_over(how, how == "reboot");
    }
}

impl SimWorld {
    /// Declines `machine.<how>` while the test process holds anything of the machine, which would
    /// outlive it, and says whether it did.
    #[track_caller]
    pub(crate) fn refuses_to_stop(&self, how: &'static str) -> bool {
        let process = self.process();
        let mut held: Vec<String> = Vec::new();
        for m in process.maps.whole() {
            held.push(format!("maps {:#x}+{} (made by `{}`)", m.addr, m.len, m.entry));
        }
        for r in process.journal.live_regions() {
            held.push(format!("maps region `{r}`"));
        }
        for h in process.holds.list() {
            held.push(format!("holds {h}"));
        }
        let others = process.machine.processes().into_iter().filter(|p| p.number != process.number);
        for other in others.filter(|p| p.participant.as_resident().is_none()) {
            held.push(format!("shares the machine with the process {}", other.shown()));
        }
        if held.is_empty() {
            return false;
        }
        let msg = process.journal.decline(
            "machine",
            how.into(),
            format!(
                "`machine.{how}`: the test process still {}; drop them, or run that code in a child, which the {how} kills",
                held.join(", ")
            ),
            Location::caller(),
        );
        declined_panic(msg);
        true
    }
    /// Kills every process of the machine but the test's own: no destructor of theirs runs.
    pub(crate) fn end_processes(&self) {
        let process = self.process();
        for resident in process.machine.processes().iter().filter_map(|p| p.participant.as_resident()) {
            resident.dies(ChildOutcome::Signalled(Signal::KILL));
        }
        let children = mem::take(&mut *process.children.lock().unwrap_or_else(PoisonError::into_inner));
        for child in children.iter().filter_map(Weak::upgrade) {
            child.end();
        }
        process.machine.forget_sockets();
    }
    /// The machine's files are what the disk holds, every one of them written back first when the
    /// stop is `clean`; its RAM-backed files are gone; the kernel is another boot's. No process of
    /// the machine runs.
    #[track_caller]
    pub(crate) fn starts_over(&self, how: &'static str, clean: bool) {
        let process = self.process();
        let files = if clean { self.fs_sim().reboot() } else { self.fs_sim().crash() };
        if let Err(e) = files {
            let msg = process.journal.decline("machine", how.into(), format!("`machine.{how}`: restoring the files: {e}"), Location::caller());
            declined_panic(msg);
            return;
        }
        if let Ok(run) = process.machine.run()
            && let Ok(entries) = fs::read_dir(run.join("shm"))
        {
            for e in entries.flatten() {
                let _ = fs::remove_file(e.path());
            }
        }
        let boot = {
            let mut h = process.model();
            h.reboot();
            h.boot_id()
        };
        self.forget_cached();
        process.journal.record_text("machine", how, format!("boot {boot}"));
    }
}
