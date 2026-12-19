//! Where a world's files live: one directory per world, in RAM while the test runs, moved to
//! `target/cleantest/` when the test fails or its process is killed.
//!
//! ```text
//! /dev/shm/cleantest-<uid>/                       one per user: mode 0700, owned by the user
//!   <pid>-<start>-<target hash>/                  one per test process and target directory
//!     <slug>-<ordinal>/                           one per world (the test's first world is 0)
//!       journal.txt                               every effect, written as it happens
//!       fs/  shm/                                 the test's files and shared regions
//!     <slug>-<ordinal>.seed-<seed> -> <slug>-<ordinal>   the seed of its scheduled run (a link)
//!   <pid>-<start>-<target hash>.reaping-<pid>-<start>   a dead process's directory, claimed
//! <target>/cleantest/<slug>-<ordinal>/            kept: the test failed, or its process was killed;
//!                                                 its label beside it, as above
//! ```
//!
//! Every path here is derived from the run's own names: none is read from a file.

mod label;

use std::{
    borrow::ToOwned,
    collections::BTreeMap,
    env, format, fs, io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    process,
    string::{String, ToString},
    sync::{Mutex, OnceLock, PoisonError},
    vec,
    vec::Vec,
};

use cleantest_machine::TMPFS_MAGIC;
use worldports::StatFs;

use super::TestId;

use cleantest_process::kernel::statfs_of;
#[cfg(test)]
pub(crate) use label::{labelled, world_of};

/// The directories of one world.
pub(crate) struct Dirs {
    /// `<slug>-<ordinal>`, and then `/<machine>` for one of several.
    name: String,
    /// The test's n-th world (0, 1, …).
    ordinal: u32,
    kept: PathBuf,
    /// The world's directory, once made (at the world's build; under Miri at its first file).
    run: OnceLock<PathBuf>,
    /// The seed of the scheduled run the world joined last: its directory's label.
    seed: Mutex<Option<u64>>,
}

/// How many worlds each test of this process has built: a test's second world is its
/// ordinal 1, so two worlds of one test never share a directory.
static ORDINALS: Mutex<BTreeMap<String, u32>> = Mutex::new(BTreeMap::new());

/// Held while a world makes its directory in the process's directory, and while an ending world
/// removes the process's directory when it is the last: otherwise one world's end could remove
/// the process's directory between another's making it and making its own inside it.
static PROCESS_DIR: Mutex<()> = Mutex::new(());

impl Dirs {
    pub(crate) fn new(id: &TestId) -> Self {
        let ordinal = Self::next_ordinal(id);
        Self::named(format!("{}-{ordinal}", id.slug()), ordinal)
    }
    /// The directories of machine `name` of the several that are world `ordinal` of test `id`: a
    /// folder in that world's.
    pub(crate) fn of_machine(id: &TestId, ordinal: u32, name: &str) -> Self {
        Self::named(format!("{}-{ordinal}/{name}", id.slug()), ordinal)
    }
    /// Takes the number of the next world of test `id`.
    pub(crate) fn next_ordinal(id: &TestId) -> u32 {
        let mut ordinals = ORDINALS.lock().unwrap_or_else(PoisonError::into_inner);
        let next = ordinals.entry(id.slug()).or_insert(0);
        let ordinal = *next;
        *next += 1;
        ordinal
    }
    fn named(name: String, ordinal: u32) -> Self {
        Self {
            kept: kept_root().join(&name),
            name,
            ordinal,
            run: OnceLock::new(),
            seed: Mutex::new(None),
        }
    }
    /// The directories of the world at `dir`, which another process made: a child's. Its end
    /// leaves the directory to the process that made it.
    pub(crate) fn joined(dir: &Path) -> Self {
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let ordinal = name.rsplit_once('-').and_then(|(_, n)| n.parse().ok()).unwrap_or(0);
        Self {
            kept: kept_root().join(&name),
            name,
            ordinal,
            run: OnceLock::from(dir.to_path_buf()),
            seed: Mutex::new(None),
        }
    }
    /// The world's directory, made on the first call. The first world a process makes first
    /// moves the directories of killed test processes of the same target to `target/`.
    pub(crate) fn run(&self) -> io::Result<&Path> {
        if let Some(p) = self.run.get() {
            return Ok(p);
        }
        let _held = PROCESS_DIR.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = process_root()?.join(&self.name);
        let _ = fs::remove_dir_all(&dir);
        fs::DirBuilder::new().mode(0o700).recursive(true).create(&dir)?;
        Ok(self.run.get_or_init(|| dir))
    }
    /// Labels the world's directory, if made, with the seed of the run it joined.
    pub(crate) fn ran_under(&self, seed: u64) {
        let mut label = self.seed.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(dir) = self.made()
            && label.replace(seed) != Some(seed)
        {
            label::set(dir, Some(seed));
        }
    }
    /// Which of its test's worlds this is: the first is 0.
    pub(crate) fn ordinal(&self) -> u32 {
        self.ordinal
    }
    /// The name of the world's directory, which no other world of this process has.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }
    /// The world's directory if it was made.
    pub(crate) fn made(&self) -> Option<&Path> {
        self.run.get().map(PathBuf::as_path)
    }
    /// Where the evidence goes, absolute.
    pub(crate) fn kept(&self) -> &Path {
        &self.kept
    }
    /// Returns where the evidence goes, as a report shows it (see [`shown`]).
    pub(crate) fn kept_shown(&self) -> String {
        shown(&self.kept, target_dir())
    }
    /// The world ended: keep its directory as evidence (`journal` is its record), or remove it.
    pub(crate) fn end(&self, keep: bool, journal: &[String]) {
        let seed = self.seed.lock().unwrap_or_else(PoisonError::into_inner).take();
        if keep {
            let _ = keep_into(self.made(), &self.kept, &journal.join("\n"), seed);
        }
        if let Some(run) = self.made() {
            if seed.is_some() {
                label::set(run, None);
            }
            let _ = fs::remove_dir_all(run);
            // The process's directory goes with its last world, and a world's with its last machine.
            let _held = PROCESS_DIR.lock().unwrap_or_else(PoisonError::into_inner);
            let above = run.ancestors().skip(1).take(Path::new(&self.name).components().count());
            for dir in above {
                let _ = fs::remove_dir(dir);
            }
        }
    }
}

/// Copies `run` (if made) and the journal `lines` into `kept`, whole or not at all: the copy is
/// made beside it under a name of this process's, then renamed into place. Its label is `seed`;
/// one an earlier failure left is removed.
fn keep_into(run: Option<&Path>, kept: &Path, lines: &str, seed: Option<u64>) -> io::Result<()> {
    let parent = kept.parent().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".{}.tmp-{}", kept.file_name().unwrap_or_default().to_string_lossy(), process::id()));
    let _ = fs::remove_dir_all(&tmp);
    match run {
        Some(r) => copy_tree(r, &tmp)?,
        None => fs::create_dir_all(&tmp)?,
    }
    let mut text = lines.to_owned();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    fs::write(tmp.join("journal.txt"), text)?;
    let _ = fs::remove_dir_all(kept);
    fs::rename(&tmp, kept)?;
    label::set(kept, seed);
    Ok(())
}

/// Append `line` to the journal of the evidence at `kept`, making the evidence if the world
/// kept none: a declined call made after the world's end (by a thread the SUT left running) is
/// never lost.
pub(crate) fn note_after_end(kept: &Path, journal: &[String], line: &str) {
    if !kept.join("journal.txt").exists() {
        let _ = keep_into(None, kept, &journal.join("\n"), None);
    }
    let mut j = fs::read_to_string(kept.join("journal.txt")).unwrap_or_default();
    j.push_str(line);
    j.push('\n');
    let _ = fs::write(kept.join("journal.txt"), j);
}

/// The build's target directory, absolute, resolved once: the directory cargo built this test
/// binary in (the nearest ancestor of the binary holding cargo's `CACHEDIR.TAG`, Miri's own
/// `target/miri` read as the target above it); without a readable binary path (Miri's
/// isolation), `CARGO_TARGET_DIR` (a relative one is relative to the workspace root, the
/// nearest ancestor of the package holding a `Cargo.lock`), else `<workspace root>/target`.
pub(crate) fn target_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        if let Ok(exe) = env::current_exe()
            && let Some(t) = exe.ancestors().skip(1).find(|a| a.join("CACHEDIR.TAG").is_file())
        {
            return match t.parent() {
                Some(up) if t.file_name().is_some_and(|n| n == "miri") && up.join("CACHEDIR.TAG").is_file() => up.to_path_buf(),
                _ => t.to_path_buf(),
            };
        }
        let manifest = env::var_os("CARGO_MANIFEST_DIR").map_or_else(|| env::current_dir().unwrap_or_default(), PathBuf::from);
        let root = manifest.ancestors().find(|a| a.join("Cargo.lock").is_file()).unwrap_or(&manifest).to_path_buf();
        match env::var_os("CARGO_TARGET_DIR").map(PathBuf::from) {
            Some(d) if d.is_absolute() => d,
            Some(d) => root.join(d),
            None => root.join("target"),
        }
    })
}

/// Returns `path` as a report shows it: under the build's target directory `target`, written
/// from `target/` on whatever that directory is named (`CARGO_TARGET_DIR=/b/x` shows
/// `/b/x/cleantest/w` as `target/cleantest/w`), so it reads the same on every machine; else
/// absolute.
pub(crate) fn shown(path: &Path, target: &Path) -> String {
    match path.strip_prefix(target) {
        Ok(rest) => Path::new("target").join(rest).display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

/// `<target>/cleantest/`: where kept evidence goes.
pub(crate) fn kept_root() -> PathBuf {
    target_dir().join("cleantest")
}

/// Returns the base a user's root of worlds goes under.
///
/// `/dev/shm` when it has 256 MiB free (a container's default is 64 MiB), else
/// `$XDG_RUNTIME_DIR` when that is a tmpfs with 256 MiB free, else the system's temporary
/// directory. `shm` and `runtime` are what `statfs` said of each (`None`: missing or unset).
pub(crate) fn choose_base(shm: Option<StatFs>, runtime: Option<(PathBuf, StatFs)>, temp: PathBuf) -> PathBuf {
    let roomy = |s: &StatFs| s.blocks_free.saturating_mul(s.block_size) >= 256 << 20;
    if shm.is_some_and(|s| roomy(&s)) {
        return PathBuf::from("/dev/shm");
    }
    if let Some((dir, s)) = runtime
        && s.fs_type == TMPFS_MAGIC
        && roomy(&s)
    {
        return dir;
    }
    temp
}

/// Returns this user's root of running worlds: `cleantest-<uid>/` under [`choose_base`]'s base.
///
/// Made with mode 0700, and used only when it is a real directory this user owns with mode
/// 0700: `/dev/shm` is writable by every user, and a root someone else made could read or
/// replace this user's files.
fn user_root() -> io::Result<PathBuf> {
    if cfg!(miri) {
        return Ok(env::temp_dir().join("cleantest-miri"));
    }
    // SAFETY: `getuid` has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let runtime = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).and_then(|d| statfs_of(&d).ok().map(|s| (d, s)));
    let base = choose_base(statfs_of(Path::new("/dev/shm")).ok(), runtime, env::temp_dir());
    let root = base.join(format!("cleantest-{uid}"));
    match fs::DirBuilder::new().mode(0o700).create(&root) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let m = fs::symlink_metadata(&root)?;
    if !m.file_type().is_dir() || m.uid() != uid || m.mode() & 0o777 != 0o700 {
        let kind = if m.file_type().is_symlink() {
            "a symbolic link"
        } else if m.file_type().is_dir() {
            "a directory"
        } else {
            "a file"
        };
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is {kind} owned by uid {} with mode {:o}, not a directory this user (uid {uid}) owns with mode 700: another user could read or replace the test's files; remove it and run again",
                root.display(),
                m.uid(),
                m.mode() & 0o7777
            ),
        ));
    }
    Ok(root)
}

/// When process `pid` started, in clock ticks since boot (`/proc/<pid>/stat`, field 22): with
/// the pid, it names one process for ever, though the pid is reused.
fn start_of(pid: &str) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name, field 2, is in parentheses and may hold spaces: count from its end.
    let rest = stat.get(stat.rfind(')')? + 2..)?;
    rest.split(' ').nth(19)?.parse().ok()
}

/// This process's `<pid>-<start>`: the test process's, read once; a child `fork_with` forked
/// (whose copy of the cache names its parent) reads its own at each call.
fn me() -> String {
    static ME: OnceLock<(u32, String)> = OnceLock::new();
    let pid = process::id();
    let read = || {
        let start = if cfg!(miri) { 0 } else { start_of("self").unwrap_or(0) };
        (pid, format!("{pid}-{start}"))
    };
    match ME.get_or_init(read) {
        (cached, me) if *cached == pid => me.clone(),
        _ => read().1,
    }
}

/// Whether the process `<pid>-<start>` is still running (the same process, not a later one
/// given its pid).
fn is_alive(pid_start: &str) -> bool {
    let Some((pid, start)) = pid_start.split_once('-') else { return false };
    start_of(pid).is_some_and(|s| s.to_string() == start)
}

/// FNV-1a of the target directory: the worlds of one checkout's runs share it.
pub(crate) fn target_hash() -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in target_dir().as_os_str().as_encoded_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// This process's directory of worlds, made once; the test process's first call also reaps the
/// directories of dead test processes of the same target. A child `fork_with` forked has a
/// directory of its own (its copy of the cache names its parent's, which the parent's worlds may
/// remove under it) and leaves the reaping to its test process.
fn process_root() -> io::Result<PathBuf> {
    static ROOT: OnceLock<(u32, PathBuf)> = OnceLock::new();
    let pid = process::id();
    if let Some((owner, r)) = ROOT.get() {
        let r = if *owner == pid { r.clone() } else { user_root()?.join(format!("{}-{}", me(), target_hash())) };
        fs::DirBuilder::new().mode(0o700).recursive(true).create(&r)?;
        return Ok(r);
    }
    let user = user_root()?;
    let hash = target_hash();
    for base in bases() {
        if let Some(other) = owned_root(&base.join(user.file_name().unwrap_or_default())) {
            reap(&other, &hash);
        }
    }
    let r = user.join(format!("{}-{hash}", me()));
    fs::DirBuilder::new().mode(0o700).recursive(true).create(&r)?;
    Ok(ROOT.get_or_init(|| (pid, r)).1.clone())
}

/// This process's directory of worlds, for the crate's tests.
#[cfg(test)]
pub(crate) fn process_root_now() -> io::Result<PathBuf> {
    process_root()
}

/// Takes the process-global state a forked child's worlds reach and another thread may hold
/// mid-update, for `fork_with` to hold across `fork()`: the once-per-process caches are settled
/// first (a cell another thread was filling at the fork would stay unfinished in the child), then
/// the world ordinals' lock and the process directory's lock, each a leaf (nothing is taken
/// while either is held).
pub(crate) fn hold_for_fork() -> impl Sized {
    let _ = target_dir();
    let _ = me();
    let ordinals = ORDINALS.lock().unwrap_or_else(PoisonError::into_inner);
    let process_dir = PROCESS_DIR.lock().unwrap_or_else(PoisonError::into_inner);
    // Under the directory's lock, as every world's own first call is.
    let _ = process_root();
    (ordinals, process_dir)
}

/// Whether `name` is a world's directory name, `<slug>-<ordinal>`, as `TestId::slug` writes it.
fn is_world_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Every base the world directory's order can give (`/dev/shm`, the runtime directory, the
/// system's temporary directory), each once: a killed test whose world fell back to the second
/// or third base is reaped by the next run whatever base that run's own world finds.
pub(crate) fn bases() -> Vec<PathBuf> {
    let mut out = vec![PathBuf::from("/dev/shm")];
    out.extend(env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from));
    out.push(env::temp_dir());
    out.dedup();
    out
}

/// `root` when it is a directory this user owns with mode 0700 (a user's root of worlds), else
/// `None`: another user's, or a planted link, is never read.
pub(crate) fn owned_root(root: &Path) -> Option<PathBuf> {
    // SAFETY: `getuid` has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let m = fs::symlink_metadata(root).ok()?;
    (m.file_type().is_dir() && m.uid() == uid && m.mode() & 0o777 == 0o700).then(|| root.to_path_buf())
}

/// Moves every world of a dead test process of this target (one the runner's timeout killed:
/// nothing ran its world's end) to where its evidence goes, noting how it ended. A reaper first
/// claims the dead process's directory by renaming it to a name of its own, which only one
/// reaper can do; the others skip it. A claim whose reaper died is claimed again.
pub(crate) fn reap(user: &Path, hash: &str) {
    if cfg!(miri) {
        return;
    }
    let Ok(procs) = fs::read_dir(user) else { return };
    let mine = me();
    let mine = mine.as_str();
    for p in procs.flatten() {
        let name = p.file_name().to_string_lossy().into_owned();
        // `<pid>-<start>-<hash>`, or `<pid>-<start>-<hash>.reaping-<pid>-<start>` once claimed.
        let (owner, claim) = match name.split_once(".reaping-") {
            Some((o, c)) => (o, Some(c)),
            None => (name.as_str(), None),
        };
        let Some(pid_start) = owner.strip_suffix(hash).and_then(|o| o.strip_suffix('-')) else { continue };
        if pid_start == mine || is_alive(pid_start) || claim.is_some_and(|c| c == mine || is_alive(c)) {
            continue;
        }
        let claimed = user.join(format!("{owner}.reaping-{mine}"));
        if fs::rename(p.path(), &claimed).is_err() {
            continue; // another reaper claimed it first
        }
        let pid = pid_start.split_once('-').map_or(pid_start, |(p, _)| p);
        let Ok(worlds) = fs::read_dir(&claimed) else { continue };
        for w in worlds.flatten() {
            let wname = w.file_name().to_string_lossy().into_owned();
            if !is_world_name(&wname) || !w.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let journal = fs::read_to_string(w.path().join("journal.txt")).unwrap_or_default();
            let note = format!("killed: the test's process {pid} ended without ending this world (the runner's timeout?)");
            let _ = keep_into(Some(&w.path()), &kept_root().join(&wname), &format!("{journal}{note}"), label::seed_of(&w.path()));
        }
        let _ = fs::remove_dir_all(&claimed);
    }
}

/// Copies the directory tree `from` to `to` (directories and regular files only).
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)? {
        let e = e?;
        let dst = to.join(e.file_name());
        let t = e.file_type()?;
        if t.is_dir() {
            copy_tree(&e.path(), &dst)?;
        } else if t.is_file() {
            fs::copy(e.path(), dst)?;
        }
    }
    Ok(())
}
