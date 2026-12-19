//! Who is told of a call: the frames a thread is inside, and which world an unannounced call
//! belongs to.
//!
//! ```text
//!  program ──w.call::<Open>()──▶ enter ──▶ [Library open]   counted, a fault may refuse it, journal at leave
//!                                             │ the fake claims it
//!                                             ▼
//!                                          [Claimed open] ──▶ e.fs(), e.clock(): the library's own, told to nobody
//!                                             │ calls another fake of its world
//!                                             ▼
//!                                          [Claimed read]    the library's own function: not told
//! ```
//!
//! A call is told when the innermost frame is none, or a library call no fake has claimed (a
//! real library's), or program code a fake called back into.

use core::{any::Any, cell::Cell, cell::RefCell, mem, num::NonZeroI32, panic::Location};
use std::{
    borrow::ToOwned,
    boxed::Box,
    format,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    string::String,
    sync::{Arc, Mutex, PoisonError, Weak},
    thread, thread_local,
    vec::Vec,
};

use worldports::{CallEnd, TypedCall, Verdict, asking_convention};

use super::served::Libraries;
use crate::{
    device::Turn,
    sched::run,
    site,
    world::{Inner, home},
};

/// A world, as a frame holds it.
pub(crate) type WorldRef = Arc<Inner>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A library call nobody has claimed: a real library's, or a fake's before it claims.
    Library,
    /// A fake's own call: what runs inside is the library's own.
    Claimed,
    /// Program code a fake called back into.
    Program,
}

struct Frame {
    world: WorldRef,
    entry: &'static str,
    kind: Kind,
    told: bool,
    report: Option<NonZeroI32>,
    /// The call went through the door of the real libraries, and opens it as it ends.
    door: bool,
    /// What a hook of the test panicked with before a call that must run: raised at its end.
    kept: Option<Box<dyn Any + Send>>,
}

thread_local! {
    static FRAMES: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
    /// cleantest's own mark around a convention call that `answer` makes.
    static MARK: Cell<u32> = const { Cell::new(0) };
    /// The sets of libraries whose files this thread opened.
    static OPENED: RefCell<Vec<(Weak<Libraries>, String)>> = const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
thread_local! {
    /// Panics where this thread's next call is told, as a hook of the test does.
    pub(crate) static HOOK_PANICS: Cell<bool> = const { Cell::new(false) };
}

/// The live worlds that simulate a library, in the order they were built.
static LIVE: Mutex<Vec<Weak<Inner>>> = Mutex::new(Vec::new());

/// Adds a world to the live ones: the test process's world, when it is built.
pub(crate) fn register(world: &WorldRef) {
    let mut live = LIVE.lock().unwrap_or_else(PoisonError::into_inner);
    live.retain(|w| w.strong_count() > 0);
    live.push(Arc::downgrade(world));
}

/// Makes `world` the one live world of this process, and forgets the frames the forking thread
/// was inside: what a child does when it joins its world.
pub(crate) fn only_world(world: &WorldRef) {
    *LIVE.lock().unwrap_or_else(PoisonError::into_inner) = Vec::from([Arc::downgrade(world)]);
    with_frames(Vec::clear);
    MARK.set(0);
}

/// Holds the list of live worlds and the list of handed blocks across a fork, so a child never
/// finds either locked.
pub(crate) fn hold_for_fork() -> impl Sized {
    (LIVE.lock().unwrap_or_else(PoisonError::into_inner), super::linked::hold_for_fork())
}

/// Records that this thread opened `file` in the world whose libraries are `libraries`.
pub(crate) fn opened(libraries: &Arc<Libraries>, file: &str) {
    OPENED.with_borrow_mut(|o| {
        o.retain(|(w, _)| w.strong_count() > 0);
        if !o.iter().any(|(w, f)| f == file && w.as_ptr() == Arc::as_ptr(libraries)) {
            o.push((Arc::downgrade(libraries), file.to_owned()));
        }
    });
}

/// Changes the calling thread's frames, and keeps what each call asks first in step with them.
fn with_frames<R>(change: impl FnOnce(&mut Vec<Frame>) -> R) -> R {
    FRAMES.with_borrow_mut(|f| {
        let r = change(f);
        home::set_quiet(f.last().is_some_and(|top| top.kind == Kind::Claimed));
        r
    })
}

/// Whether the calling thread is inside a fake's own call: what it calls of the world then is
/// the library's own, counted nowhere, faulted nowhere and written nowhere.
pub(crate) fn quiet() -> bool {
    home::is_quiet()
}

/// Whether the calling thread is inside a library's call: C frames are on its stack.
pub(crate) fn in_library() -> bool {
    FRAMES.with_borrow(|f| !f.is_empty())
}

/// Runs a convention call under cleantest's own mark: the world is told of nothing inside it.
pub(crate) fn marked<T>(ask: impl FnOnce() -> T) -> T {
    struct Unmark;
    impl Drop for Unmark {
        fn drop(&mut self) {
            MARK.set(MARK.get().saturating_sub(1));
        }
    }
    MARK.set(MARK.get() + 1);
    let _unmark = Unmark;
    ask()
}

/// `quote.cq_post` as the journal's part and call: `quote`, `cq_post`.
fn split(entry: &'static str) -> (&'static str, &'static str) {
    entry.split_once('.').unwrap_or(("library", entry))
}

/// Records a failure of `entry` in `world`: the test fails with it at the world's end.
#[track_caller]
pub(crate) fn fail(world: &WorldRef, entry: &'static str, why: String) {
    let _ = world.process.journal.decline(split(entry).0, entry.to_owned(), why, Location::caller());
}

/// Tells `world` of a call: counted, parked or killed there when armed. `Err`: a fault refuses
/// it with this code; `Ok(Some(..))`: it runs, and reports this code.
#[track_caller]
fn tell(world: &WorldRef, call: &TypedCall<'_>) -> Result<Option<NonZeroI32>, NonZeroI32> {
    #[cfg(test)]
    assert!(!HOOK_PANICS.take(), "a hook of the test");
    let s = &world.process;
    let mut report = None;
    let entry = call.entry();
    let (part, op) = split(entry);
    if s.journal.is_closed() {
        // After the world's end a call that can be refused is declined, and answers the
        // first of its codes; one that cannot fail runs, told to nobody.
        if let Some((_, code)) = call.codes().first().filter(|_| call.refusable()) {
            let why = format!(
                "`{entry}` was called after its world ended, on thread {:?}: a thread of a finished test, or a table kept past its world",
                thread::current().id()
            );
            let _ = s.journal.decline(part, entry.to_owned(), why, Location::caller());
            return Err(*code);
        }
    } else {
        let at = call.site().or_else(site::current);
        s.arrive(entry, at, None);
        let since = s.machine.since_run_began();
        if call.refusable()
            && let Some((reason, code)) = s.machine.faults.next().take(entry)
        {
            s.journal.record_text(part, op, format!("→ {reason} (world.faults)"));
            return Err(code);
        }
        if call.refusable()
            && let Some(f) = s.machine.faults.fire(&s.name, entry, at, None, since, None)
            && let Some(code) = NonZeroI32::new(f.errno)
        {
            if f.runs_first() && call.allows(Verdict::RunThenReport(code)) {
                report = Some(code);
            } else {
                s.journal.record_text(part, op, format!("→ {} (world.faults)", f.errno_name));
                return Err(code);
            }
        }
    }
    Ok(report)
}

/// Whether `entry`'s call in `world` runs a real library's code, which one thread at a time
/// may: a world on the machine's clock, and an entry of no library the world simulates. One with
/// no row is taken for real code; a row with no file is the program's own.
fn real_code(world: &WorldRef, entry: &str) -> bool {
    world.process.machine.clock.is_machine()
        && match super::linked::call_row(entry) {
            None => true,
            Some((_, row)) => row.file().is_some_and(|file| world.process.libraries.simulated(file).is_none()),
        }
}

/// The door of the real libraries, held for a call: opened when this drops.
#[derive(Default)]
struct DoorKept(Option<&'static str>);

impl DoorKept {
    fn take(&mut self, world: &WorldRef, call: &TypedCall<'_>) {
        if real_code(world, call.entry()) && run::go_in(call.entry(), call.may_wait()) == run::Entered::Inside {
            self.0 = Some(call.entry());
        }
    }
    const fn is_held(&self) -> bool {
        self.0.is_some()
    }
    /// Leaves the door to the call's frame, which opens it as the call ends.
    fn keep(mut self) -> bool {
        self.0.take().is_some()
    }
}

impl Drop for DoorKept {
    fn drop(&mut self) {
        if let Some(entry) = self.0 {
            run::go_out(entry);
        }
    }
}

/// A library call is about to be made: counted, parked or killed there when armed, refused
/// when a fault fires, and framed.
#[track_caller]
pub(crate) fn enter(world: &WorldRef, call: &TypedCall<'_>) -> Verdict {
    if asking_convention() || MARK.get() > 0 {
        return Verdict::Run;
    }
    let told = !quiet();
    let mut door = DoorKept::default();
    let (mut report, mut kept) = (None, None);
    if call.must_run() {
        // It is made also when a hook of the test panics, and not beside another thread's: the
        // door comes first, and the panic waits until the call has ended and the door is open.
        door.take(world, call);
    }
    if told {
        let tell = AssertUnwindSafe(|| tell(world, call));
        match if door.is_held() { catch_unwind(tell) } else { Ok(tell()) } {
            Ok(Ok(after)) => report = after,
            Ok(Err(code)) => return Verdict::Refuse(code),
            Err(payload) => kept = Some(payload),
        }
    }
    if !call.must_run() {
        // After the faults: a refused call never reaches the library, so it waits for nobody.
        door.take(world, call);
    }
    let door = door.keep();
    with_frames(|f| {
        f.push(Frame {
            world: Arc::clone(world),
            entry: call.entry(),
            kind: Kind::Library,
            told,
            report,
            door,
            kept,
        });
    });
    report.map_or(Verdict::Run, Verdict::RunThenReport)
}

/// A library call ended: its frame is gone, a told call's end is in the journal, and the door
/// is open, which lets another thread run.
pub(crate) fn leave(world: &WorldRef, call: &TypedCall<'_>, end: CallEnd<'_>) {
    if asking_convention() || MARK.get() > 0 {
        return;
    }
    // First: asking may read the error word, which nothing here may change before.
    let failure = end.failure();
    let frame = with_frames(|f| match f.last() {
        Some(top) if top.kind != Kind::Program && top.entry == call.entry() && Arc::ptr_eq(&top.world, world) => f.pop(),
        _ => None,
    });
    let Some(mut frame) = frame else { return };
    let kept = frame.kept.take();
    {
        let _door = DoorKept(frame.door.then_some(frame.entry));
        left(world, call, &frame, failure, end);
    }
    if let Some(payload) = kept
        && !thread::panicking()
    {
        resume_unwind(payload);
    }
}

/// Writes a told call's end down, and shows it to the cards.
fn left(world: &WorldRef, call: &TypedCall<'_>, frame: &Frame, failure: Option<NonZeroI32>, end: CallEnd<'_>) {
    if !frame.told || !end.made() || world.process.journal.is_closed() {
        return;
    }
    let name = |code: NonZeroI32| call.codes().iter().find(|(_, c)| *c == code).map_or_else(|| format!("{code}"), |(n, _)| (*n).to_owned());
    let how = match (frame.report, failure) {
        (Some(code), _) => format!("→ {} (world.faults, after the call ran)", name(code)),
        _ if end.unwound() => "→ panicked".to_owned(),
        (None, Some(code)) => format!("→ {}", name(code)),
        (None, None) => "→ ok".to_owned(),
    };
    let (part, op) = split(call.entry());
    world.process.journal.record_text(part, op, how);
    world.process.machine.cards.look(&Turn::Library(call, &end));
}

/// Claims the innermost frame when it is this entry's announced call, and answers its world.
pub(crate) fn claim(entry: &'static str) -> Option<WorldRef> {
    with_frames(|f| match f.last_mut() {
        Some(top) if top.kind == Kind::Library && top.entry == entry => {
            top.kind = Kind::Claimed;
            Some(Arc::clone(&top.world))
        }
        _ => None,
    })
}

/// The world whose library is calling its own function: the innermost frame is another entry's
/// call into a library that world simulates, and the world simulates `file` too.
pub(crate) fn own_of(entry: &'static str, file: &str) -> Option<WorldRef> {
    let (world, top, kind) = FRAMES.with_borrow(|f| {
        f.last()
            .filter(|top| top.kind != Kind::Program && top.entry != entry)
            .map(|top| (Arc::clone(&top.world), top.entry, top.kind))
    })?;
    let simulates = |f: &str| world.process.libraries.simulated(f).is_some();
    let caller_simulated = kind == Kind::Claimed || super::linked::call_row(top).and_then(|(_, r)| r.file()).is_some_and(simulates);
    (caller_simulated && simulates(file)).then_some(world)
}

/// Runs a library's own function: framed, so what it calls is the library's own, and told to
/// nobody.
pub(crate) fn own<R>(world: &WorldRef, entry: &'static str, f: impl FnOnce() -> R) -> R {
    framed(world, entry, Kind::Claimed, f)
}

/// Runs program code a library calls back into, which the program gave to `entry`.
pub(crate) fn program<R>(world: &WorldRef, entry: &'static str, f: impl FnOnce() -> R) -> R {
    framed(world, entry, Kind::Program, f)
}

fn framed<R>(world: &WorldRef, entry: &'static str, kind: Kind, f: impl FnOnce() -> R) -> R {
    struct Pop;
    impl Drop for Pop {
        fn drop(&mut self) {
            with_frames(Vec::pop);
        }
    }
    with_frames(|fr| {
        fr.push(Frame {
            world: Arc::clone(world),
            entry,
            kind,
            told: false,
            report: None,
            door: false,
            kept: None,
        });
    });
    let _pop = Pop;
    f()
}

/// The world an unannounced call of a fake of `file` belongs to: the world of the fake this
/// thread is inside, or that called the program's code it is inside; else the thread's home; else
/// the one world in which this thread opened the file; else the one live world that simulates it.
/// A world that has ended counts only when no running one fits. `Err` holds the worlds when
/// several fit, in the order they were built, and is empty when none does.
pub(crate) fn of_unannounced(file: &str) -> Result<WorldRef, Vec<WorldRef>> {
    let simulates = |w: &WorldRef| w.process.libraries.simulated(file).is_some();
    if let Some(world) = FRAMES.with_borrow(|f| {
        f.last()
            .filter(|top| top.kind == Kind::Claimed || (top.kind == Kind::Program && simulates(&top.world)))
            .map(|top| Arc::clone(&top.world))
    }) {
        return Ok(world);
    }
    if let Some(home) = home::home() {
        return if simulates(&home) { Ok(home) } else { Err(Vec::new()) };
    }
    let live: Vec<WorldRef> = LIVE.lock().unwrap_or_else(PoisonError::into_inner).iter().filter_map(Weak::upgrade).filter(simulates).collect();
    let opened: Vec<WorldRef> = OPENED.with_borrow(|o| {
        live.iter()
            .filter(|w| o.iter().any(|(l, f)| f == file && l.as_ptr() == Arc::as_ptr(&w.process.libraries)))
            .cloned()
            .collect()
    });
    let fit = if opened.is_empty() { live } else { opened };
    // A world that has ended and is still held answers only when no world that runs fits: its
    // call is then declined there.
    let (mut running, mut ended): (Vec<WorldRef>, Vec<WorldRef>) = fit.into_iter().partition(|w| !w.process.journal.is_closed());
    let fit = if running.is_empty() { &mut ended } else { &mut running };
    if fit.len() == 1 { fit.pop().ok_or_else(Vec::new) } else { Err(mem::take(fit)) }
}
