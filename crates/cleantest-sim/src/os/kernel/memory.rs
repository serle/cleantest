//! `SimKernel`'s memory calls: mappings and advice real on the caller's memory and recorded in
//! the process's view (`w.mappings()`); locking, NUMA policy and `MADV_COLLAPSE` answered by the
//! model; a huge-page mapping the model's stand-in, a memfd sized to the pool's grant and mapped
//! at an address aligned to the simulated page. Every call on a range of a huge-page mapping
//! keeps hugetlb's rule (whole pages, else `EINVAL`) before it is made.

use core::{
    ffi::c_int,
    num::NonZeroUsize,
    ops::Range,
    ptr::{self, NonNull},
};
use std::{
    borrow::ToOwned,
    format, fs, io,
    os::fd::{AsFd, BorrowedFd},
    path::PathBuf,
    string::String,
    sync::Arc,
    vec::Vec,
};

use cleantest_machine::ObjectKey;
use worldports::{MapFlags, MlockAllFlags, MsyncFlags, PageCategories, PageScan, PageScanReport, Pid, Prot, Vma};

use super::{Region, SimKernel, frame, split};
use crate::{
    alloc_depth::WorldCall,
    os::{
        host::bytes,
        memory::{HugeObject, LiveMapping, MappingBacking, Run, fd_name, huge_aligned, huge_object, key_of, map_aligned, shared},
    },
    points::Transfer,
    shm::errno_name,
    site,
    world::keys,
};
use cleantest_process::kernel as raw;

/// `MADV_POPULATE_READ` and `_WRITE`: the advice that fault pages in, past a huge-page grant the
/// kernel's own `EFAULT`.
const POPULATE: [c_int; 2] = [raw::MADV_POPULATE_READ, raw::MADV_POPULATE_WRITE];
/// `MADV_COLLAPSE` (Linux 6.1), answered against the model's THP mode and the range's alignment.
const MADV_COLLAPSE: c_int = 25;
/// The PMD huge page `MADV_COLLAPSE` collapses into: 2 MiB on `x86_64`.
const PMD: usize = 2 << 20;

/// Whether `MADV_COLLAPSE` on `[start, start + len)` is accepted, THP allowed. Linux walks the
/// whole PMD huge pages inside the range, from `hstart = round_up(start)` to
/// `hend = round_down(end)`, and answers `EINVAL` exactly when `hstart > hend`: a range with no
/// boundary in `[start, end]` (a few pages inside one huge page). A range that holds a boundary
/// but no whole huge page (`hstart == hend`: 16 KiB from a boundary, or ending at one) walks
/// nothing and answers 0, written or not. A range holding a whole huge page collapses it, which
/// the model takes as answering 0: Linux answers `EINVAL` for a whole huge page the program has
/// never written (no page table to collapse), which the model does not track.
fn collapse_reaches_a_boundary(start: usize, len: usize) -> bool {
    start.next_multiple_of(PMD) <= (start + len) / PMD * PMD
}

impl SimKernel {
    /// The run `[addr, addr + len)` lies in, checked against hugetlb's rule when it is a
    /// huge-page mapping; a range outside every recorded run (a thread's stack) passes.
    pub(super) fn on_run(&self, addr: NonNull<u8>, len: usize) -> io::Result<Option<Run>> {
        let at = addr.addr().get();
        let run = self.process().maps.run_at(at);
        if let Some(r) = run {
            huge_aligned(r, at, len)?;
        }
        Ok(run)
    }

    /// `mmap`: by the typed call it serves. A region's mapping is recorded as the region's; an
    /// anonymous or file mapping as the process's, a huge-page one through the stand-in.
    ///
    /// # Safety
    ///
    /// As `Kernel::mmap`.
    #[track_caller]
    pub(super) unsafe fn map(&self, addr: Option<NonNull<u8>>, len: NonZeroUsize, prot: Prot, flags: MapFlags, fd: Option<BorrowedFd<'_>>, offset: u64) -> io::Result<NonNull<u8>> {
        let entry = frame::entry();
        let at = addr.map_or(0, |a| a.addr().get());
        match entry {
            Some("shm.create" | "shm.open") => self.map_region(len.get(), prot, flags, fd),
            Some("os.mmap_fixed") => {
                self.process().machine.network.unmapped(at, len.get());
                // SAFETY: `MAP_FIXED` over a run the caller owns (this fn's `# Safety`), made as
                // asked: on `Ok` the run is mapped (*Mapped*), on `Err` nothing outside it changed
                // (*No effect on `Err`*), as Linux answers.
                let r = unsafe { raw::mmap(at, len.get(), prot.bits(), flags.bits(), fd, offset) };
                if r.is_ok() {
                    // SAFETY: the run was just mapped so, for this process.
                    unsafe { keys::cover(self.process().number, at, len.get(), prot.bits()) };
                } else {
                    self.process().maps.unmapped(at, len.get());
                }
                r
            }
            _ if flags.bits() & libc::MAP_ANONYMOUS != 0 => {
                let call = entry.map_or("mmap", |e| split(e).1);
                let default = self.host().default_huge();
                match flags.huge_page(default) {
                    Some(page) => self.map_huge(call, addr, len.get(), page, prot, flags),
                    // SAFETY: this fn's own contract (`Kernel::mmap`'s `# Safety`), passed on.
                    None if is_shared(flags) => unsafe { self.map_shared_anon(call, at, len.get(), prot, flags) },
                    None => {
                        // SAFETY: the caller's contract (`Kernel::mmap`'s `# Safety`), passed on:
                        // an anonymous mapping where the kernel picks, or at a hint it refuses when
                        // taken (`MAP_FIXED_NOREPLACE`); *Mapped* is Linux's answer.
                        let p = unsafe { raw::mmap(at, len.get(), prot.bits(), flags.bits(), None, offset) }?;
                        self.record(call, p, len.get(), prot, MappingBacking::Anon, None, None);
                        Ok(p)
                    }
                }
            }
            _ => {
                let fd = fd.ok_or_else(|| io::Error::from_raw_os_error(libc::EBADF))?;
                self.map_file(entry.map_or("mmap", |e| split(e).1), fd, offset, len.get(), prot, flags)
            }
        }
    }

    /// Records a run the process now holds.
    #[expect(clippy::too_many_arguments, reason = "one record's fields, named at the one call site each")]
    fn record(&self, call: &'static str, p: NonNull<u8>, len: usize, prot: Prot, backing: MappingBacking, huge_page: Option<usize>, huge: Option<Arc<HugeObject>>) {
        let info = LiveMapping {
            addr: p.addr().get(),
            len,
            prot,
            backing,
            huge_page,
            entry: call,
            site: site::current(),
            kept: false,
        };
        // SAFETY: the run was just mapped so, for this process.
        unsafe { keys::cover(self.process().number, info.addr, len, prot.bits()) };
        self.process().maps.add(info, huge);
        frame::note(|n| n.answer = Some(format!("{:#x}", p.addr().get())));
    }

    /// Declines a `call` that would take pages of `page` bytes from a pool of the test's machine in
    /// a child that is a process of its own: the pools are counted in the test's process, so the
    /// pages would be nobody's to count, and past the pool's end they would still be given. An empty
    /// pool has none to count: `ENOMEM`, as in the test.
    #[track_caller]
    pub(super) fn refuse_uncharged(&self, call: &str, page: usize) -> io::Result<()> {
        match self.process().participant.child_side().and_then(|side| side.pool(page)) {
            None => return Ok(()),
            Some(pool) if pool.nr == 0 => return Err(io::Error::from_raw_os_error(libc::ENOMEM)),
            Some(_) => {}
        }
        self.decline(
            format!("{call} (huge pages of {})", bytes(page)),
            "a real child process reads the test's huge-page pools and cannot take from them, so this call would be given pages the pool may not have; it is refused instead: make the huge pages in the test and share them with the child, or start the child in a scheduled run, where it is charged".to_owned(),
        )
    }

    /// A huge-page anonymous mapping: the model's stand-in, reserved (or granted, with
    /// `MAP_NORESERVE`) from the model's pool, a memfd sized to the grant, mapped aligned with the
    /// sharing asked for (a private one copies on write, as hugetlb's does). `len` is whole pages
    /// already: the typed call rounds it by `default_huge_page`. A hint taken as given
    /// (`MAP_FIXED_NOREPLACE`) keeps hugetlb's rules: aligned to the page, else `EINVAL`, and
    /// mapped exactly there, else the kernel's `EEXIST`.
    fn map_huge(&self, call: &'static str, addr: Option<NonNull<u8>>, len: usize, page: usize, prot: Prot, flags: MapFlags) -> io::Result<NonNull<u8>> {
        let fixed = addr.filter(|_| flags.bits() & libc::MAP_FIXED_NOREPLACE != 0).map(|a| a.addr().get());
        if fixed.is_some_and(|at| !at.is_multiple_of(page)) {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        self.refuse_uncharged(call, page)?;
        let host = Arc::clone(&self.process().machine.host);
        let accounted = self.host().is_accounted();
        if !page.is_power_of_two() || (accounted && !self.host().has_pool(page)) {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let pages = (len / page) as u64;
        let (fd, key) = if accounted {
            huge_object(&host, page, false)?
        } else {
            let fd = raw::memfd_create(c"cleantest-hugetlb", libc::MFD_CLOEXEC)?;
            let key = key_of(fd.as_fd())?;
            (fd, key)
        };
        let obj = shared(&host, fd, key, page);
        let grant = if !accounted {
            pages
        } else if flags.contains(MapFlags::NORESERVE) {
            self.host().huge_grant(key, pages)?
        } else {
            self.host().huge_reserve(key, pages)?;
            pages
        };
        raw::ftruncate(obj.fd.as_fd(), grant * page as u64)?;
        let sharing = flags.bits() & (libc::MAP_SHARED | libc::MAP_PRIVATE);
        let p = match fixed {
            // SAFETY: `MAP_FIXED_NOREPLACE` replaces nothing: the kernel maps the stand-in at `at`
            // or answers `EEXIST` with nothing changed (*Mapped* at `addr`, *No effect on `Err`*).
            Some(at) => unsafe { raw::mmap(at, len, prot.bits(), sharing | libc::MAP_FIXED_NOREPLACE, Some(obj.fd.as_fd()), 0) }?,
            None => map_aligned(obj.fd.as_fd(), len, page, prot.bits(), sharing)?,
        };
        self.process().state().hugetlb_bytes += len as u64;
        self.record(call, p, len, prot, MappingBacking::Anon, Some(page), Some(obj));
        Ok(p)
    }

    /// A shared anonymous mapping: the real one, which Linux backs with a shmem object, its key
    /// read from the kernel's own `/proc/self/maps` line for it. Its `(st_dev, st_ino)` is the key
    /// a futex word in it takes in every process that inherits it across a fork, and the
    /// record names it `/dev/zero (deleted)`, as that line does. Being Linux's own mapping, it
    /// fails only where Linux's does.
    ///
    /// # Safety
    ///
    /// As `Kernel::mmap`: `at` and `flags` as the anonymous mapping asked for them.
    unsafe fn map_shared_anon(&self, call: &'static str, at: usize, len: usize, prot: Prot, flags: MapFlags) -> io::Result<NonNull<u8>> {
        // SAFETY: the caller's contract (this fn's `# Safety`, `Kernel::mmap`'s), passed on: the
        // anonymous mapping as asked; *Mapped* is Linux's answer.
        let p = unsafe { raw::mmap(at, len, prot.bits(), flags.bits(), None, 0) }?;
        let Some(key) = shmem_key(p.addr().get()) else {
            // SAFETY: the run just mapped, which nothing else has seen, given back.
            let _ = unsafe { raw::munmap(p.as_ptr(), len) };
            return Err(io::Error::other(
                "a shared anonymous mapping: the kernel's `/proc/self/maps` gives no line for the mapping just made, so its shmem object's key is unknown",
            ));
        };
        let backing = MappingBacking::File {
            dev: key.dev,
            ino: key.ino,
            name: SHARED_ANON_NAME.to_owned(),
        };
        self.record(call, p, len, prot, backing, None, None);
        Ok(p)
    }

    /// A file mapping: real; a huge-page stand-in file keeps hugetlb's rules and reserves from
    /// the model's pool, mapped aligned. `len` is whole pages already: the typed call rounds it by
    /// the page `fstatfs` answers.
    fn map_file(&self, call: &'static str, fd: BorrowedFd<'_>, offset: u64, len: usize, prot: Prot, flags: MapFlags) -> io::Result<NonNull<u8>> {
        let key = key_of(fd)?;
        let backing = MappingBacking::File {
            dev: key.dev,
            ino: key.ino,
            name: fd_name(fd),
        };
        let huge = self.host().huge_files.get(&key).copied();
        let Some(page) = huge else {
            // SAFETY: no `MAP_FIXED` (the typed call refuses it): the kernel picks the address;
            // *Mapped* is Linux's answer.
            let p = unsafe { raw::mmap(0, len, prot.bits(), flags.bits() & !libc::MAP_HUGETLB, Some(fd), offset) }?;
            self.record(call, p, len, prot, backing, None, None);
            return Ok(p);
        };
        if !offset.is_multiple_of(page as u64) {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        if !flags.contains(MapFlags::NORESERVE) {
            self.host().huge_reserve(key, (len / page) as u64)?;
        }
        let dup = raw::dup_cloexec(fd)?;
        let p = map_aligned(dup.as_fd(), len, page, prot.bits(), flags.bits() & !libc::MAP_HUGETLB)?;
        let obj = Arc::new(HugeObject::file(&Arc::clone(&self.process().machine.host), dup, key, page));
        self.record(call, p, len, prot, backing, Some(page), Some(obj));
        Ok(p)
    }

    /// A region's shared mapping: real, recorded as the region named by the open call, with the
    /// huge-page object its `ftruncate` reserved.
    fn map_region(&self, len: usize, prot: Prot, flags: MapFlags, fd: Option<BorrowedFd<'_>>) -> io::Result<NonNull<u8>> {
        // SAFETY: no `MAP_FIXED` (`PosixShm` maps where the kernel picks): a new shared mapping of
        // the region's descriptor; *Mapped* is Linux's answer.
        let p = unsafe { raw::mmap(0, len, prot.bits(), flags.bits(), fd, 0) }?;
        let (name, huge) = frame::note(|n| (n.region.clone().unwrap_or_default(), n.object.take())).unwrap_or_default();
        if let Some(h) = &huge {
            self.process().maps.track(h);
        }
        let id = self.process().journal.region_mapped(&name);
        // SAFETY: the run was just mapped so, for this process.
        unsafe { keys::cover(self.process().number, p.addr().get(), len, prot.bits()) };
        self.regions().insert(p.addr().get(), Region { name, len, id, _huge: huge });
        Ok(p)
    }

    /// `munmap`: in a typed call, hugetlb's rule first and the record after; with no call open, a
    /// resource's release: a region's is journaled as the region's (`shm.unmap orders`), any
    /// other as a drop (`os.munmap 0x7f…+4KiB (drop)`).
    ///
    /// # Safety
    ///
    /// As `Kernel::munmap`.
    pub(super) unsafe fn unmap(&self, addr: NonNull<u8>, len: NonZeroUsize) -> io::Result<()> {
        let at = addr.addr().get();
        let Some(entry) = frame::entry() else {
            let _world = WorldCall::enter();
            // SAFETY: as above: the caller's run, given up (this fn's `# Safety`).
            return unsafe { self.release_run(addr, len) };
        };
        if entry == "os.munmap" {
            self.on_run(addr, len.get())?;
        }
        self.search_mapped(at, len.get());
        self.process().machine.network.unmapped(at, len.get());
        // SAFETY: the caller's run, given up (this fn's `# Safety`); a refusal above is made
        // before the call (*No effect on `Err`*), and the call is Linux's.
        unsafe { raw::munmap(addr.as_ptr(), len.get()) }?;
        self.process().maps.unmapped(at, len.get());
        Ok(())
    }

    /// A resource's release of its run.
    ///
    /// # Safety
    ///
    /// As `Kernel::munmap`.
    unsafe fn release_run(&self, addr: NonNull<u8>, len: NonZeroUsize) -> io::Result<()> {
        let at = addr.addr().get();
        let region = self.regions().remove(&at);
        match &region {
            Some(region) => self.search(at, len.get(), &region.name),
            None => self.search_mapped(at, len.get()),
        }
        self.process().machine.network.unmapped(at, len.get());
        // SAFETY: the run the dropping resource owned, given up once (this fn's `# Safety`).
        let r = unsafe { raw::munmap(addr.as_ptr(), len.get()) };
        let process = self.process();
        if let Some(region) = region {
            process.journal.region_unmapped(region.id, &region.name);
            return r;
        }
        if r.is_ok() {
            process.maps.unmapped(at, len.get());
        }
        if !process.journal.is_closed() {
            let err = r.as_ref().err().map_or_else(String::new, |e| format!(" {}", errno_name(e)));
            process.journal.record_text("os", "munmap", format!("{at:#x}+{}{err} (drop)", bytes(len.get())));
        }
        r
    }

    /// `mprotect`: real; the run's protection recorded.
    ///
    /// # Safety
    ///
    /// As `Kernel::mprotect`.
    pub(super) unsafe fn protect(&self, addr: NonNull<u8>, len: usize, prot: Prot) -> io::Result<()> {
        self.on_run(addr, len)?;
        // SAFETY: the caller's contract (`Kernel::mprotect`'s `# Safety`); the change is on the
        // range given (*In range*).
        unsafe { raw::mprotect(addr.as_ptr(), len, prot.bits()) }?;
        self.process().maps.set_prot(addr.addr().get(), len, prot);
        Ok(())
    }

    /// `madvise`: real, but `MADV_COLLAPSE`, answered against the model's THP mode and Linux's
    /// alignment rule ([`collapse_reaches_a_boundary`]). A populate's touched huge pages are
    /// charged.
    ///
    /// # Safety
    ///
    /// As `Kernel::madvise`.
    pub(super) unsafe fn advise(&self, addr: NonNull<u8>, len: usize, advice: c_int) -> io::Result<()> {
        self.on_run(addr, len)?;
        if advice == MADV_COLLAPSE {
            let allowed = self.model().allows_thp() && collapse_reaches_a_boundary(addr.addr().get(), len);
            return if allowed { Ok(()) } else { Err(io::Error::from_raw_os_error(libc::EINVAL)) };
        }
        // SAFETY: the caller's contract (`Kernel::madvise`'s `# Safety`); the advice is on the
        // range given (*In range*).
        let r = unsafe { raw::madvise(addr.as_ptr(), len, advice) };
        if POPULATE.contains(&advice) {
            self.process().maps.refresh(&self.process().machine.host);
        }
        r
    }

    /// `msync`: real; with `MS_SYNC`, a durability point of the files it maps.
    pub(super) fn sync(&self, addr: NonNull<u8>, len: usize, flags: MsyncFlags) -> io::Result<()> {
        self.on_run(addr, len)?;
        raw::msync(addr.as_ptr(), len, flags.bits())?;
        if !flags.contains(MsyncFlags::SYNC) {
            return Ok(());
        }
        let process = self.process();
        // A lie (`os.msync: { lie: true }`) answers `Ok` and records no image.
        if process
            .machine
            .faults
            .fire_transfer(&process.name, "os.msync", site::current(), None, process.machine.since_run_began())
            == Some(Transfer::Lie)
        {
            process.journal.record_text("os", "msync", format!("{:#x}+{len} ok, a lie: nothing made durable", addr.addr()));
            return Ok(());
        }
        for (path, span) in file_ranges(addr.addr().get(), len) {
            self.state.fs.durable_range(&path, span)?;
        }
        Ok(())
    }

    /// An `msync(MS_SYNC)` over `[addr, addr + len)` that answered the writeback error `errno`:
    /// each file range under it records the error, so a retry cannot make the lost
    /// pages durable.
    pub(crate) fn sync_failed(&self, addr: usize, len: usize, errno: i32) -> io::Result<()> {
        for (path, span) in file_ranges(addr, len) {
            self.state.fs.writeback_failed_range(&path, span, errno)?;
        }
        Ok(())
    }

    /// `mlock` and `mlock2`: modelled, charged against `RLIMIT_MEMLOCK`; nothing locked for real.
    pub(super) fn lock_range(&self, addr: NonNull<u8>, len: usize) -> io::Result<()> {
        self.on_run(addr, len)?;
        self.model().lock_bytes(len as u64)
    }
    /// `munlock`: modelled.
    pub(super) fn unlock_range(&self, addr: NonNull<u8>, len: usize) -> io::Result<()> {
        self.on_run(addr, len)?;
        self.process().state().unlock_bytes(len as u64);
        Ok(())
    }
    /// `mlockall`: modelled; `MCL_CURRENT` charges every mapping the process holds.
    pub(super) fn lock_all(&self, flags: MlockAllFlags) -> io::Result<()> {
        if flags.bits() & libc::MCL_CURRENT == 0 {
            return Ok(());
        }
        let held: u64 = self.process().maps.list().iter().map(|m| m.len as u64).sum();
        let mut h = self.model();
        let add = held.saturating_sub(h.own.locked);
        h.lock_bytes(add)
    }
    /// `move_pages`: modelled: each page's node from the policy, a move to an absent node
    /// `-ENODEV` in its status. The model has no shared pages to tell apart, so it reads no flag.
    pub(super) fn move_modelled(&self, pid: Option<Pid>, pages: &[usize], nodes: Option<&[i32]>, status: &mut [i32]) -> io::Result<()> {
        if status.len() != pages.len() || nodes.is_some_and(|n| n.len() != pages.len()) {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let h = self.model();
        if let Some(p) = pid
            && p != h.own.getpid()
        {
            return Err(io::Error::from_raw_os_error(libc::ESRCH));
        }
        for (i, s) in status.iter_mut().enumerate() {
            *s = match nodes {
                Some(n) if h.node_online(n[i]) => n[i],
                Some(_) => -libc::ENODEV,
                None => h.own.node_of_page(),
            };
        }
        Ok(())
    }

    /// `PAGEMAP_SCAN`: real, on the stand-in's pages: a huge-page mapping's pages in memory are
    /// reported `HUGE`, as the kernel reports a hugetlb page. A scan by address over a world
    /// mapping is declined: it would read the stand-in's base pages.
    #[track_caller]
    pub(super) fn scan(&self, base: usize, range: Range<usize>, scan: &PageScan) -> io::Result<PageScanReport> {
        if base == 0 {
            if let Some(m) = self.process().maps.list().into_iter().find(|m| m.addr < range.end && range.start < m.addr + m.len) {
                let why = format!(
                    "the range holds the world's mapping at {:#x}+{} ({}): a world mapping is scanned through `pagemap_scan(map, range, ..)`, which answers as the model has its pages",
                    m.addr, m.len, m.entry
                );
                return self.decline(format!("pagemap_scan_addresses {:#x}..{:#x}", range.start, range.end), why);
            }
            return raw::pagemap_scan(0, range, scan);
        }
        let run = match NonNull::new(ptr::without_provenance_mut::<u8>(base + range.start)) {
            Some(at) => self.on_run(at, range.end - range.start)?,
            None => None,
        };
        let mut s = raw::pagemap_scan(base, range, scan)?;
        if run.is_some_and(|r| r.huge_page.is_some()) && scan.reports(PageCategories::HUGE) {
            for region in s.regions.iter_mut().filter(|g| g.categories.contains(PageCategories::PRESENT)) {
                region.categories = region.categories | PageCategories::HUGE;
            }
        }
        Ok(s)
    }

    /// `PROCMAP_QUERY`: the kernel's answer. An area of a huge-page mapping's stand-in is told
    /// as hugetlb's: its pages are the model's, and it ends where that mapping does.
    pub(super) fn area_at(&self, address: usize) -> io::Result<Option<Vma>> {
        let mut area = raw::procmap_query(address)?;
        let run = self.process().maps.list().into_iter().find(|m| (m.addr..m.addr + m.len).contains(&address));
        if let (Some(area), Some((run, page))) = (area.as_mut(), run.and_then(|m| m.huge_page.map(|p| (m, p)))) {
            area.page_size = page;
            area.range = area.range.start.max(run.addr)..area.range.end.min(run.addr + run.len);
        }
        Ok(area)
    }
}

/// The name `/proc/self/maps` gives a shared anonymous mapping's shmem object.
const SHARED_ANON_NAME: &str = "/dev/zero (deleted)";

/// The shmem object's key of the mapping that starts at `addr`, from its `/proc/self/maps` line
/// (`start-end perms offset major:minor inode name`).
fn shmem_key(addr: usize) -> Option<ObjectKey> {
    let maps = fs::read_to_string("/proc/self/maps").ok()?;
    let head = format!("{addr:08x}-");
    let line = maps.lines().find(|l| l.starts_with(&head))?;
    let mut f = line.split_whitespace().skip(3);
    let (major, minor) = f.next()?.split_once(':')?;
    let ino = f.next()?.parse().ok()?;
    let dev = libc::makedev(u32::from_str_radix(major, 16).ok()?, u32::from_str_radix(minor, 16).ok()?);
    Some(ObjectKey { dev, ino })
}

/// Whether `flags` asks for a shared mapping (`MAP_SHARED` or `MAP_SHARED_VALIDATE`).
fn is_shared(flags: MapFlags) -> bool {
    matches!(flags.bits() & libc::MAP_TYPE, libc::MAP_SHARED | libc::MAP_SHARED_VALIDATE)
}

/// The file ranges under `[at, at + len)`, from `/proc/self/maps`: the bytes an `msync` of that
/// range writes back, by the file each run maps (the crash model records exactly those).
fn file_ranges(at: usize, len: usize) -> Vec<(PathBuf, Range<u64>)> {
    let end = at + len;
    let Ok(text) = fs::read_to_string("/proc/self/maps") else { return Vec::new() };
    let mut out = Vec::new();
    for line in text.lines() {
        let mut f = line.split_whitespace();
        let (Some(span), Some(_), Some(off), Some(_), Some(ino)) = (f.next(), f.next(), f.next(), f.next(), f.next()) else {
            continue;
        };
        let path: Vec<&str> = f.collect();
        if ino == "0" || path.is_empty() {
            continue;
        }
        let Some((a, b)) = span.split_once('-') else { continue };
        let (Ok(a), Ok(b), Ok(off)) = (usize::from_str_radix(a, 16), usize::from_str_radix(b, 16), u64::from_str_radix(off, 16)) else {
            continue;
        };
        let (lo, hi) = (a.max(at), b.min(end));
        if lo >= hi {
            continue;
        }
        let start = off + (lo - a) as u64;
        out.push((PathBuf::from(path.join(" ")), start..start + (hi - lo) as u64));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{PMD, collapse_reaches_a_boundary};

    /// Linux's answers, probed on a 7.0 kernel (THP `madvise`): a run inside one huge page is
    /// `EINVAL`; one starting at, ending at or spanning a boundary, a single page at one, or a
    /// whole written huge page, is 0.
    #[test]
    fn a_collapse_is_accepted_only_for_a_range_holding_a_boundary() {
        let page = 4096;
        let base = 7 * PMD;
        assert!(!collapse_reaches_a_boundary(base + page, 4 * page));
        assert!(!collapse_reaches_a_boundary(base + PMD / 2, 4 * page));
        assert!(collapse_reaches_a_boundary(base, 4 * page));
        assert!(collapse_reaches_a_boundary(base, page));
        assert!(collapse_reaches_a_boundary(base - 2 * page, 4 * page));
        assert!(collapse_reaches_a_boundary(base, PMD));
        assert!(collapse_reaches_a_boundary(base - 4 * page, 4 * page));
        assert!(!collapse_reaches_a_boundary(base - 5 * page, 4 * page));
    }
}
