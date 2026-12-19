//! A test world's mappings: real memory, recorded in the process's view (`w.mappings()`) as the
//! world's kernel maps and unmaps it, the record split when part of a run is unmapped or protected. A
//! huge-page mapping is the host model's
//! stand-in: a memfd sized to the grant the model's pool gives, mapped at an address aligned to
//! the simulated page size, answering hugetlb's range rules; a touch past the grant is the
//! kernel's own `SIGBUS`.

use core::{
    mem::{self, MaybeUninit},
    ptr::NonNull,
};
use std::{
    collections::BTreeMap,
    format, fs, io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    string::{String, ToString},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    vec,
    vec::Vec,
};

use cleantest_machine::ObjectKey;
use worldports::Prot;

use super::host::{Host, bytes};

use cleantest_process::kernel::{self as raw, fd_path};

/// What a mapping is backed by, as the process's view shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MappingBacking {
    /// Anonymous memory.
    Anon,
    /// A file (a memfd included), by its device and inode, and the name `/proc/self/maps` gives.
    File {
        /// `st_dev`.
        dev: u64,
        /// `st_ino`.
        ino: u64,
        /// The path the kernel names it by (`/memfd:x (deleted)`).
        name: String,
    },
}

/// One mapping the process holds, as `w.mappings()` lists it (`/proc/self/maps`'s view, from the
/// world's record).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct LiveMapping {
    /// Its first byte's address.
    pub addr: usize,
    /// Its length in bytes.
    pub len: usize,
    /// Its protection, as last set.
    pub prot: Prot,
    /// What backs it.
    pub backing: MappingBacking,
    /// The huge page size of a huge-page mapping.
    pub huge_page: Option<usize>,
    /// The entry that made it (`os.mmap_anon`).
    pub entry: &'static str,
    /// The site the call was labelled with, if any.
    pub site: Option<&'static str>,
    /// Whether it was kept on purpose (`leak()`).
    pub kept: bool,
}

/// A huge-page object the model accounts: the stand-in memfd and its record. Released in the
/// model when the last mapping of it drops.
pub(crate) struct HugeObject {
    pub(crate) key: ObjectKey,
    pub(crate) page: usize,
    pub(crate) fd: OwnedFd,
    host: Arc<Host>,
    /// Whether the mappings own the object (an anonymous stand-in), so the last one's drop
    /// releases it; a file's object is the file's to release.
    owned: bool,
}
impl HugeObject {
    pub(crate) fn new(host: &Arc<Host>, fd: OwnedFd, key: ObjectKey, page: usize, owned: bool) -> Self {
        Self {
            key,
            page,
            fd,
            host: Arc::clone(host),
            owned,
        }
    }
    /// Returns a stand-in file's object as a mapping holds it: a duplicate of the file's
    /// descriptor, not released when the mapping goes (the file holds it).
    pub(crate) fn file(host: &Arc<Host>, fd: OwnedFd, key: ObjectKey, page: usize) -> Self {
        Self::new(host, fd, key, page, false)
    }
}
impl Drop for HugeObject {
    fn drop(&mut self) {
        let mut h = self.host.lock();
        h.huge_touch(self.key, touched_windows(self.fd.as_fd(), self.page));
        if self.owned {
            h.huge_release(self.key);
        }
    }
}

/// The page-size windows of `fd` that hold data (`SEEK_DATA` per window): the pages touched.
pub(crate) fn touched_windows(fd: BorrowedFd<'_>, page: usize) -> Vec<u64> {
    let mut out = vec![];
    let mut at: i64 = 0;
    loop {
        // SAFETY: `fd` is open for the call; lseek reads no memory.
        let data = unsafe { libc::lseek(fd.as_raw_fd(), at, libc::SEEK_DATA) };
        if data < 0 {
            break;
        }
        let w = data.cast_unsigned() / page as u64;
        out.push(w);
        at = i64::try_from((w + 1) * page as u64).unwrap_or(i64::MAX);
    }
    out
}

/// One live mapping in the registry, or a part of one a call on a range set apart.
#[derive(Clone)]
struct Entry {
    info: LiveMapping,
    huge: Option<Arc<HugeObject>>,
    /// The first address of the mapping the program made, which its parts share.
    made_at: usize,
}

impl Entry {
    const fn end(&self) -> usize {
        self.info.addr + self.info.len
    }
    /// The part of the entry in `[lo, hi)`, if any.
    fn part(&self, lo: usize, hi: usize) -> Option<Self> {
        let (lo, hi) = (lo.max(self.info.addr), hi.min(self.end()));
        (lo < hi).then(|| {
            let mut part = self.clone();
            part.info.addr = lo;
            part.info.len = hi - lo;
            part
        })
    }
    /// Whether `next` goes on where this ends, in the same mapping.
    fn goes_on_in(&self, next: &Self) -> bool {
        self.made_at == next.made_at && self.end() == next.info.addr
    }
    /// Whether the kernel would keep this and `next` as one area.
    fn is_one_with(&self, next: &Self) -> bool {
        self.goes_on_in(next) && self.info.prot == next.info.prot && self.info.kept == next.info.kept
    }
}

/// The end of `[at, at + len)` as the kernel takes it: the end of its last page.
fn end_of(at: usize, len: usize) -> usize {
    let end = at.saturating_add(len);
    end.checked_next_multiple_of(raw::page_size()).unwrap_or(end)
}

/// The process's mappings, as the world records them, by first address: the record the
/// kernel's answers keep, split when part of a run is unmapped.
pub(crate) struct Maps {
    entries: Mutex<BTreeMap<usize, Entry>>,
    /// The huge objects a shared region maps (no entry of its own here): charged by `refresh`
    /// while one lives.
    regions: Mutex<Vec<Weak<HugeObject>>>,
}

/// A recorded run: where it starts, its length, and its huge page size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) addr: usize,
    pub(crate) len: usize,
    pub(crate) huge_page: Option<usize>,
}

impl Maps {
    pub(crate) fn new() -> Self {
        Self {
            entries: Mutex::new(BTreeMap::new()),
            regions: Mutex::new(Vec::new()),
        }
    }
    fn lock(&self) -> MutexGuard<'_, BTreeMap<usize, Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Records a new run.
    pub(crate) fn add(&self, info: LiveMapping, huge: Option<Arc<HugeObject>>) {
        let made_at = info.addr;
        self.lock().insert(made_at, Entry { info, huge, made_at });
    }
    /// The recorded run holding address `at`, if any: what is still mapped around it, without a
    /// gap, of the mapping the program made, whatever the protection of its parts.
    pub(crate) fn run_at(&self, at: usize) -> Option<Run> {
        let l = self.lock();
        let (_, e) = l.range(..=at).next_back()?;
        let huge_page = (at < e.end()).then_some(e.info.huge_page)?;
        let (mut first, mut last) = (e, e);
        for (_, before) in l.range(..e.info.addr).rev() {
            if !before.goes_on_in(first) {
                break;
            }
            first = before;
        }
        for (_, after) in l.range(e.end()..) {
            if !last.goes_on_in(after) {
                break;
            }
            last = after;
        }
        Some(Run {
            addr: first.info.addr,
            len: last.end() - first.info.addr,
            huge_page,
        })
    }
    /// What backs the recorded run holding address `at`, if any does.
    pub(crate) fn backing_at(&self, at: usize) -> Option<MappingBacking> {
        let l = self.lock();
        let (_, e) = l.range(..=at).next_back()?;
        (at < e.end()).then(|| e.info.backing.clone())
    }
    /// Takes `[at, at + len)` out of the record: each entry it overlaps loses that part, keeping
    /// the head and tail around it as entries of their own. Answers the parts taken.
    fn take(l: &mut BTreeMap<usize, Entry>, at: usize, len: usize) -> Vec<Entry> {
        let end = end_of(at, len);
        let hit: Vec<usize> = l.iter().filter(|(_, e)| e.part(at, end).is_some()).map(|(k, _)| *k).collect();
        let mut taken = vec![];
        for e in hit.iter().filter_map(|k| l.remove(k)).collect::<Vec<_>>() {
            for kept in [e.part(0, at), e.part(end, usize::MAX)].into_iter().flatten() {
                l.insert(kept.info.addr, kept);
            }
            taken.extend(e.part(at, end));
        }
        taken
    }
    /// `[at, at + len)` is no longer mapped.
    pub(crate) fn unmapped(&self, at: usize, len: usize) {
        let gone = Self::take(&mut self.lock(), at, len);
        // With no lock: the last of a huge object's mappings settles its pages in the pools.
        drop(gone);
    }
    /// `[at, at + len)` now has protection `prot`: the parts with another one stand apart, and
    /// those of one mapping that are alike again are one, as the kernel keeps its areas.
    pub(crate) fn set_prot(&self, at: usize, len: usize, prot: Prot) {
        let mut l = self.lock();
        for mut e in Self::take(&mut l, at, len) {
            e.info.prot = prot;
            l.insert(e.info.addr, e);
        }
        for (at, e) in mem::take(&mut *l) {
            if let Some(mut before) = l.last_entry()
                && before.get().is_one_with(&e)
            {
                before.get_mut().info.len += e.info.len;
            } else {
                l.insert(at, e);
            }
        }
    }
    /// `[at, at + len)` is kept on purpose: no leak at the world's end.
    pub(crate) fn keep(&self, at: usize, len: usize) {
        let end = end_of(at, len);
        for (_, e) in self.lock().range_mut(at..end) {
            e.info.kept = true;
        }
    }
    /// Every mapping the process holds, by address.
    pub(crate) fn list(&self) -> Vec<LiveMapping> {
        self.lock().values().map(|e| e.info.clone()).collect()
    }
    /// What is still mapped of each mapping the program made, its parts told as one where they
    /// have no gap between them.
    pub(crate) fn whole(&self) -> Vec<LiveMapping> {
        let mut whole: Vec<Entry> = vec![];
        for e in self.lock().values() {
            match whole.last_mut().filter(|w| w.goes_on_in(e)) {
                Some(w) => w.info.len += e.info.len,
                None => whole.push(e.clone()),
            }
        }
        whole.into_iter().map(|e| e.info).collect()
    }
    /// The mappings not kept: each a leak at the world's end.
    pub(crate) fn leaks(&self) -> Vec<String> {
        self.whole()
            .iter()
            .filter(|i| !i.kept)
            .map(|i| format!("{} {:#x}+{} ({})", i.entry, i.addr, bytes(i.len), backing_text(&i.backing)))
            .collect()
    }
    /// Forgets every mapping: the process has ended, and the machine took them back.
    pub(crate) fn clear(&self) {
        let gone = mem::take(&mut *self.lock());
        drop(gone);
    }
    /// Records the huge object a shared region maps, so `refresh` charges its touches.
    pub(crate) fn track(&self, obj: &Arc<HugeObject>) {
        let mut r = self.regions.lock().unwrap_or_else(PoisonError::into_inner);
        r.retain(|w| w.strong_count() > 0);
        r.push(Arc::downgrade(obj));
    }
    /// Every huge object a live mapping or region holds, re-read: its touched windows charged.
    pub(crate) fn refresh(&self, host: &Host) {
        let mut objs: Vec<Arc<HugeObject>> = self.lock().values().filter_map(|e| e.huge.clone()).collect();
        objs.extend(self.regions.lock().unwrap_or_else(PoisonError::into_inner).iter().filter_map(Weak::upgrade));
        let mut h = host.lock();
        for o in objs {
            h.huge_touch(o.key, touched_windows(o.fd.as_fd(), o.page));
        }
    }
}

/// How the journal names a backing.
fn backing_text(b: &MappingBacking) -> String {
    match b {
        MappingBacking::Anon => "anon".to_string(),
        MappingBacking::File { name, .. } => name.clone(),
    }
}

/// The hugetlb range rule: a range of a huge-page mapping must start and end on its page size
/// (or end at the run's end).
pub(crate) fn huge_aligned(run: Run, at: usize, len: usize) -> io::Result<()> {
    let (start, end) = (at - run.addr, at - run.addr + len);
    if let Some(p) = run.huge_page
        && (!start.is_multiple_of(p) || !end.is_multiple_of(p) && end != run.len)
    {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    Ok(())
}

/// Maps `len` bytes of `fd` at an address aligned to `align`: reserve `len + align` with
/// `PROT_NONE`, map the file `MAP_FIXED` at the aligned address inside, unmap the two ends.
pub(crate) fn map_aligned(fd: BorrowedFd<'_>, len: usize, align: usize, prot: i32, flags: i32) -> io::Result<NonNull<u8>> {
    let total = len + align;
    // SAFETY: no `MAP_FIXED`: the kernel picks the address of a new reservation.
    let base = unsafe { raw::mmap(0, total, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE, None, 0) }?;
    let start = base.as_ptr().addr();
    let aligned = start.next_multiple_of(align);
    // SAFETY: `[aligned, aligned + len)` lies inside the reservation just made, which nothing
    // else owns or points into.
    let r = unsafe { raw::mmap(aligned, len, prot, flags | libc::MAP_FIXED, Some(fd), 0) };
    // The trims below unmap parts of a reservation only this function holds: a refusal leaves
    // `PROT_NONE` pages mapped, wasting address space but nothing a caller relies on.
    if r.is_err() {
        // SAFETY: the whole reservation, given up on this failure path.
        let _ = unsafe { raw::munmap(base.as_ptr(), total) };
        return r;
    }
    if aligned > start {
        // SAFETY: the reservation's head, before the file mapping.
        let _ = unsafe { raw::munmap(base.as_ptr(), aligned - start) };
    }
    let end = aligned + len;
    if end < start + total {
        // SAFETY: the reservation's tail, after the file mapping.
        let _ = unsafe { raw::munmap(base.as_ptr().wrapping_add(end - start), start + total - end) };
    }
    r
}

/// The `(st_dev, st_ino)` of `fd`.
pub(crate) fn key_of(fd: BorrowedFd<'_>) -> io::Result<ObjectKey> {
    let mut st = MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `st` is writable; `fd` is open for the call.
    if unsafe { libc::fstat(fd.as_raw_fd(), st.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fstat returned 0, so it filled `st`.
    let st = unsafe { st.assume_init() };
    Ok(ObjectKey { dev: st.st_dev, ino: st.st_ino })
}

/// The kernel's name of `fd` (`/memfd:x (deleted)`).
pub(crate) fn fd_name(fd: BorrowedFd<'_>) -> String {
    fs::read_link(fd_path(fd)).map_or_else(|_| "fd".to_string(), |p| p.display().to_string())
}

/// A new huge-page stand-in: a memfd of `grant` pages of `page` bytes, recorded in the model.
pub(crate) fn huge_object(host: &Arc<Host>, page: usize, named: bool) -> io::Result<(OwnedFd, ObjectKey)> {
    let fd = raw::memfd_create(c"cleantest-hugetlb", libc::MFD_CLOEXEC)?;
    let key = key_of(fd.as_fd())?;
    host.lock().huge_object(key, page, named)?;
    Ok((fd, key))
}

/// Makes a stand-in object an `Arc` its mappings share.
pub(crate) fn shared(host: &Arc<Host>, fd: OwnedFd, key: ObjectKey, page: usize) -> Arc<HugeObject> {
    Arc::new(HugeObject::new(host, fd, key, page, true))
}
