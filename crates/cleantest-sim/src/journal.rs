//! The journal: the one ordered, timestamped record of every effect of every part, and of every
//! call the world declined.

use core::{
    fmt::{self, Write as _},
    mem,
    panic::Location,
    sync::atomic::{AtomicU64, Ordering},
};
use std::{
    borrow::ToOwned,
    boxed::Box,
    eprintln, format,
    fs::File,
    io::Write as _,
    path::{Path, PathBuf},
    string::{String, ToString},
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    vec,
    vec::Vec,
};

use worldports::{Call, Site, Timestamp};

use super::{DeclinedCall, ReportedLeak, os::fork::WorldGeneration};
use crate::{SimClock, clock::RunTime};
use cleantest_report::{Event as Ev, Report, Sink, duration};

/// One effect: which part did what, when, with what.
#[derive(Debug)]
struct Event {
    at: Timestamp,
    /// The run's instant, and the line's number among those of every machine in the run: what puts
    /// several machines' lines in one order.
    in_run: (RunTime, u64),
    part: String,
    op: String,
    detail: String,
}

/// Where a child's journal lines also go: its ring to the test process.
pub(crate) type Forward = Box<dyn Fn(&str, &str, &str) + Send>;

struct Book {
    events: Vec<Event>,
    /// Numbers the lines of every machine in the run; `None` in a machine that is alone.
    numbers: Option<Arc<AtomicU64>>,
    /// In a child's world, each line is also sent to the test process.
    forward: Option<Forward>,
    /// Calls the world declined and no test has taken yet (`take_declined`).
    declined: Vec<DeclinedCall>,
    /// Leaks the program reported and no test has taken yet (`take_leaks`).
    leaks: Vec<ReportedLeak>,
    /// `journal.txt` in the world's directory once it exists: every line is written as it
    /// happens, so a test the runner kills leaves its record.
    file: Option<File>,
    /// What is each process's own in the record, one entry a process.
    owns: Vec<Arc<Own>>,
    /// The shared-memory regions mapped and not yet unmapped, by id: one still here when its
    /// process ends is a leak.
    regions: Vec<Region>,
    next_region: u64,
}

/// A mapped shared-memory region.
struct Region {
    id: u64,
    of: Arc<Own>,
    name: String,
}

/// One process in its machine's record.
struct Own {
    /// Its name; empty for the test's own process.
    name: String,
    /// What its lines begin with: `writer.`; nothing for the test's own process.
    prefix: String,
    /// Set when the process ended, or its machine: where the evidence goes, and the test.
    closed: OnceLock<(PathBuf, String)>,
}

impl Own {
    fn close(&self, kept: &Path, test: &str) {
        // Already set: the process ended before its machine.
        let _ = self.closed.set((kept.to_path_buf(), test.to_owned()));
    }
}

/// The part names `Journal::record` refuses: the world keeps them for its own events.
const RESERVED_PARTS: &[&str] = &["log", "metric"];

/// The record of a world, read with `w.journal()`: what every part did, in order.
///
/// It reports as a list of lines, `<part>.<op> <detail> @<time>`, the time relative to the clock's
/// start (`@250ms`), so every matcher applies: `expect(&w.journal()).is("[ fs.write /etc/desk.toml
/// \"…\" @0s, .. ]")`. A view (`.part("fs")`) is a filter of it, never a second record.
#[derive(Clone)]
pub struct Journal {
    book: Arc<Mutex<Book>>,
    /// The fork generation of the world this is the journal of: checked before the buffer's
    /// lock, which a forked child must never take on its parent's journal.
    guard: WorldGeneration,
    /// The process this handle writes for.
    own: Arc<Own>,
    clock: SimClock,
    start: Timestamp,
    only: Option<String>,
}

impl Journal {
    /// Returns whether both are one world's journal.
    pub(crate) fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.book, &other.book)
    }
    /// A new world's journal, of this process.
    pub(crate) fn new(clock: SimClock) -> Self {
        Self::new_guarded(clock, WorldGeneration::here())
    }
    /// A new world's journal, of the fork generation `guard` names.
    pub(crate) fn new_guarded(clock: SimClock, guard: WorldGeneration) -> Self {
        let start = clock.now_unobserved();
        let own = Arc::new(Own {
            name: String::new(),
            prefix: String::new(),
            closed: OnceLock::new(),
        });
        Self {
            guard,
            own: Arc::clone(&own),
            book: Arc::new(Mutex::new(Book {
                events: vec![],
                numbers: None,
                forward: None,
                declined: vec![],
                leaks: vec![],
                file: None,
                owns: vec![own],
                regions: vec![],
                next_region: 0,
            })),
            clock,
            start,
            only: None,
        }
    }
    /// The same record, as the process `name` writes it: each of its lines begins with the name
    /// (`writer.fs.write ..`).
    pub(crate) fn of_process(&self, name: &str) -> Self {
        let own = Arc::new(Own {
            name: name.to_owned(),
            prefix: format!("{name}."),
            closed: OnceLock::new(),
        });
        self.book().owns.push(Arc::clone(&own));
        Self { own, ..self.clone() }
    }
    /// The buffer, held for a fork of the process by the calling thread.
    pub(crate) fn hold_for_fork(&self) -> impl Sized + '_ {
        self.book()
    }
    /// The buffer, locked; refused in a forked child on its parent's journal.
    #[track_caller]
    fn book(&self) -> MutexGuard<'_, Book> {
        self.guard.check("journal");
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// The fork generation of the world this is the journal of, for the world's other doors.
    pub(crate) fn guard(&self) -> WorldGeneration {
        self.guard
    }
    /// Records one effect, now on the world's clock: what a telemetry adapter (a `tracing`
    /// layer, a `metrics` recorder, a project's own) calls.
    ///
    /// # Panics
    ///
    /// Under the part name `site`, the world's record of labelled calls, and under `log` and
    /// `metric`, kept for the world's own logs and metrics: an adapter records under its own
    /// name.
    #[track_caller]
    pub fn record(&self, part: &str, op: &str, detail: &(impl Report + ?Sized)) {
        assert!(
            part != "site",
            "Journal::record: the part name `site` is the world's record of labelled calls (`at(site)`); record under your adapter's own name"
        );
        if let Some(n) = RESERVED_PARTS.iter().find(|n| **n == part) {
            panic!("Journal::record: the part name `{n}` is reserved: the world keeps `log` and `metric`; record under your adapter's own name");
        }
        self.record_text(part, op, text_by(&mut |out| detail.report(out)));
    }
    /// A region was mapped: its id, for [`Self::region_unmapped`].
    pub(crate) fn region_mapped(&self, name: &str) -> u64 {
        let mut b = self.book();
        let id = b.next_region;
        b.next_region += 1;
        b.regions.push(Region {
            id,
            of: Arc::clone(&self.own),
            name: name.to_owned(),
        });
        id
    }
    /// A region was unmapped: journaled while the world lives; after its end (a region that
    /// outlived its world), written to the test's evidence and to stderr.
    #[expect(clippy::print_stderr, reason = "after its world's end, stderr and the evidence are the only places left to say it")]
    pub(crate) fn region_unmapped(&self, id: u64, name: &str) {
        self.book().regions.retain(|r| r.id != id);
        let closed = self.own.closed.get();
        match closed {
            None => self.record_text("shm", "unmap", name.to_owned()),
            Some((kept, test)) => {
                let line = format!("after the world's end: shm.unmap {name} (the region outlived its world)");
                eprintln!("cleantest: test {test}: {line} (evidence: {})", kept.display());
                super::dirs::note_after_end(kept, &self.lines(), &line);
            }
        }
    }
    /// The process has ended: none of its regions is mapped any more.
    pub(crate) fn forget_regions(&self) {
        self.book().regions.retain(|r| !Arc::ptr_eq(&r.of, &self.own));
    }
    /// A region was kept on purpose (`region.leak()`): journaled, and no longer a leak at the
    /// world's end.
    pub(crate) fn region_kept(&self, id: u64, name: &str) {
        self.book().regions.retain(|r| r.id != id);
        self.record_text("shm", "leak", format!("region {name}"));
    }
    /// The regions the process still has mapped, by name: each a leak when it ends.
    pub(crate) fn live_regions(&self) -> Vec<String> {
        self.book().regions.iter().filter(|r| Arc::ptr_eq(&r.of, &self.own)).map(|r| r.name.clone()).collect()
    }
    /// Records one effect whose detail the part wrote as text (`/etc/desk.toml "pool = 2MiB"`).
    pub(crate) fn record_text(&self, part: &str, op: &str, detail: String) {
        // What a fake does of the world is its library's own, written nowhere; a declined call
        // is written always.
        if op != "declined" && crate::provider::quiet() {
            return;
        }
        self.record_always(part, op, detail);
    }
    /// [`record_text`](Self::record_text), also inside a fake: what a card does is the world's.
    pub(crate) fn record_always(&self, part: &str, op: &str, detail: String) {
        let at = self.clock.now_unobserved();
        let mut e = Event {
            at,
            in_run: (self.clock.departure(at), 0),
            part: [&self.own.prefix, part].concat(),
            op: op.to_owned(),
            detail,
        };
        let mut b = self.book();
        if let Some(numbers) = &b.numbers {
            // Relaxed: the run's threads write one after another.
            e.in_run.1 = numbers.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(f) = &mut b.file {
            // In one write: a line a crash cuts short is the kernel's doing, not this one's.
            let mut line = self.line(&e);
            line.push('\n');
            let _ = f.write_all(line.as_bytes());
        }
        if let Some(fwd) = &b.forward {
            fwd(&e.part, &e.op, &e.detail);
        }
        b.events.push(e);
    }
    /// Records that the world declined `call` on `part`, made at `site`, and returns the message
    /// the call's panic carries: the declined call is in the world before anything can catch it.
    /// After the world's end (a thread the SUT left running), the declined call is written to the
    /// test's evidence and to stderr instead, since no end check is left to report it.
    #[expect(clippy::print_stderr, reason = "after its world's end, stderr and the evidence are the only places left to say it")]
    pub(crate) fn decline(&self, part: &'static str, call: String, message: String, site: &'static Location<'static>) -> String {
        self.record_text(part, "declined", call.clone());
        let r = DeclinedCall::new(part, call, message, site).made_by(&self.own.name);
        let shown = r.to_string();
        let closed = self.own.closed.get();
        match closed {
            None => self.book().declined.push(r),
            Some((kept, test)) => {
                let line = format!("after the world's end: {shown}");
                eprintln!("cleantest: test {test}: {line} (evidence: {})", kept.display());
                super::dirs::note_after_end(kept, &self.lines(), &line);
            }
        }
        shown
    }
    /// Records a leak the program reported: it never fails, as a drop on an unwinding thread makes
    /// it. Reported on the parent's world in a forked child, or after the world's end, it is
    /// written to stderr, and in the second case to the test's evidence too.
    #[expect(clippy::print_stderr, reason = "with no world to keep it, stderr and the evidence are the only places left to say it")]
    pub(crate) fn report_leak(&self, leak: ReportedLeak) {
        if !self.guard.is_here() {
            eprintln!("cleantest: in a forked child, on the parent's world: {leak}");
            return;
        }
        let closed = self.own.closed.get();
        match closed {
            None => {
                self.record_always("os", "report_leak", format!("{}: {}", leak.what(), leak.why()));
                self.book().leaks.push(leak);
            }
            Some((kept, test)) => {
                let line = format!("after the world's end: {leak}");
                eprintln!("cleantest: test {test}: {line} (evidence: {})", kept.display());
                super::dirs::note_after_end(kept, &self.lines(), &line);
            }
        }
    }
    /// The leaks reported and not yet taken, removed from the world, in the order reported.
    pub(crate) fn take_leaks(&self) -> Vec<ReportedLeak> {
        mem::take(&mut self.book().leaks)
    }
    /// Whether the process this handle writes for has ended.
    pub(crate) fn is_closed(&self) -> bool {
        self.own.closed.get().is_some()
    }
    /// The declined calls no test has taken, removed from the world, in a fixed order (by part,
    /// call, site and message), whatever order the threads made them in.
    pub(crate) fn take_declined(&self) -> Vec<DeclinedCall> {
        let mut r = mem::take(&mut self.book().declined);
        r.sort_by(|a, b| a.order_key().cmp(&b.order_key()));
        r
    }
    /// Returns the declined calls the world answers later, as their messages, without taking them.
    pub(crate) fn answered_later(&self) -> Vec<String> {
        self.book().declined.iter().filter(|r| r.is_answered_later()).map(ToString::to_string).collect()
    }
    /// The declined calls a test may take, removed from the world in [`Self::take_declined`]'s
    /// order; those the host model may come to answer stay, and fail the test at the world's
    /// end.
    pub(crate) fn take_takeable(&self) -> Vec<DeclinedCall> {
        let mut b = self.book();
        let all = mem::take(&mut b.declined);
        let (later, mut r): (Vec<_>, Vec<_>) = all.into_iter().partition(DeclinedCall::is_answered_later);
        b.declined = later;
        drop(b);
        r.sort_by(|a, b| a.order_key().cmp(&b.order_key()));
        r
    }
    /// How many declined calls wait to be taken.
    pub(crate) fn declined_count(&self) -> usize {
        self.book().declined.len()
    }
    /// Sends every line recorded from now on to `forward` too: a child's journal reaching the test
    /// process.
    pub(crate) fn forward_to(&self, forward: Forward) {
        self.book().forward = Some(forward);
    }
    /// Writes every line so far to `path`, and every later line as it happens.
    pub(crate) fn write_to(&self, path: &Path) {
        let lines = self.lines();
        let mut b = self.book();
        if let Ok(mut f) = File::create(path) {
            for l in &lines {
                let _ = writeln!(f, "{l}");
            }
            b.file = Some(f);
        }
    }
    /// The machine ended, and every process on it: stop writing to the file (its directory is
    /// about to move or go), and send a later declined call to the evidence at `kept`.
    pub(crate) fn close(&self, kept: &Path, test: &str) {
        let mut b = self.book();
        b.file = None;
        for own in &b.owns {
            own.close(kept, test);
        }
    }
    /// The process this handle writes for ended, and its machine runs on.
    pub(crate) fn close_process(&self, kept: &Path, test: &str) {
        self.own.close(kept, test);
    }
    /// Returns the journal narrowed to one part's events: `w.journal().part("fs")`.
    #[must_use]
    pub fn part(&self, name: &str) -> Self {
        Self {
            only: Some(name.to_owned()),
            ..self.clone()
        }
    }
    fn line(&self, e: &Event) -> String {
        let t = duration::show(e.at - self.start);
        // One longer than the line, for the end of it in the file.
        let mut line = String::with_capacity(e.part.len() + e.op.len() + e.detail.len() + t.len() + 5);
        line.push_str(&e.part);
        line.push('.');
        line.push_str(&e.op);
        if !e.detail.is_empty() {
            line.push(' ');
            line.push_str(&e.detail);
        }
        line.push_str(" @");
        line.push_str(&t);
        line
    }
    /// Shows `each` every event so far in order: what did it (`fs.write`), and its detail.
    pub(crate) fn each_event(&self, mut each: impl FnMut(&str, &str)) {
        let mut head = String::new();
        for e in &self.book().events {
            head.clear();
            head.push_str(&e.part);
            head.push('.');
            head.push_str(&e.op);
            each(&head, &e.detail);
        }
    }
    /// Returns how many times the SUT made the call labelled `site` (`w.at(site)`):
    /// `expect(&w.journal().hits(sites::SAVE)).eq(1)`.
    #[must_use]
    pub fn hits<C: Call>(&self, site: Site<C>) -> u64 {
        self.site_hits(site.name())
    }
    /// Returns how many times a call labelled with the site named `name` was made.
    pub(crate) fn site_hits(&self, name: &str) -> u64 {
        self.book().events.iter().filter(|e| e.part == "site" && e.op == name).count() as u64
    }
    /// Returns every line, in order, as the report shows them (`fs.write /etc/desk.toml "…" @0s`).
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let book = self.book();
        let shown = book.events.iter().filter(|e| self.only.as_ref().is_none_or(|p| *p == e.part));
        shown.map(|e| self.line(e)).collect()
    }
}

impl Journal {
    /// Numbers its lines from here among those of every machine that `numbers` is given to.
    pub(crate) fn number_by(&self, numbers: &Arc<AtomicU64>) {
        self.book().numbers = Some(Arc::clone(numbers));
    }
    /// Every line, with the run's instant and its number in the run.
    pub(crate) fn lines_in_run(&self) -> Vec<((RunTime, u64), String)> {
        self.book().events.iter().map(|e| (e.in_run, self.line(e))).collect()
    }
}

impl Report for Journal {
    fn report(&self, out: Sink<'_>) {
        let lines = self.lines();
        out.list(|l| {
            for s in &lines {
                l.item(s.as_str());
            }
        });
    }
}

impl fmt::Debug for Journal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.lines()).finish()
    }
}

/// Returns the one line of text `report` writes into the sink it is given: words and numbers
/// bare, strings quoted, lists in `[ ]`, maps in `{ k: v }`.
fn text_by(report: &mut dyn FnMut(Sink<'_>)) -> String {
    let mut s = String::new();
    // Whether the next item at each open container is its first, and for maps whether a key is next.
    let mut stack: Vec<(bool, bool, bool)> = vec![];
    let mut emit = |e: Ev<'_>| {
        let (open, close) = match e {
            Ev::MapStart => (Some(("{ ", true)), None),
            Ev::ListStart => (Some(("[", false)), None),
            Ev::MapEnd => (None, Some(" }")),
            Ev::ListEnd => (None, Some("]")),
            _ => (None, None),
        };
        if let Some(c) = close {
            stack.pop();
            s.push_str(c);
            after_value(&mut stack);
            return;
        }
        if let Some((first, is_map, key_next)) = stack.last_mut() {
            if *is_map {
                if *key_next {
                    if !*first {
                        s.push_str(", ");
                    }
                } else {
                    s.push_str(": ");
                }
            } else if !*first {
                s.push_str(", ");
            }
        }
        if let Some((o, is_map)) = open {
            s.push_str(o);
            stack.push((true, is_map, true));
            return;
        }
        let _ = match e {
            Ev::Word(w) => write!(s, "{w}"),
            Ev::Uint(n) => write!(s, "{n}"),
            Ev::Int(n) => write!(s, "{n}"),
            Ev::Float(x) => write!(s, "{x}"),
            Ev::Bool(b) => write!(s, "{b}"),
            Ev::Str(t) => write!(s, "{t:?}"),
            Ev::Text(a) => write!(s, "{:?}", a.to_string()),
            Ev::Ordered { text, .. } => write!(s, "{text}"),
            Ev::Bytes(b) => write!(s, "{:?}", String::from_utf8_lossy(b)),
            Ev::Null => write!(s, "null"),
            Ev::Duration(d) => write!(s, "{}", duration::show(d)),
            Ev::Slot { chart, ordinal } => write!(s, "{chart}#{ordinal}"),
            _ => write!(s, "…"),
        };
        after_value(&mut stack);
    };
    report(Sink::new(&mut emit));
    s
}

/// After a value: the container's next item is not its first, and a map alternates key and value.
fn after_value(stack: &mut [(bool, bool, bool)]) {
    if let Some((first, is_map, key_next)) = stack.last_mut() {
        if *is_map {
            if !*key_next {
                *first = false;
            }
            *key_next = !*key_next;
        } else {
            *first = false;
        }
    }
}
