//! The surface a crate that simulates a C library builds on, as signatures: each item named
//! with its type, so a change of the surface stops this file compiling.

#![expect(dead_code, reason = "each item is a compile-time check, never called")]

use core::{ffi::c_int, num::NonZeroI32};
use std::ffi::CString;

use cleantest_contract::{
    SimEnv, SimFs, SimNetwork, SimOs, SimWorld,
    device::{Card, DeviceMemories, DeviceMemory, Engine, Outbox, ProcessId, Turn},
    provider::{
        Accepted, Answer, ByDefault, KeysError, LibraryThread, Provider, Providers, With, WorldClock, answer,
        conformance::{ByWord, Case, FILE, Fixture, NODE, calls, check},
    },
};
use ctquote::quote::{Open, Post};
use worldports::{Clock, LibraryCalls, NullErrno, RandomStream};

// block: struct Accepted { mapped_file } + Accepted::as_declared() + Accepted::mapped_from(file)
/// What `convention_with` is given: it makes the entry's convention from the handle.
type Makes = fn(&Provider<'_>) -> NullErrno;

const AS_DECLARED: fn() -> Accepted = Accepted::as_declared;
const MAPPED_FROM: fn(CString) -> Accepted = Accepted::mapped_from;

fn accepted(a: Accepted) -> Option<CString> {
    a.mapped_file
}

// block: struct KeysError + KeysError::new(key, why) + key() -> &str + why() -> &str + Display + Error
fn keys_error(e: &KeysError) -> (&str, &str, KeysError) {
    (e.key(), e.why(), KeysError::new("version", "it counts from 1"))
}

// block: macro library_fakes! (name, files, calls, cards, probes) + attribute fake (entry, refused, on, convention) + macro assert_fakes_conform!
// block: struct Providers (written by library_fakes!, read by the test world)
fn block() -> &'static Providers {
    &ctquote::sim::PROVIDERS
}

// block: struct Provider<'w> + SimWorld::provider(file) -> Option<Provider<'_>> + file() -> &str + library(file) -> Option<Provider<'w>> + load(file) -> bool + is_forked_child() -> bool
fn handle<'w>(w: &'w SimWorld) -> Option<Provider<'w>> {
    w.provider("libctquote.so.1")
}

// block: Provider parts: clock() -> WorldClock + env() -> &'w SimEnv + fs() -> &'w SimFs + os() -> &'w SimOs + network() -> SimNetwork<'w>
fn provider<'a, 'w>(e: &'a Provider<'w>) -> (&'a str, Option<Provider<'w>>, WorldClock, &'w SimEnv, &'w SimFs, &'w SimOs, SimNetwork<'w>, [bool; 2]) {
    let flags = [e.load("libctquote.so.1"), e.is_forked_child()];
    (e.file(), e.library("libctquote.so.1"), e.clock(), e.env(), e.fs(), e.os(), e.network(), flags)
}

// block: Provider cards: cards::<E: Engine>() -> Vec<(String, Card<E>)>, card(Card<E>, FnOnce(&mut E, &mut Outbox<'_, E>) -> R) -> R + SimWorld::cards::<E>(), on_card(Card<E>, FnOnce(&mut E, &mut Outbox<'_, E>) -> R) -> R
fn cards<E: Engine>(e: &Provider<'_>, w: &SimWorld) -> usize {
    let held: Vec<(String, Card<E>)> = e.cards::<E>();
    let same: Vec<(String, Card<E>)> = w.cards::<E>();
    let seen = same.iter().map(|(_, c)| w.on_card(*c, |_: &mut E, out: &mut Outbox<'_, E>| usize::from(out.me() == *c))).sum::<usize>();
    held.iter().map(|(_, c)| e.card(*c, |_: &mut E, _: &mut Outbox<'_, E>| 1)).sum::<usize>() + seen
}
// block: Provider refusals: SimWorld::refuse_next(entry, reason)
fn refusals(w: &SimWorld, entry: &str, reason: &str) {
    w.refuse_next(entry, reason);
}
// block: Provider memory: memories() -> DeviceMemories<'w> + SimWorld::memories() -> DeviceMemories<'_>
fn memories<'w>(e: &Provider<'w>, w: &'w SimWorld) -> (DeviceMemories<'w>, DeviceMemories<'w>) {
    (e.memories(), w.memories())
}

// block: Provider threads: spawn(name, FnMut(&Provider<'_>)) -> LibraryThread + call_program::<C: Call, R>(FnOnce() -> R) -> R + struct LibraryThread (Clone) + wake() + stop()
fn threads(e: &Provider<'_>) -> LibraryThread {
    let thread: LibraryThread = e.spawn("quote-events", |e: &Provider<'_>| e.call_program::<Post, _>(|| ()));
    thread.clone().wake();
    thread.stop();
    thread
}

// block: Provider state: state(FnOnce(&mut T) -> R) -> R + keys::<K>() -> &'w K + random(name, FnOnce(&mut RandomStream) -> R) -> R + fail(why) + nothing_yet()
// block: Provider memory: export::<T>(symbol) -> *mut T + thread_local::<T>(symbol) -> *mut T
fn state(e: &Provider<'_>) -> (u32, u64, *mut c_int, *mut c_int) {
    #[derive(Clone, Default)]
    struct Count(u32);
    let n = e.state(|c: &mut Count| c.0);
    let drawn = e.random("jitter", RandomStream::next_u64);
    let () = e.nothing_yet();
    e.fail("a use the real library does not allow");
    (n, drawn, e.export::<c_int>("toy_version"), e.thread_local::<c_int>("toy_errno"))
}

fn keys<'w, K: Send + Sync + 'static>(e: &Provider<'w>) -> &'w K {
    e.keys::<K>()
}

// block: struct WorldClock (Clone, Clock)
fn clock(c: &WorldClock) -> impl Clock {
    c.clone()
}

// block: fn answer::<C>(handle) -> Answer<'_, C, ByDefault>
// block: struct ByDefault
fn by_default<'a>() -> Answer<'a, Post, ByDefault> {
    answer::<Post>(())
}

// block: struct Answer<'a, C, M = ByDefault> + refused(FnOnce()) + convention_with(make) -> Answer<'a, C, With<F>> + run(body) -> Returned + run_plain(body) -> Returned
// block: struct With<F>
fn with_a_convention<'a>() -> Answer<'a, Open, With<Makes>> {
    let make: Makes = |_| NullErrno;
    answer::<Open>(()).refused(|| {}).convention_with(make)
}

fn runs(a: Answer<'_, Post>, b: Answer<'_, Post>) -> (c_int, c_int) {
    (a.run(|_| Err(NonZeroI32::MIN)), b.run_plain(|_| 0))
}

// block: conformance: const FILE + const NODE + mod calls (open, create, word, walk, pair, crash, CALLS) + struct ByWord + unsafe ByWord::through(word)
const THROUGH: unsafe fn(extern "C" fn() -> *mut c_int) -> ByWord = ByWord::through;
const NAMES: (&str, &str, &LibraryCalls) = (FILE, NODE, &calls::CALLS);

// block: conformance: enum Case (Refused, ReportedFailed, ConventionCallsItsLibrary, BodyFails, CallsItself, CallsAnother, OwnClockRead, Panics, AfterTheEnd) + Case::ALL
fn rows() -> &'static [Case] {
    Case::ALL
}

// block: conformance: trait Fixture (PROVIDERS, OPEN, CREATE, WORD, WALK, PAIR, CRASH) + fn check::<F>(case)
fn checked<F: Fixture>(case: Case) -> &'static Providers {
    check::<F>(case);
    F::PROVIDERS
}

/// What an engine learns of the processes that use its card.
fn processes_of_a_card<E: Engine>(out: &mut Outbox<'_, E>, turn: &Turn<'_>) -> (Option<ProcessId>, usize) {
    let others = out.elsewhere(|_: &E| 1).into_iter().sum();
    let who = if let Turn::ProcessEnds(process) = turn { Some(*process) } else { out.caller() };
    (who, others)
}

const IS_SAME_BYTES: fn(&DeviceMemory, &DeviceMemory) -> bool = DeviceMemory::is_same_bytes;
