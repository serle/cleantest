//! What a card may ask of the world while it is stepped: work for later, and effects outside
//! itself, which the world makes once the cards' lock is released.

use core::{fmt, fmt::Display, marker::PhantomData, ops::Range, time::Duration};
use std::{
    collections::BTreeMap,
    format,
    os::fd::AsFd,
    string::{String, ToString},
    vec::Vec,
};

use worldports::Timestamp;

use crate::{
    fabric::{LinkAddress, LinkEnd, Parcel},
    provider::LibraryThread,
};

use super::{
    Engine, FaultPoint, ProcessId, Window,
    cards::{After, Entry, Rest, Running, after},
    watch::Watch,
};

/// A card of engine `E`, in one world: a number, never a pointer to one. `Copy`; two compare
/// equal when they are one card.
pub struct Card<E> {
    pub(crate) at: usize,
    pub(crate) world: usize,
    engine: PhantomData<fn() -> E>,
}

impl<E> Card<E> {
    pub(crate) const fn new(at: usize, world: usize) -> Self {
        Self { at, world, engine: PhantomData }
    }
}

impl<E> Clone for Card<E> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<E> Copy for Card<E> {}
impl<E> PartialEq for Card<E> {
    fn eq(&self, other: &Self) -> bool {
        (self.at, self.world) == (other.at, other.world)
    }
}
impl<E> Eq for Card<E> {}
impl<E> fmt::Debug for Card<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Card({})", self.at)
    }
}

/// One piece of a card's work, as `at`, `in_order` and `when` answer it: what `cancel` takes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct WorkId(pub(crate) u64);

/// A stream of work that runs in the order it was given: a name and a number (`("land", qp)`).
pub type Stream = (&'static str, u64);

/// Everything a card may ask of the world while it is stepped. No world call is made through
/// it: what the world must do is done once the cards' lock is released.
pub struct Outbox<'a, E: Engine> {
    pub(crate) at: usize,
    pub(crate) held: &'a mut BTreeMap<WorkId, E::Work>,
    pub(crate) rest: &'a mut Rest,
}

impl<E: Engine> Outbox<'_, E> {
    /// Returns the instant of this step.
    #[must_use]
    pub fn now(&self) -> Timestamp {
        self.rest.now
    }
    /// Returns this card.
    #[must_use]
    pub fn me(&self) -> Card<E> {
        Card::new(self.at, self.rest.world)
    }
    /// Returns the process whose call the card answers: `None` in a step of the card's own. What a
    /// call makes on the card is that process's, until [`Turn::ProcessEnds`](super::Turn) names it.
    #[must_use]
    pub fn caller(&self) -> Option<ProcessId> {
        self.rest.caller
    }
    /// Returns whether no other thread can be making a call now, so every register may be read:
    /// true in a scheduled world, where one thread runs at a time.
    #[must_use]
    pub fn is_alone(&self) -> bool {
        self.rest.alone
    }
    /// Returns a number in `range` from the card's own stream, keyed by the run's seed and the
    /// card's name.
    pub fn draw(&mut self, range: Range<u64>) -> u64 {
        let s = &mut self.rest.rng[self.at];
        *s ^= *s << 13;
        *s ^= *s >> 7;
        *s ^= *s << 17;
        range.start + *s % (range.end.saturating_sub(range.start)).max(1)
    }
    /// Returns a time in `window` from the card's own stream.
    pub fn draw_from(&mut self, window: Window) -> Duration {
        let (least, most) = (window.least().as_nanos(), window.most().as_nanos());
        let least = u64::try_from(least).unwrap_or(u64::MAX);
        let most = u64::try_from(most).unwrap_or(u64::MAX);
        Duration::from_nanos(self.draw(least..most.saturating_add(1)))
    }
    /// Runs `work` after a time drawn from `window` and after everything given to `stream`
    /// before it. Where threads run free the window is due at once.
    pub fn in_order(&mut self, stream: Stream, window: Window, work: E::Work) -> WorkId {
        let wait = if self.rest.draws { self.draw_from(window) } else { Duration::ZERO };
        let drawn = after(self.rest.now, wait);
        let last = self.rest.last.entry((self.at, stream)).or_insert(drawn);
        *last = drawn.max(*last);
        let time = *last;
        self.hold(time, Some(stream), work)
    }
    /// Runs `work` at `time`: at once if `time` has come, behind what was given for that instant.
    pub fn at(&mut self, time: Timestamp, work: E::Work) -> WorkId {
        let time = time.max(self.rest.now);
        self.hold(time, None, work)
    }
    /// In `run` only: this piece is not done, so it runs again `delay` later, keeping its
    /// [`WorkId`]; what is behind it in its stream waits behind it.
    ///
    /// # Panics
    ///
    /// Outside this card's `run`.
    pub fn again(&mut self, delay: Duration, work: E::Work) {
        let Some(Running { at, id, order, stream, .. }) = self.rest.running else {
            panic!("{}: `out.again` is asked from `run`, for the work being run", self.rest.names[self.at]);
        };
        assert_eq!(at, self.at, "`out.again` is for the card whose work is running");
        let time = after(self.rest.now, delay.max(Duration::from_nanos(1)));
        if let Some(s) = stream {
            for d in self.rest.due.iter_mut().filter(|d| d.at == at && d.stream == Some(s)) {
                d.time = d.time.max(time);
            }
            let last = self.rest.last.entry((at, s)).or_insert(time);
            *last = time.max(*last);
        }
        self.held.insert(id, work);
        self.rest.due.push(Entry {
            time,
            order,
            id,
            at,
            stream,
            again: true,
        });
    }
    /// Runs `work` once the watched word holds what it wants.
    pub fn when(&mut self, watch: Watch, work: E::Work) -> WorkId {
        let id = self.keep(work);
        self.rest.watches.push((watch, id, self.at));
        id
    }
    /// Takes this card's own work back; `None` when it has run.
    pub fn cancel(&mut self, id: WorkId) -> Option<E::Work> {
        self.rest.due.retain(|d| d.id != id);
        self.rest.watches.retain(|w| w.1 != id);
        self.held.remove(&id)
    }
    /// Runs `f` on another card of this world, under the same lock, and answers what it answers.
    ///
    /// # Panics
    ///
    /// When `card` is this card or one being stepped further out (compare with `out.me()`), or
    /// a card of another world.
    pub fn other<P: Engine, R>(&mut self, card: Card<P>, f: impl FnOnce(&mut P, &mut Outbox<'_, P>) -> R) -> R {
        assert_eq!(card.world, self.rest.world, "out.other: a card of another world");
        self.rest
            .with_card(card.at, f)
            .unwrap_or_else(|| panic!("{}: out.other names a card being stepped: compare it with `out.me()`", self.rest.names[self.at]))
    }
    /// Runs `f` on the engine that each other process has of this card
    /// ([`Engine::EACH_PROCESS`]), and returns what it answers of each: the bytes they took of the
    /// memory all share.
    pub fn elsewhere<R>(&mut self, f: impl FnMut(&E) -> R) -> Vec<R> {
        self.rest.elsewhere(self.at, f)
    }
    /// Counts an arrival at point `P`, and answers the fault armed for it, if this is its turn.
    /// A fault that answers writes one journal line.
    pub fn reach<P: FaultPoint>(&mut self) -> Option<P> {
        if self.rest.running.is_some_and(|r| r.at == self.at && r.again) {
            // Work run again was counted when it first ran.
            return None;
        }
        let declared = self.rest.card_at(self.at);
        let n = self.rest.reached.entry((declared, P::NAME)).or_insert(0);
        *n += 1;
        let n = *n;
        let armed = self.rest.armed.iter().find(|(at, a)| *at == declared && a.point == P::NAME && a.nth.is_none_or(|x| x == n));
        let (_, armed) = armed?;
        let outcome = armed.outcome.downcast_ref::<P>().cloned()?;
        let how = format!("→ {} (world.faults)", armed.key);
        let card = self.rest.names[self.at].clone();
        self.rest.after.push(After::Journal { card, point: P::NAME, how });
        Some(outcome)
    }
    /// Projects a file under `/sys` (or anywhere in the world's files), with `text`.
    pub fn file(&mut self, path: impl AsRef<str>, text: impl Display) {
        self.rest.after.push(After::File(String::from(path.as_ref()), text.to_string()));
    }
    /// Records a failure of the test, naming the card, and returns: the step goes on.
    pub fn fail(&mut self, why: impl Display) {
        let card = self.rest.names[self.at].clone();
        self.rest.after.push(After::Fail { card, why: why.to_string() });
    }
    /// Projects a symbolic link at `path` (the `device` link of an RDMA device).
    pub fn link(&mut self, path: impl AsRef<str>, target: impl AsRef<str>) {
        self.rest.after.push(After::Link(String::from(path.as_ref()), String::from(target.as_ref())));
    }
    /// Writes `bytes` to a descriptor: an event descriptor a completion channel is. A write the
    /// kernel refuses is a recorded failure, and the step goes on.
    pub fn write(&mut self, fd: impl AsFd, bytes: &[u8]) {
        let card = self.rest.names[self.at].clone();
        let fd = fd.as_fd().try_clone_to_owned();
        self.rest.after.push(After::Write { card, fd, bytes: bytes.to_vec() });
    }
    /// Sends `parcel` from `end`, one of the card's, and answers when the last of it has left:
    /// now, where the link has no `bandwidth:`. What becomes of it, the sender is not told.
    pub fn send(&mut self, end: LinkEnd, parcel: Parcel) -> Timestamp {
        self.rest.links.send(end, parcel, self.rest.now)
    }
    /// Returns when the line of `end` is free: a card that sends one thing after another sends the
    /// next then.
    #[must_use]
    pub fn line_free(&self, end: LinkEnd) -> Timestamp {
        self.rest.links.line_free(end, self.rest.now)
    }
    /// Returns the largest packet `end`'s link takes, its own headers not counted.
    #[must_use]
    pub fn mtu(&self, end: LinkEnd) -> u32 {
        self.rest.links.bounds(end).0
    }
    /// Returns how many bytes may wait for the line of `end`; `None` for any number.
    #[must_use]
    pub fn queue(&self, end: LinkEnd) -> Option<u64> {
        self.rest.links.bounds(end).1
    }
    /// Returns whether the declared links lead from `end` to an owner of `address`, whatever is
    /// cut or lost on them now.
    #[must_use]
    pub fn reaches(&self, end: LinkEnd, address: &LinkAddress) -> bool {
        self.rest.links.reaches(end, address)
    }
    /// Says that the card has `address` on `end`: a switch sends there what is for it.
    pub fn claim(&mut self, end: LinkEnd, address: LinkAddress) {
        self.rest.links.claim(end, address);
    }
    /// Says that the card no longer has `address` on `end`.
    pub fn disclaim(&mut self, end: LinkEnd, address: LinkAddress) {
        self.rest.links.disclaim(end, address);
    }
    /// Wakes a thread of a library's own: what a card does whose work calls the program back.
    pub fn wake(&mut self, thread: &LibraryThread) {
        self.rest.after.push(After::Wake(thread.clone()));
    }
    fn keep(&mut self, work: E::Work) -> WorkId {
        let id = WorkId(self.rest.next_id);
        self.rest.next_id += 1;
        self.held.insert(id, work);
        id
    }
    fn hold(&mut self, time: Timestamp, stream: Option<Stream>, work: E::Work) -> WorkId {
        let id = self.keep(work);
        self.rest.due.push(Entry {
            time,
            order: id.0,
            id,
            at: self.at,
            stream,
            again: false,
        });
        id
    }
}
