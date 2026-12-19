//! A world's cards: one lock over all of them, the work they hold for later, and the steps that
//! run it.
//!
//! ```text
//!  a library call ends ─┐
//!  an idle poll ────────┤                  one lock
//!  time reaches work ───┼─▶ step(now) ─▶ [ look at every card ─▶ run what is due, in order ]
//!  a watched word holds ┘                                          │ lock let go
//!                                                                  ▼
//!                                    effects: journal, files, descriptors, wakes
//! ```
//!
//! A scheduled run steps the cards as events of its own: at every choice of a thread it runs the
//! work whose time has come or whose word holds. Where threads run free, the thread that ends a
//! call, polls idle or moves the clock steps them.
//!
//! The cards' lock is never held with the clock's, and nothing outside the cards is called under
//! it: an engine's requests are kept and made once it is let go.

mod power;
mod processes;

use core::{
    any::{Any, TypeId},
    cell::Cell,
    fmt,
    sync::atomic::{AtomicU32, AtomicUsize, Ordering},
    time::Duration,
};
use std::{
    boxed::Box,
    collections::BTreeMap,
    format, mem,
    os::fd::OwnedFd,
    panic::{AssertUnwindSafe, Location, catch_unwind, resume_unwind},
    string::String,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread_local,
    vec::Vec,
};

use serde_json::Value;
use worldports::Timestamp;

use self::processes::Side;
use super::{
    Card, Declared, Engine, Outbox, ProcessId, Turn,
    fault::Armed,
    outbox::{Stream, WorkId},
    row::CardRow,
    watch::{Stands, Watch},
};
use crate::{
    Process, SimClock, WorldError,
    error::refused,
    fabric::{LinkEnd, MachineLinks, Parcel},
    journal::Journal,
    os::host::Host,
    points::FaultsDecl,
    provider::LibraryThread,
    sched::{
        core::Events,
        place::{Fired, MachineId},
        run::firing,
    },
};

/// How many empty polls the thread that alone can move the clock may make while a card holds work
/// for later.
const EMPTY_POLLS: u32 = 128;

/// Work held for a time.
pub(crate) struct Entry {
    pub(crate) time: Timestamp,
    /// The order it was given in, which breaks a tie.
    pub(crate) order: u64,
    pub(crate) id: WorkId,
    pub(crate) at: usize,
    pub(crate) stream: Option<Stream>,
    pub(crate) again: bool,
}

/// The work being run, for `again` and `reach`.
#[derive(Clone, Copy)]
pub(crate) struct Running {
    pub(crate) at: usize,
    pub(crate) id: WorkId,
    pub(crate) order: u64,
    pub(crate) stream: Option<Stream>,
    pub(crate) again: bool,
}

/// What a step asked of the world, made once the cards' lock is let go.
pub(crate) enum After {
    Journal { card: String, point: &'static str, how: String },
    File(String, String),
    Wake(LibraryThread),
    Link(String, String),
    Fail { card: String, why: String },
    Write { card: String, fd: std::io::Result<OwnedFd>, bytes: Vec<u8> },
}

/// Everything of the cards but the engine being stepped.
pub(crate) struct Rest {
    pub(crate) world: usize,
    pub(crate) links: MachineLinks,
    pub(crate) now: Timestamp,
    /// Windows are drawn: the world is scheduled.
    pub(crate) draws: bool,
    pub(crate) alone: bool,
    slots: Vec<Option<Box<dyn AnySlot>>>,
    /// Whose each slot is.
    sides: Vec<Side>,
    /// What the declared cards are made from again at a boot.
    declared: Vec<CardDecl>,
    /// The process whose call the cards answer, while they do.
    pub(crate) caller: Option<ProcessId>,
    /// What every stream of random numbers grows from.
    seed: u64,
    pub(crate) names: Vec<String>,
    /// What names each card's stream of random numbers.
    streams: Vec<String>,
    pub(crate) rng: Vec<u64>,
    pub(crate) due: Vec<Entry>,
    /// The last instant given to each stream.
    pub(crate) last: BTreeMap<(usize, Stream), Timestamp>,
    pub(crate) running: Option<Running>,
    pub(crate) watches: Vec<(Watch, WorkId, usize)>,
    pub(crate) after: Vec<After>,
    pub(crate) armed: Vec<(usize, Armed)>,
    pub(crate) reached: BTreeMap<(usize, &'static str), u64>,
    pub(crate) next_id: u64,
    /// Cards whose engine panicked: never stepped again.
    stopped: Vec<bool>,
}

/// One card's engine and the work it holds.
pub(crate) struct Slot<E: Engine> {
    pub(crate) engine: E,
    pub(crate) held: BTreeMap<WorkId, E::Work>,
}

/// A [`Slot`] with its engine's type erased.
pub(crate) trait AnySlot: Send {
    fn engine(&self) -> TypeId;
    fn look(&mut self, at: usize, turn: &Turn<'_>, rest: &mut Rest);
    /// Runs the work `id`, if the card still holds it.
    fn run(&mut self, at: usize, id: WorkId, rest: &mut Rest) -> bool;
    fn arrive(&mut self, at: usize, end: LinkEnd, parcel: Parcel, rest: &mut Rest) -> Option<Parcel>;
    /// Forgets the work `id`.
    fn forget(&mut self, id: WorkId);
    fn any(&mut self) -> &mut dyn Any;
}

impl<E: Engine> AnySlot for Slot<E> {
    fn engine(&self) -> TypeId {
        TypeId::of::<E>()
    }
    fn look(&mut self, at: usize, turn: &Turn<'_>, rest: &mut Rest) {
        self.engine.look(turn, &mut Outbox { at, held: &mut self.held, rest });
    }
    fn run(&mut self, at: usize, id: WorkId, rest: &mut Rest) -> bool {
        let Some(work) = self.held.remove(&id) else { return false };
        self.engine.run(work, &mut Outbox { at, held: &mut self.held, rest });
        true
    }
    fn arrive(&mut self, at: usize, end: LinkEnd, parcel: Parcel, rest: &mut Rest) -> Option<Parcel> {
        self.engine.arrive(end, parcel, &mut Outbox { at, held: &mut self.held, rest })
    }
    fn forget(&mut self, id: WorkId) {
        self.held.remove(&id);
    }
    fn any(&mut self) -> &mut dyn Any {
        self
    }
}

impl Rest {
    /// Makes the engine of `decl`, in slot `at`.
    fn plug(&mut self, at: usize, decl: CardDecl) -> Result<(), WorldError> {
        let CardDecl { key, declared, keys, row, .. } = decl;
        let slot = (row.plug)(at, &declared, keys, self).map_err(|e| {
            let key = if e.key.is_empty() { key } else { format!("{key}.{}", e.key) };
            refused(format!("world.host.{key}"), e.why)
        })?;
        self.slots[at] = Some(slot);
        Ok(())
    }

    /// Runs `f` on card `at` as a `P`, its slot put back however `f` ends; `None` when the card
    /// is being stepped already.
    pub(crate) fn with_card<P: Engine, R>(&mut self, at: usize, f: impl FnOnce(&mut P, &mut Outbox<'_, P>) -> R) -> Option<R> {
        self.with_slot(at, |slot, rest| {
            let Some(slot) = slot.any().downcast_mut::<Slot<P>>() else {
                panic!("`{}` is not a card of this engine", rest.names[at]);
            };
            f(&mut slot.engine, &mut Outbox { at, held: &mut slot.held, rest })
        })
    }

    fn with_slot<R>(&mut self, at: usize, f: impl FnOnce(&mut dyn AnySlot, &mut Self) -> R) -> Option<R> {
        let mut slot = self.slots.get_mut(at)?.take()?;
        let ran = catch_unwind(AssertUnwindSafe(|| f(&mut *slot, self)));
        self.slots[at] = Some(slot);
        Some(ran.unwrap_or_else(|p| resume_unwind(p)))
    }

    /// Runs `f` on card `at`, as a step: an engine that panics is stopped, and the test fails.
    fn step(&mut self, at: usize, what: &str, f: impl FnOnce(&mut dyn AnySlot, &mut Self)) {
        if self.stopped[at] {
            return;
        }
        let ran = catch_unwind(AssertUnwindSafe(|| self.with_slot(at, f)));
        self.running = None;
        if let Err(p) = ran {
            let text = cleantest_process::panic_text(&*p);
            self.stopped[at] = true;
            self.due.retain(|d| d.at != at);
            self.watches.retain(|w| w.2 != at);
            let card = self.names[at].clone();
            let why = format!("its engine panicked in `{what}`: {text}");
            self.after.push(After::Fail { card, why });
        }
    }

    /// Turns each watch that holds into work due now, and ends those whose memory is gone.
    fn wake_watches(&mut self) -> bool {
        let mut woke = false;
        for (watch, id, at) in mem::take(&mut self.watches) {
            match watch.stands() {
                Stands::Waits => self.watches.push((watch, id, at)),
                Stands::Holds => {
                    woke = true;
                    self.due.push(Entry {
                        time: self.now,
                        order: id.0,
                        id,
                        at,
                        stream: None,
                        again: false,
                    });
                }
                Stands::Retired(memory) => {
                    let card = self.names[at].clone();
                    let why = format!("work of `{card}` waited for a word of `{memory}`, which is retired");
                    self.after.push(After::Fail { card, why });
                    let _ = self.with_slot(at, |slot, _| slot.forget(id));
                }
            }
        }
        woke
    }

    /// Runs everything due by `self.now`, in `(time, order)` order, and what that makes due.
    fn run_due(&mut self) -> u64 {
        let until = self.now;
        let mut ran = 0;
        loop {
            self.wake_watches();
            let next = (0..self.due.len()).filter(|i| self.due[*i].time <= until).min_by_key(|i| (self.due[*i].time, self.due[*i].order));
            let Some(next) = next else { break };
            let e = self.due.swap_remove(next);
            self.now = e.time;
            self.running = Some(Running {
                at: e.at,
                id: e.id,
                order: e.order,
                stream: e.stream,
                again: e.again,
            });
            self.step(e.at, "run", |slot, rest| {
                slot.run(e.at, e.id, rest);
            });
            self.running = None;
            ran += 1;
        }
        self.now = until;
        ran
    }
}

/// Numbers worlds, so a [`Card`] is told apart from another world's.
static WORLDS: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    /// This thread holds a world's cards.
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

/// The cards' lock, held: what a step asked for is taken with it.
struct Held<'a>(MutexGuard<'a, Rest>);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        INSIDE.set(false);
    }
}

/// The cards of one world.
pub(crate) struct Cards {
    rest: Mutex<Rest>,
    /// How many cards there are, and one more where the machine has links, set once the world is
    /// built: 0 skips every step.
    count: AtomicUsize,
    /// How many words are watched, and one more while links run free: a spin point looks only
    /// when there is one.
    watched: AtomicUsize,
    empty: AtomicU32,
    journal: Journal,
    clock: SimClock,
    host: Arc<Host>,
}

impl fmt::Debug for Cards {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Cards(..)")
    }
}

/// A device entry as one of the engines that claimed it has it.
#[derive(Clone)]
pub(crate) struct CardDecl {
    /// Its place, as an error names it: `devices[0].nic`.
    pub(crate) key: String,
    pub(crate) declared: Declared,
    pub(crate) keys: Value,
    pub(crate) row: CardRow,
    /// Another engine has the entry too.
    pub(crate) shared: bool,
}

impl CardDecl {
    /// What names its stream of random numbers: the engines of one entry draw apart.
    fn stream(&self) -> String {
        let name = &self.declared.name;
        if self.shared { format!("{name} {}", (self.row.engine)()) } else { name.clone() }
    }
}

/// The card `<card>.<point>` names, and the point's name, if one of `cards` is named so.
pub(crate) fn card_of<'p>(cards: &[CardDecl], point: &'p str) -> Option<(&'p str, &'p str)> {
    let (card, name) = point.split_once('.')?;
    cards.iter().any(|c| c.declared.name == card).then_some((card, name))
}

/// The faults of `faults` that are on points of `cards`, read.
///
/// # Errors
///
/// A point the card does not have, or a fault its point does not take.
pub(crate) fn armed(cards: &[CardDecl], faults: &FaultsDecl) -> Result<Vec<(usize, Armed)>, WorldError> {
    let mut out = Vec::new();
    for (point, value) in faults.raw() {
        let Some((card, name)) = card_of(cards, point) else { continue };
        let key = format!("world.faults.{point}");
        let points = || {
            cards
                .iter()
                .enumerate()
                .filter(|(_, c)| c.declared.name == card)
                .flat_map(|(at, c)| c.row.points.iter().map(move |r| (at, r)))
        };
        let Some((at, row)) = points().find(|(_, r)| r.name() == name) else {
            let has: Vec<_> = points().map(|(_, r)| r.name()).collect();
            return Err(refused(key, format!("`{name}` is no point of card `{card}`; it has {has:?}")));
        };
        let read = super::fault::arm(row, value.clone()).map_err(|why| refused(key, why))?;
        out.extend(read.into_iter().map(|a| (at, a)));
    }
    Ok(out)
}

fn stream_of(seed: u64, name: &str) -> u64 {
    let h = name.bytes().fold(seed ^ 0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    // The generator's one fixed point is 0.
    h.max(1)
}

impl Cards {
    pub(crate) fn new(journal: Journal, clock: SimClock, host: Arc<Host>, links: MachineLinks) -> Arc<Self> {
        let rest = Rest {
            world: WORLDS.fetch_add(1, Ordering::Relaxed),
            links,
            now: Timestamp::ZERO,
            draws: false,
            alone: false,
            slots: Vec::new(),
            sides: Vec::new(),
            declared: Vec::new(),
            caller: None,
            seed: 0,
            names: Vec::new(),
            streams: Vec::new(),
            rng: Vec::new(),
            due: Vec::new(),
            last: BTreeMap::new(),
            running: None,
            watches: Vec::new(),
            after: Vec::new(),
            armed: Vec::new(),
            reached: BTreeMap::new(),
            next_id: 1,
            stopped: Vec::new(),
        };
        Arc::new(Self {
            rest: Mutex::new(rest),
            count: AtomicUsize::new(0),
            watched: AtomicUsize::new(0),
            empty: AtomicU32::new(0),
            journal,
            clock,
            host,
        })
    }

    /// # Panics
    ///
    /// When the thread is inside a card: `call` may wait or run the program's code.
    pub(crate) fn outside(call: &str) {
        assert!(!INSIDE.get(), "`{call}` inside a card: take what it needs out of the closure, and call it after");
    }

    /// Takes the cards at the instant the clock reads.
    fn held(&self, now: Timestamp) -> Held<'_> {
        assert!(
            !INSIDE.get(),
            "a world's cards were asked for from inside a card: an engine makes no world call, and a closure given to `card` reaches another card with `out.other`"
        );
        let mut rest = self.rest.lock().unwrap_or_else(PoisonError::into_inner);
        INSIDE.set(true);
        rest.now = now;
        Held(rest)
    }

    /// Lets the cards go, and makes what their steps asked for.
    fn release(&self, mut held: Held<'_>) {
        let after = mem::take(&mut held.0.after);
        let links = held.0.links.runs_free().then(|| (held.0.links.clone(), held.0.now));
        self.watched.store(held.0.watches.len() + usize::from(links.is_some()), Ordering::Release);
        drop(held);
        for a in after {
            match a {
                After::Journal { card, point, how } => self.journal.record_always(&card, point, how),
                After::File(path, text) => self.host.lock().show(path, text),
                After::Link(path, target) => self.host.lock().show_link(path, target),
                After::Fail { card, why } => self.fail(card, &why),
                After::Wake(thread) => thread.wake(),
                After::Write { card, fd, bytes } => {
                    let wrote = fd.and_then(|fd| cleantest_process::kernel::write(std::os::fd::AsFd::as_fd(&fd), &bytes));
                    match wrote {
                        Ok(n) if n == bytes.len() => {}
                        Ok(n) => self.fail(card, &format!("a write of {} bytes to a descriptor moved {n}", bytes.len())),
                        Err(e) => self.fail(card, &format!("a write of {} bytes to a descriptor failed: {e}", bytes.len())),
                    }
                }
            }
        }
        if let Some((links, now)) = links {
            links.run(now);
        }
    }

    #[track_caller]
    fn fail(&self, card: String, why: &str) {
        let text = format!("{card}: {why}");
        let _ = self.journal.decline("device", card, text, Location::caller());
    }

    /// Makes each card of `decls`, in their order, and arms `faults` on them.
    ///
    /// # Errors
    ///
    /// The key refused, under `world.host`, and why.
    pub(crate) fn plug(&self, decls: Vec<CardDecl>, armed: Vec<(usize, Armed)>, seed: u64) -> Result<(), WorldError> {
        let now = self.clock.now_unobserved();
        let mut held = self.held(now);
        (held.0.armed, held.0.seed) = (armed, seed);
        held.0.declared.clone_from(&decls);
        for d in decls {
            let rest = &mut *held.0;
            let at = rest.add(&d, d.stream(), Side::first(rest.slots.len(), &d));
            rest.plug(at, d)?;
        }
        let links = usize::from(held.0.links.is_wired());
        self.count.store(held.0.slots.len() + links, Ordering::Release);
        self.release(held);
        Ok(())
    }

    /// Whether the world has a card.
    pub(crate) fn has_card(&self) -> bool {
        !self.rest.lock().unwrap_or_else(PoisonError::into_inner).slots.is_empty()
    }

    /// Whether the world has no card and no link.
    pub(crate) fn is_empty(&self) -> bool {
        self.count.load(Ordering::Acquire) == 0
    }

    /// Joins a scheduled run of seed `seed`: windows are drawn from here, and one thread runs at
    /// a time.
    pub(crate) fn schedule(&self, seed: u64) {
        let mut rest = self.rest.lock().unwrap_or_else(PoisonError::into_inner);
        (rest.draws, rest.alone, rest.seed) = (true, true, seed);
        let rest = &mut *rest;
        for (rng, name) in rest.rng.iter_mut().zip(&rest.streams) {
            *rng = stream_of(seed, name);
        }
    }

    /// Looks at every card for `turn`, then runs what is due.
    pub(crate) fn look(&self, turn: &Turn<'_>) {
        if self.is_empty() || INSIDE.get() {
            return;
        }
        let now = self.clock.now_unobserved();
        let mut held = self.held(now);
        for at in 0..held.0.slots.len() {
            held.0.step(at, "look", |slot, rest| slot.look(at, turn, rest));
        }
        held.0.run_due();
        self.release(held);
        self.empty.store(0, Ordering::Relaxed);
    }

    /// Looks at card `at` for `turn`, then runs what is due.
    pub(crate) fn look_at(&self, at: usize, turn: &Turn<'_>) {
        let mut held = self.held(self.clock.now_unobserved());
        held.0.step(at, "look", |slot, rest| slot.look(at, turn, rest));
        held.0.run_due();
        self.release(held);
    }

    /// Gives card `at` a parcel that came to `end` at `now`, and answers what it leaves of it.
    pub(crate) fn arrive(&self, at: usize, end: LinkEnd, parcel: Parcel, now: Timestamp) -> Option<Parcel> {
        let mut left = None;
        let mut held = self.held(now);
        held.0.step(at, "arrive", |slot, rest| left = slot.arrive(at, end, parcel, rest));
        held.0.run_due();
        self.release(held);
        left
    }

    /// A poll that found nothing, where threads run free.
    pub(crate) fn idle(&self) {
        if self.is_empty() {
            return;
        }
        let polls = self.empty.load(Ordering::Relaxed);
        self.look(&Turn::Idle);
        let Some(at) = self.later().filter(|_| self.clock.moved_only_here()) else {
            return;
        };
        self.empty.store(polls + 1, Ordering::Relaxed);
        if polls + 1 == EMPTY_POLLS {
            let (card, time) = at;
            let why = format!(
                "{EMPTY_POLLS} polls found nothing while its next work is due at {time}, and only this thread can move the clock (now {}): advance it",
                self.clock.now_unobserved()
            );
            self.fail(card, &why);
        }
    }

    /// A spin of a free thread: runs the work whose word holds. One load when none is watched.
    pub(crate) fn spin(&self) {
        if self.watched.load(Ordering::Acquire) > 0 && !INSIDE.get() {
            self.run(self.clock.now_unobserved());
        }
    }

    /// Runs what is due by `now`; returns how much that was.
    pub(crate) fn run(&self, now: Timestamp) -> u64 {
        let mut held = self.held(now);
        let ran = held.0.run_due();
        self.release(held);
        ran
    }

    /// The card whose work is due next, and when.
    fn later(&self) -> Option<(String, Timestamp)> {
        let rest = self.rest.lock().unwrap_or_else(PoisonError::into_inner);
        let card = rest.due.iter().min_by_key(|d| (d.time, d.order)).map(|d| (rest.names[d.at].clone(), d.time));
        let parcel = rest.links.next().map(|at| (String::from("links"), at));
        card.into_iter().chain(parcel).min_by_key(|(_, at)| *at)
    }

    /// The earliest instant work is due: the present one when a watched word holds.
    pub(crate) fn next(&self) -> Option<Timestamp> {
        if self.is_empty() || INSIDE.get() {
            return None;
        }
        let rest = self.rest.lock().unwrap_or_else(PoisonError::into_inner);
        if rest.watches.iter().any(|w| !matches!(w.0.stands(), Stands::Waits)) {
            return Some(Timestamp::ZERO);
        }
        rest.due.iter().map(|d| d.time).min()
    }

    /// The earliest instant work is due or a parcel arrives, where threads run free.
    pub(crate) fn next_free(&self) -> Option<Timestamp> {
        let parcel = self.rest.lock().unwrap_or_else(PoisonError::into_inner).links.next();
        self.next().into_iter().chain(parcel).min()
    }

    /// Runs `f` on `card` for a call of `process`, at the present instant: after what was due
    /// before it, and then what it made due now.
    ///
    /// # Panics
    ///
    /// For a card of another world, and inside another card; a panic of `f` goes on once the
    /// card is back and the lock is free.
    pub(crate) fn on<E: Engine, R>(&self, process: &Process, card: Card<E>, f: impl FnOnce(&mut E, &mut Outbox<'_, E>) -> R) -> R {
        let now = self.clock.now_unobserved();
        let mut held = self.held(now);
        assert_eq!(card.world, held.0.world, "a card of another world");
        // Where threads run free, time may have passed with nobody to step the cards.
        if !held.0.draws {
            held.0.run_due();
        }
        held.0.caller = Some(process.id());
        let ran = catch_unwind(AssertUnwindSafe(|| held.0.with_card(card.at, f)));
        held.0.caller = None;
        held.0.run_due();
        self.release(held);
        match ran {
            Ok(Some(r)) => r,
            Ok(None) => panic!("the card is being stepped"),
            Err(p) => resume_unwind(p),
        }
    }

    /// The cards whose engine is an `E`, as `process` has them, by name, in the declared order.
    pub(crate) fn of<E: Engine>(&self, process: &Process) -> Vec<(String, Card<E>)> {
        let mut rest = self.rest.lock().unwrap_or_else(PoisonError::into_inner);
        rest.of::<E>(process).into_iter().map(|at| (rest.names[at].clone(), Card::new(at, rest.world))).collect()
    }

    /// The world's last look, and the work left: faults that never fired, as the world's end
    /// reports them.
    pub(crate) fn end(&self) -> Vec<String> {
        if self.is_empty() {
            return Vec::new();
        }
        self.look(&Turn::WorldEnds);
        let mut rest = self.rest.lock().unwrap_or_else(PoisonError::into_inner);
        let left = rest.due.len() + rest.watches.len();
        rest.due.clear();
        rest.watches.clear();
        let unfired = rest
            .armed
            .iter()
            .filter(|(at, a)| {
                let reached = rest.reached.get(&(*at, a.point)).copied().unwrap_or(0);
                reached < a.nth.unwrap_or(1)
            })
            .map(|(at, a)| {
                let reached = rest.reached.get(&(*at, a.point)).copied().unwrap_or(0);
                format!("world.faults.{}.{}: the fault never fired: the card reached its point {reached} time(s)", rest.names[*at], a.point)
            })
            .collect();
        drop(rest);
        if left > 0 {
            self.journal.record_text("device", "end", format!("{left} piece(s) of work were not due"));
        }
        unfired
    }
}

/// The cards' work, as a scheduled run's events.
pub(crate) struct CardEvents(pub(crate) Arc<Cards>);

impl Events for CardEvents {
    fn next(&self) -> Option<u64> {
        self.0.next().map(Timestamp::as_nanos)
    }
    fn fire(&mut self, now: u64) -> Fired {
        let done = if self.0.is_empty() { 0 } else { firing(|| self.0.run(Timestamp::from_nanos(now))) };
        Fired::on(MachineId::NONE, done)
    }
}

/// What a step adds to a time, the last instant when it is past it.
pub(crate) fn after(t: Timestamp, d: Duration) -> Timestamp {
    t.checked_add(d).unwrap_or(Timestamp::MAX)
}
