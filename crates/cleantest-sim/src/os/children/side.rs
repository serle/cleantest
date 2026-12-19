//! A child's side: its descriptor, its join to the parent's world, its records to the test
//! process, and its park at a point.

use core::{
    any::Any,
    fmt::Write as _,
    panic::AssertUnwindSafe,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use std::{
    borrow::ToOwned,
    env, eprintln,
    ffi::OsStr,
    format, fs, io,
    os::fd::{BorrowedFd, RawFd},
    panic,
    path::{Path, PathBuf},
    string::{String, ToString},
    sync::{Mutex, PoisonError},
    vec::Vec,
};

use super::{
    Blocks, RingFile, Verb,
    sys::{self, exit_now},
    waits::{EMPTY, MARKED, PARKED, RECORDS, SlotWaits},
    wire_encode,
};
use crate::{
    PoolCounters, SimWorld, WorldError,
    points::{Declared, Foreign, KillAt},
};
use cleantest_process::{Record, WORLD_VAR, clock_block::SlotState, kernel as raw, ring::Producer};
use cleantest_report::Report;

/// The variable naming the number a child's parent's pidfd is inherited at.
pub(crate) const PARENT_FD_VAR: &str = "CLEANTEST_PARENT_FD";

/// A park the arrival decided on: the point, its index, and its arming's epoch (0: declared).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParkAt {
    pub(crate) point: String,
    pub(crate) index: u32,
    pub(crate) epoch: u16,
}

/// What the test process tells a child through `peers/<name>.yaml`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Descriptor {
    pub(crate) name: String,
    pub(crate) test: String,
    pub(crate) slot: usize,
    pub(crate) generation: u16,
    /// The child's model PID, which the test process reserved for it.
    pub(crate) pid: u32,
    /// Whether the child asks to die with its parent (off under `CLEANTEST_KEEP=1`).
    pub(crate) pdeathsig: bool,
    /// The scenario's parks and kills, for this child to read at its arrivals.
    pub(crate) declared: Vec<Declared>,
    /// The test's `fail:`, `short:` and `truncate:` faults, which the child's world refuses a
    /// matching call for, since it does not take them.
    pub(crate) faults: Vec<Foreign>,
    /// The crash sweep's kill, if this run is one.
    pub(crate) kill_at: Option<KillAt>,
    /// The world's `libraries:`, one line per library, which the child's world serves too.
    pub(crate) libraries: Vec<String>,
    /// The calendar time the test's clock had at its zero, in nanoseconds since the Unix epoch.
    pub(crate) wall: i64,
}

impl Descriptor {
    /// Writes it as YAML, one `key: value` per line (lists one item per line).
    pub(crate) fn to_yaml(&self) -> String {
        let mut s = format!(
            "kind: child\nname: {}\ntest: {}\nslot: {}\ngeneration: {}\npid: {}\npdeathsig: {}\nwall: {}\n",
            self.name, self.test, self.slot, self.generation, self.pid, self.pdeathsig, self.wall
        );
        for d in &self.declared {
            let _ = writeln!(
                s,
                "declared: {}\t{}\t{}\t{}\t{}\t{}\t{}",
                d.at,
                d.point,
                d.park,
                d.of.as_deref().unwrap_or(""),
                d.nth,
                d.times,
                d.optional
            );
        }
        for f in &self.faults {
            let _ = writeln!(s, "fault: {}\t{}\t{}\t{}", f.at, f.point, f.path.as_deref().unwrap_or(""), f.entry.as_deref().unwrap_or(""));
        }
        for l in &self.libraries {
            let _ = writeln!(s, "library: {l}");
        }
        if let Some(k) = &self.kill_at {
            let _ = writeln!(s, "kill_at: {}\t{}\t{}", k.point, k.nth, k.expect.is_some());
            for e in k.expect.iter().flatten() {
                let _ = writeln!(s, "expect: {e}");
            }
        }
        s
    }
    /// Reads what [`Descriptor::to_yaml`] wrote; `None` when a line is not its own.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut d = Self::default();
        for line in text.lines() {
            let (k, v) = line.split_once(": ")?;
            match k {
                "kind" => {}
                "name" => d.name = v.to_owned(),
                "test" => d.test = v.to_owned(),
                "slot" => d.slot = v.parse().ok()?,
                "generation" => d.generation = v.parse().ok()?,
                "pid" => d.pid = v.parse().ok()?,
                "pdeathsig" => d.pdeathsig = v.parse().ok()?,
                "wall" => d.wall = v.parse().ok()?,
                "declared" => {
                    let f: Vec<&str> = v.split('\t').collect();
                    let [at, point, park, of, nth, times, optional] = f.as_slice() else { return None };
                    d.declared.push(Declared {
                        at: (*at).to_owned(),
                        point: (*point).to_owned(),
                        park: park.parse().ok()?,
                        of: (!of.is_empty()).then(|| (*of).to_owned()),
                        nth: nth.parse().ok()?,
                        times: times.parse().ok()?,
                        optional: optional.parse().ok()?,
                    });
                }
                "kill_at" => {
                    let f: Vec<&str> = v.split('\t').collect();
                    let [point, nth, recorded] = f.as_slice() else { return None };
                    d.kill_at = Some(KillAt {
                        point: (*point).to_owned(),
                        nth: nth.parse().ok()?,
                        expect: recorded.parse::<bool>().ok()?.then(Vec::new),
                    });
                }
                "expect" => d.kill_at.as_mut()?.expect.as_mut()?.push(v.to_owned()),
                "fault" => {
                    let f: Vec<&str> = v.split('\t').collect();
                    let [at, point, path, entry] = f.as_slice() else { return None };
                    let some = |s: &str| (!s.is_empty()).then(|| s.to_owned());
                    d.faults.push(Foreign {
                        at: (*at).to_owned(),
                        point: (*point).to_owned(),
                        path: some(path),
                        entry: some(entry),
                    });
                }
                "library" => d.libraries.push(v.to_owned()),
                _ => return None,
            }
        }
        Some(d)
    }
}

/// A child's view of its own participation: its slot, its records, its ring.
pub(crate) struct ChildSide {
    name: String,
    slot: usize,
    blocks: Blocks,
    ring: RingFile<Producer>,
    /// Which park records this process's threads hold.
    records: Mutex<[bool; RECORDS]>,
    /// Whether this process is the child: false in a fork's parent, which prepares the child's
    /// side and world before `fork()` and drops its own copy after, sending nothing.
    live: AtomicBool,
}

impl ChildSide {
    /// Maps the world `dir`'s blocks and the ring at `ring`, for the child `desc` describes; in
    /// the child itself (an exec'd child's own join).
    pub(crate) fn join(dir: &Path, desc: &Descriptor, ring: &Path) -> io::Result<Self> {
        let side = Self::prepare(dir, desc, ring)?;
        side.go_live();
        Ok(side)
    }
    /// Maps the world `dir`'s blocks and the ring at `ring` for a forked child, in the parent
    /// before `fork()`: the side sends nothing until the child marks it live.
    pub(crate) fn prepare(dir: &Path, desc: &Descriptor, ring: &Path) -> io::Result<Self> {
        Ok(Self {
            name: desc.name.clone(),
            slot: desc.slot,
            blocks: Blocks::join(dir)?,
            ring: RingFile::join(ring)?,
            records: Mutex::new([false; RECORDS]),
            live: AtomicBool::new(false),
        })
    }
    /// Marks this process as the child: one atomic store, safe between `fork()` and anything
    /// else the child runs.
    pub(crate) fn go_live(&self) {
        self.live.store(true, Ordering::Relaxed);
    }
    /// Returns the child's name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }
    /// Returns the pool of `page_size` as the test process published it in the host block.
    pub(crate) fn pool(&self, page_size: usize) -> Option<PoolCounters> {
        self.blocks.pool(page_size)
    }
    /// Returns the conductor's time, from the clock block.
    pub(crate) fn now_ns(&self) -> u64 {
        self.blocks.clock.now_ns()
    }
    /// The real PID of the live, started life of the model PID `model`, as the test process
    /// published it.
    pub(crate) fn real_pid(&self, model: u32) -> Option<u32> {
        self.blocks.pids.real_of(model)
    }
    /// The model PID of the participant whose process is, or was, `real`.
    pub(crate) fn model_pid(&self, real: u32) -> Option<u32> {
        self.blocks.pids.model_of(real)
    }
    /// Returns the child's part of the wait table.
    pub(crate) fn waits(&self) -> &SlotWaits {
        self.blocks.waits.slot(self.slot).unwrap_or_else(|| exit_now(EXIT_BROKEN))
    }
    /// Sends one record to the test process.
    pub(crate) fn send(&self, kind: Record, text: &str) {
        self.send_bytes(kind, text.as_bytes());
    }
    /// Sends `record`, its kind byte first, as a panic's end does: allocating nothing and only if
    /// no other thread of this process is writing to the ring.
    pub(crate) fn try_send_record(&self, record: &[u8]) {
        if self.live.load(Ordering::Relaxed) {
            let _ = self.ring.try_push(record);
        }
    }
    /// Sends one record of raw bytes to the test process.
    pub(crate) fn send_bytes(&self, kind: Record, payload: &[u8]) {
        if !self.live.load(Ordering::Relaxed) {
            return;
        }
        let mut r = Vec::with_capacity(payload.len() + 1);
        r.push(kind as u8);
        r.extend_from_slice(payload);
        // A record too long for the ring cannot be sent; its absence shows in the test's report.
        let _ = self.ring.push(&r);
    }
    /// Parks this thread at `at` on its own record until the test releases it (or kills the
    /// process): published, journaled, the slot `Idle` when no wake is on its way, then a wait
    /// for "marked".
    ///
    /// The slot goes `Idle` as if this thread were the process's last runnable one, which holds
    /// while a child's verb runs on its main thread alone: the counting of runnable threads past
    /// the main thread does not exist. See `go_idle` for
    /// what goes wrong past it.
    pub(crate) fn park(&self, at: &ParkAt) {
        let Some(i) = self.take_record() else {
            self.send(Record::EndCheck, &format!("{}: more than {RECORDS} threads parked at points at once", self.name));
            return;
        };
        let waits = self.waits();
        let rec = &waits.records[i];
        rec.point.store(at.index, Ordering::Relaxed);
        rec.epoch.store(u32::from(at.epoch), Ordering::Relaxed);
        rec.word.store(PARKED, Ordering::Release);
        self.send(Record::Parked, &at.point);
        self.send(Record::Journal, &format!("process\tparked\t{} {} (arming {})", self.name, at.point, at.epoch));
        self.go_idle(waits);
        loop {
            let w = rec.word.load(Ordering::Acquire);
            if w == MARKED {
                break;
            }
            let _ = raw::futex_wait(&rec.word, w, Some(TICK));
        }
        rec.word.store(EMPTY, Ordering::Release);
        self.records.lock().unwrap_or_else(PoisonError::into_inner)[i] = false;
        self.send(Record::Resumed, &at.point);
    }
    /// The last parker's step: the slot `Idle` from the word read before the check, unless a wake
    /// is already on its way.
    ///
    /// It counts none of the process's other threads: it is right only while the child's verb
    /// runs on one thread, so that the parking thread is the last runnable one (nothing
    /// counts the runnable threads past the main one). Past that, a sibling
    /// thread still running while the slot reads `Idle` would let the conductor advance the
    /// clock under it, and time must never move while a counted thread runs.
    fn go_idle(&self, waits: &SlotWaits) {
        let Some(slot) = self.blocks.clock.slot(self.slot) else { return };
        loop {
            let read = slot.word();
            if read.state() != SlotState::Running || waits.wake_in_flight() {
                return;
            }
            if slot.go_idle(read, u64::MAX) {
                self.blocks.clock.wake_changes();
                return;
            }
        }
    }
    fn take_record(&self) -> Option<usize> {
        let mut held = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        let i = held.iter().position(|h| !h)?;
        held[i] = true;
        Some(i)
    }
}

/// How long a parked thread sleeps before it looks at its record again.
const TICK: Duration = Duration::from_millis(100);
/// A child's exit status when its world cannot be joined.
const EXIT_BROKEN: i32 = 70;
/// A child's exit status when its verb panicked.
const EXIT_PANICKED: i32 = 101;

/// Joins the world `desc` names: the blocks, the child's ring, and a world on the parent's
/// directory.
pub(crate) fn join_world(desc_path: &Path) -> Result<(SimWorld, Descriptor), WorldError> {
    let io = |what: &str, error| WorldError::Io {
        what: format!("child: {what}"),
        error,
    };
    let text = fs::read_to_string(desc_path).map_err(|e| io("its descriptor", e))?;
    let desc = Descriptor::parse(&text).ok_or_else(|| WorldError::Io {
        what: format!("child: its descriptor {}", desc_path.display()),
        error: io::Error::from_raw_os_error(libc::EINVAL),
    })?;
    let dir: PathBuf = desc_path.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
    let side = ChildSide::join(&dir, &desc, &dir.join("rings").join(format!("{}.out", desc.name))).map_err(|e| io("the world's blocks and its ring", e))?;
    let w = SimWorld::join(&dir, &desc, side)?;
    Ok((w, desc))
}

/// A verb's hidden test: in a child (`CLEANTEST_WORLD` set), joins the world, runs the verb,
/// sends its outcome and exits; anywhere else, returns (a developer running ignored tests).
#[expect(clippy::print_stderr, reason = "a verb entry run outside a child says why it skipped, on the test's own output")]
pub(crate) fn verb_entry<V: Verb>() {
    let Some(desc) = env::var_os(WORLD_VAR) else {
        eprintln!(
            "cleantest: {} is a child's verb entry; it runs only in a child a test spawns (`{WORLD_VAR}` is not set): skipped",
            V::ENTRY
        );
        return;
    };
    enter(&desc, V::run)
}

/// What a child that runs a plain function runs it through.
#[expect(clippy::print_stderr, reason = "a child that cannot join its world says why on its own output")]
pub(crate) fn plain_host(body: fn()) -> ! {
    let Some(desc) = env::var_os(WORLD_VAR) else {
        eprintln!("cleantest: child: `{WORLD_VAR}` is not set");
        exit_now(EXIT_BROKEN);
    };
    enter(&desc, |_| body())
}

/// A child's life: joins the world `desc` describes, calls `run`, sends its outcome and exits.
#[expect(clippy::print_stderr, reason = "a child that cannot join its world says why on its own output")]
fn enter<R: Report>(desc: &OsStr, run: impl FnOnce(SimWorld) -> R) -> ! {
    let (w, d) = match join_world(Path::new(desc)) {
        Ok(j) => j,
        Err(e) => {
            eprintln!("cleantest: child: {e}");
            exit_now(EXIT_BROKEN);
        }
    };
    if d.pdeathsig {
        // Asked first: a parent that dies from here on takes the child with it; one already gone
        // shows in its pidfd.
        let _ = sys::die_with_parent();
    }
    let Some(fd) = env::var(PARENT_FD_VAR).ok().and_then(|v| v.parse::<RawFd>().ok()).filter(|fd| *fd >= 0) else {
        eprintln!("cleantest: child: `{PARENT_FD_VAR}` does not name a descriptor");
        exit_now(EXIT_BROKEN);
    };
    // SAFETY: `F_GETFD` reads the descriptor's flags and nothing else, for any number.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        eprintln!("cleantest: child: `{PARENT_FD_VAR}` names {fd}, which is not open");
        exit_now(EXIT_BROKEN);
    }
    // SAFETY: `fd` is open (checked just above): the spawn's file actions kept the parent's pidfd
    // at that number across the `exec`, and nothing in this process closes it; it is only polled.
    let parent = unsafe { BorrowedFd::borrow_raw(fd) };
    if sys::readable(parent, 0).unwrap_or(true) {
        exit_now(EXIT_BROKEN);
    }
    let r = panic::catch_unwind(AssertUnwindSafe(|| run(w.clone())));
    match r {
        Ok(v) => {
            let bytes = wire_encode(&v);
            w.child_send_outcome(&bytes);
            drop(w);
            exit_now(0);
        }
        Err(p) => {
            let msg = panic_message(&*p);
            w.child_send(Record::Panicked, &msg);
            exit_now(EXIT_PANICKED);
        }
    }
}

/// A panic's message, as the test is told it.
pub(super) fn panic_message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(ToString::to_string)
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic with a non-text payload".to_owned())
}
