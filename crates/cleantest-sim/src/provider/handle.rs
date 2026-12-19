//! `Provider`: the handle a fake is given, one library file in one world.

use core::{any::type_name, fmt, future::Future, marker::PhantomData, panic::Location};
use std::{borrow::ToOwned, boxed::Box, format, string::String, vec::Vec};

use worldports::{Call, Clock, RandomStream, Timestamp};

use super::{
    frames::{self, WorldRef},
    state::outside,
    thread::LibraryThread,
};
use crate::{
    SimClock, SimEnv, SimFs, SimNetwork, SimOs,
    device::{Card, Cards, DeviceMemories, Engine, Outbox},
    sched::run,
};

/// The handle a fake is given: one library file in one world.
///
/// It reaches the file's state and keys, and the world's clock, environment, files and OS as the
/// library's own code would: what a fake does through it is told to nobody.
///
/// `Clone` and `Debug`; neither `Send` nor `Sync`: it is good on the thread and for the call it
/// was handed to.
#[derive(Clone)]
pub struct Provider<'w> {
    world: &'w WorldRef,
    file: &'static str,
    not_send: PhantomData<*mut ()>,
}

impl fmt::Debug for Provider<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Provider({:?})", self.file)
    }
}

/// The clock of a provider's world. It has [`Clock`]'s calls, and no way to move time.
#[derive(Clone)]
pub struct WorldClock(SimClock);

impl fmt::Debug for WorldClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WorldClock(..)")
    }
}

impl Clock for WorldClock {
    fn now(&self) -> Timestamp {
        self.0.now_unobserved()
    }
    fn sleep_by(&self, deadline: Timestamp) {
        self.0.sleep_by(deadline);
    }
    fn sleep_by_async(&self, deadline: Timestamp) -> impl Future<Output = ()> + Send + use<> {
        self.0.sleep_by_async(deadline)
    }
}

impl<'w> Provider<'w> {
    pub(crate) fn new(world: &'w WorldRef, file: &'static str) -> Self {
        Self { world, file, not_send: PhantomData }
    }
    /// The library file this handle is of: the file whose fake is answering, or the one the
    /// world was asked for.
    #[must_use]
    pub fn file(&self) -> &str {
        self.file
    }
    /// Another library file of this world, as its own fakes see it. `None` when this world does
    /// not simulate `file`: the scenario does not declare it, or declares it with another backend.
    #[must_use]
    pub fn library(&self, file: &str) -> Option<Provider<'w>> {
        let s = self.world.process.libraries.simulated(file)?;
        Some(Provider::new(self.world, s.rows.file))
    }
    /// Loads `file`, and what it needs, into the process, as a library that opens its plugins with
    /// `dlopen` does: a program then finds it there. The scenario need not name the file. `false`,
    /// and nothing done, where it does not load.
    pub fn load(&self, file: &str) -> bool {
        let process = &self.world.process;
        let opened = process.libraries.open_set(&[file]);
        for raw in opened.iter().flatten() {
            process.link_map.open(*raw, false);
        }
        opened.is_ok()
    }
    /// Runs `f` on this file's one `T` in this world, made by `Default` the first time it is
    /// asked for. A fork's child starts with a clone of it.
    ///
    /// # Panics
    ///
    /// When called inside a closure given to `state` or `random`.
    pub fn state<T: Default + Clone + Send + 'static, R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        self.world.process.library.state(self.file, f)
    }
    /// The file's keys: its entry under the scenario's `libraries:`, read into the type its
    /// block names under `keys:`.
    ///
    /// # Panics
    ///
    /// When the block names no `keys:` type for the file, or names another type than `K`.
    #[must_use]
    pub fn keys<K: Send + Sync + 'static>(&self) -> &'w K {
        let file = self.file;
        let Some(s) = self.world.process.libraries.simulated(file) else {
            panic!("`{file}` is not simulated in this world, so it has no keys");
        };
        let Some(keys) = s.keys() else {
            panic!("the block that simulates `{file}` names no `keys:` type, and `{}` was asked for", type_name::<K>());
        };
        keys.downcast_ref::<K>()
            .unwrap_or_else(|| panic!("the keys of `{file}` are a `{}`, not a `{}`", s.rows.keys.type_name().unwrap_or("?"), type_name::<K>()))
    }
    /// The machine's own id, 32 hex digits, as `/etc/machine-id` holds it: no other machine's of the
    /// run, and the same after a boot.
    #[must_use]
    pub fn machine_id(&self) -> String {
        self.world.process.machine.host.lock().machine.machine_id()
    }
    /// The world's clock.
    #[must_use]
    pub fn clock(&self) -> WorldClock {
        WorldClock(self.world.process.machine.clock.clone())
    }
    /// The world's environment variables.
    #[must_use]
    pub fn env(&self) -> &'w SimEnv {
        &self.world.env
    }
    /// The world's files.
    #[must_use]
    pub fn fs(&self) -> &'w SimFs {
        &self.world.fs
    }
    /// The world's OS.
    #[must_use]
    pub fn os(&self) -> &'w SimOs {
        &self.world.os
    }
    /// The world's network, as a library that puts a program on a port reaches it.
    #[must_use]
    pub fn network(&self) -> SimNetwork<'w> {
        SimNetwork::new(self.world.os.kernel())
    }
    /// Runs `f` on this file's stream of random numbers for `key`: the same numbers in every run
    /// of the test, whatever else draws.
    ///
    /// # Panics
    ///
    /// When called inside a closure given to `state` or `random`.
    pub fn random<R>(&self, key: &str, f: impl FnOnce(&mut RandomStream) -> R) -> R {
        self.world.process.library.random(self.file, key, f)
    }
    /// Says that the call looked for something and found nothing yet (an empty completion queue,
    /// work not finished): in a scheduled run a thread that only polls lets time reach the next
    /// event, whether or not it gives a spin hint between its looks.
    pub fn nothing_yet(&self) {
        run::nothing_yet_here();
    }
    /// Records a failure of the test: the program used the library in a way the real one does
    /// not allow, or the fake cannot go on. The test fails with it at the world's end.
    #[track_caller]
    pub fn fail(&self, why: impl fmt::Display) {
        let _ = self.world.process.journal.decline("library", self.file.to_owned(), format!("{}: {why}", self.file), Location::caller());
    }
    /// The address of this world's instance of a data export of the file. It is the same for as
    /// long as the world lives; reading or writing through it is the caller's `unsafe`.
    ///
    /// # Panics
    ///
    /// When the file has no export `symbol`, or its type is not `T`.
    #[must_use]
    pub fn export<T: 'static>(&self, symbol: &str) -> *mut T {
        let row = self
            .rows()
            .exports
            .iter()
            .find(|r| r.symbol == symbol)
            .unwrap_or_else(|| panic!("`{}` has no export `{symbol}`", self.file));
        self.world.process.library.export(self.file, row)
    }
    /// The address of the calling thread's instance of a thread-local of the file. It is good
    /// on that thread, for as long as the thread and the world live.
    ///
    /// # Panics
    ///
    /// When the file has no thread-local `symbol`, or its type is not `T`.
    #[must_use]
    pub fn thread_local<T: 'static>(&self, symbol: &str) -> *mut T {
        let row = self
            .rows()
            .thread_locals
            .iter()
            .find(|r| r.symbol == symbol)
            .unwrap_or_else(|| panic!("`{}` has no thread-local `{symbol}`", self.file));
        self.world.process.library.thread_local(self.file, row)
    }
    /// The world's device memory, as this file's fakes map and find it.
    #[must_use]
    pub fn memories(&self) -> DeviceMemories<'w> {
        DeviceMemories::new(self.file, &self.world.os)
    }
    /// The cards of this world whose engine is an `E`, each with its name, in the order the
    /// scenario declares them.
    #[must_use]
    pub fn cards<E: Engine>(&self) -> Vec<(String, Card<E>)> {
        self.world.process.machine.cards.of(&self.world.process)
    }
    /// Runs `f` on one card's engine and answers what it answers; then runs what it made due.
    ///
    /// No other thread reaches any card meanwhile, so `f` makes no call of the world: memory is
    /// mapped before, and another card is reached with [`Outbox::other`].
    ///
    /// # Panics
    ///
    /// For a card of another world, or inside another card's closure or step.
    pub fn card<E: Engine, R>(&self, card: Card<E>, f: impl FnOnce(&mut E, &mut Outbox<'_, E>) -> R) -> R {
        self.world.process.machine.cards.on(&self.world.process, card, f)
    }
    /// Starts a thread of the library's own, named `name`: it sleeps until it is woken, runs
    /// `step` once, and sleeps again, until it is stopped or the world ends.
    ///
    /// A `step` that panics fails the test, naming the library and the thread, and is the
    /// thread's last.
    ///
    /// # Panics
    ///
    /// When the machine starts no thread, when `name` is no thread's name (at most 15 bytes), and
    /// inside a closure given to `state` or `random`.
    ///
    /// # Examples
    ///
    /// ```
    /// use cleantest_sim::provider::{LibraryThread, Provider};
    ///
    /// /// The library's thread that tells the program of events, started at its first use.
    /// fn teller(e: &Provider<'_>) -> LibraryThread {
    ///     e.state(|t: &mut Option<LibraryThread>| t.clone()).unwrap_or_else(|| {
    ///         let thread = e.spawn("toy-events", |e| println!("{} has an event", e.file()));
    ///         e.state(|t: &mut Option<LibraryThread>| *t = Some(thread.clone()));
    ///         thread
    ///     })
    /// }
    /// ```
    #[must_use = "only its handle wakes it"]
    pub fn spawn(&self, name: &str, step: impl FnMut(&Provider<'_>) + Send + 'static) -> LibraryThread {
        outside("e.spawn");
        LibraryThread::start(self.world, &self.world.threads, self.file, name, Box::new(step))
    }
    /// Runs `f`, which calls a callback the program gave to the entry `C`, and returns its
    /// answer: what the callback does is the program's own, told, counted and faulted as such.
    ///
    /// # Panics
    ///
    /// Inside a closure given to `state`, `random` or `card`: the callback may call the library.
    pub fn call_program<C: Call, R>(&self, f: impl FnOnce() -> R) -> R {
        outside("e.call_program");
        Cards::outside("e.call_program");
        run::within(C::ENTRY, || frames::program(self.world, C::ENTRY, f))
    }
    /// Whether this world is the child of a fork.
    #[must_use]
    pub fn is_forked_child(&self) -> bool {
        self.world.process.library.is_forked_child()
    }
    fn rows(&self) -> &'static super::rows::LibraryRows {
        match self.world.process.libraries.simulated(self.file) {
            Some(s) => s.rows,
            None => panic!("`{}` has no rows in this world", self.file),
        }
    }
}

impl crate::SimWorld {
    /// The world's device memory, as a test maps and reads it (named `the test` in reports).
    #[must_use]
    pub fn memories(&self) -> DeviceMemories<'_> {
        DeviceMemories::new("the test", &self.inner_ref().os)
    }
    /// The world's cards whose engine is an `E`, each with its name.
    #[must_use]
    pub fn cards<E: Engine>(&self) -> Vec<(String, Card<E>)> {
        let process = self.process();
        process.machine.cards.of(process)
    }
    /// Runs `f` on one card's engine, as a test that reads what the card received does.
    ///
    /// # Panics
    ///
    /// As [`Provider::card`].
    pub fn on_card<E: Engine, R>(&self, card: Card<E>, f: impl FnOnce(&mut E, &mut Outbox<'_, E>) -> R) -> R {
        let process = self.process();
        process.machine.cards.on(process, card, f)
    }
    /// The handle of a library file this world simulates, as the file's own fakes see it: for
    /// a kit that reads or sets a simulated library's state from a test. `None` when this world
    /// does not simulate `file`.
    #[must_use]
    pub fn provider(&self, file: &str) -> Option<Provider<'_>> {
        let world = self.inner_ref();
        let s = world.process.libraries.simulated(file)?;
        Some(Provider::new(world, s.rows.file))
    }
}
