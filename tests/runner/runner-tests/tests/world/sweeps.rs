//! The sweeps: the crash-point sweep kills a child running the victim at each of its
//! calls and runs the survivor on what is left; the fault sweep fails each site of a table with
//! each environmental errno of its call.

use std::{io, mem};

use cleantest::{
    Sink,
    prelude::*,
    sweep::{CrashPoint, crash_points, faults},
};
use thiserror::Error;
use worldports::{PageSize, prelude::*};

/// The book's two steps: stage the new quote beside the book, then rename it over the book.
mod book {
    use worldports::sites;

    sites! { book.stage: fs.write, book.publish: fs.rename }
    pub use self::sites::*;
}

/// Publishes the quote: staged, then renamed into place, so a reader sees the old book or the
/// new one, never a part.
fn publish(w: &SimWorld) -> io::Result<()> {
    w.at(book::STAGE).write("/book.tmp", "4800")?;
    w.at(book::PUBLISH).rename("/book.tmp", "/book")
}

#[verb]
fn save(w: SimWorld) -> bool {
    publish(&w).is_ok()
}

/// Writes the new quote over the book in two calls, a part and then the whole: a reader between
/// them finds a torn book.
mod torn {
    use worldports::sites;

    sites! { torn.part: fs.write, torn.whole: fs.write }
    pub use self::sites::*;
}

#[verb]
fn save_in_place(w: SimWorld) -> bool {
    w.at(torn::PART).write("/book", "48").is_ok() && w.at(torn::WHOLE).write("/book", "4800").is_ok()
}

/// The publish announced: a bare point after the rename, where the new book is in place.
mod announced {
    use worldports::sites;

    sites! { announced.published: point }
    pub use self::sites::*;
}

#[verb]
fn save_and_announce(w: SimWorld) -> bool {
    let saved = publish(&w).is_ok();
    w.at(announced::PUBLISHED).reach();
    saved
}

/// Saves the book, and keeps a region mapped past its world's end: the child's world finds a leak.
#[verb]
fn save_and_leak(w: SimWorld) -> bool {
    let kept = w.shm().create("kept", 4096, PageSize::Base);
    mem::forget(kept);
    publish(&w).is_ok()
}

/// A kill and what the survivor found: the book, and the staged copy beside it.
fn found(at: &CrashPoint, w: &SimWorld) -> String {
    let book = w.fs().read_to_string("/book").ok();
    let tmp = w.fs().read_to_string("/book.tmp").ok();
    format!("{} thread {} at {} #{} ({}): /book {book:?}, /book.tmp {tmp:?}", at.participant, at.thread, at.point, at.nth, at.call)
}

/// What a survivor found wrong with the book.
#[derive(Debug, Error)]
enum BookError {
    /// The book holds neither the old quote nor the new one.
    #[error("a torn book: {0}")]
    Torn(String),
    /// The book could not be read.
    #[error("no book: {0}")]
    Missing(#[from] io::Error),
}

/// A sweep's failure shows the error's message.
impl Report for BookError {
    fn report(&self, out: Sink<'_>) {
        out.str(&self.to_string());
    }
}

/// What a reader finds: the old book, the new one, or none, never a part.
fn read_book(w: &SimWorld) -> Result<(), BookError> {
    match w.fs().read_to_string("/book")? {
        b if b == "4700" || b == "4800" => Ok(()),
        b => Err(BookError::Torn(b)),
    }
}

/// The kill lands before the call it arrives at: killed at `book.stage` nothing is staged yet, and
/// killed at `book.publish` the new quote is staged and the old book still in place.
#[test]
#[cfg_attr(miri, ignore = "spawns a child process")]
fn the_crash_sweep_kills_the_victim_before_each_call_and_the_survivor_finds_exactly_what_it_left() {
    let s = Scenario::from_yaml("world: { fs: { files: { /book: \"4700\" } } }");
    let mut seen = Vec::new();
    let report = crash_points(s, save)
        .run(|w, at| {
            seen.push(found(at, w));
            read_book(w)
        })
        .expect("every crash point survived");
    assert_eq!(
        seen,
        [
            "victim thread 0 at book.stage #1 (book.stage (fs.write) /book.tmp): /book Some(\"4700\"), /book.tmp None",
            "victim thread 0 at book.publish #1 (book.publish (fs.rename) /book.tmp): /book Some(\"4700\"), /book.tmp Some(\"4800\")",
        ]
    );
    expect(&report.covered).is("2");
    expect(&report.runs).is("3");
    expect(&report.unreached.len()).is("0");
}

#[test]
#[cfg_attr(miri, ignore = "spawns a child process")]
fn a_victim_that_writes_over_the_book_in_two_calls_fails_the_sweep_at_the_kill_between_them() {
    let s = Scenario::from_yaml("world: { fs: { files: { /book: \"4700\" } } }");
    let failure = crash_points(s, save_in_place)
        .run(|w, _| read_book(w))
        .expect_err("a kill between the part and the whole leaves a torn book");
    expect(&failure.kind).is("run_failed");
    expect(&failure.run.as_str()).eq("torn.whole: { kill: true, of: victim, thread: 0, nth: 1, optional: true }");
    expect(&failure.what.as_str()).contains_substring("a torn book: 48");
}

#[test]
#[cfg_attr(miri, ignore = "spawns a child process")]
fn a_victim_whose_world_fails_its_end_checks_fails_the_sweep_at_the_recording() {
    let s = Scenario::from_yaml("world: { fs: { files: { /book: \"4700\" } } }");
    let failure = crash_points(s, save_and_leak).run(|w, _| read_book(w)).expect_err("the victim's world finds a leak");
    expect(&failure.kind).is("run_failed");
    expect(&failure.run.as_str()).eq("the recording run");
    expect(&failure.what.as_str()).contains_substring("region `kept` is still mapped when its world ends (a leak)");
}

#[test]
#[cfg_attr(miri, ignore = "spawns a child process")]
fn a_survivor_that_fails_after_a_kill_fails_the_sweep_with_the_run_to_reproduce() {
    let s = Scenario::from_yaml("world: { fs: { files: { /book: \"4700\" } } }");
    let failure = crash_points(s, save)
        .run(|w, _| match w.fs().read_to_string("/book") {
            Ok(b) if b == "4800" => Ok(()),
            _ => Err("the new quote is not published".to_owned()),
        })
        .expect_err("a kill before the rename leaves the old book");
    expect(&failure.kind).is("run_failed");
    expect(&failure.run.as_str()).contains_substring("kill: true, of: victim");
}

#[test]
#[cfg_attr(miri, ignore = "names a site")]
fn the_fault_sweep_fails_each_site_with_each_errno_of_its_call_once() {
    let s = Scenario::from_yaml("world: { fs: { files: { /book: \"4700\" } } }");
    let report = faults(s, book::TABLE).run(publish).expect("every faulted run ended clean");
    expect(&report.covered).gt(1);
    expect(&report.not_covered.len()).is("0");
}

#[test]
#[cfg_attr(miri, ignore = "names a site")]
fn a_fault_sweep_whose_body_reaches_no_site_covered_nothing() {
    let s = Scenario::from_yaml("world: { fs: { files: { /book: \"4700\" } } }");
    let failure = faults(s, book::TABLE).run(|w| w.fs().read_to_string("/book")).expect_err("no site reached");
    expect(&failure.kind).is("covered_nothing");
}

#[test]
#[cfg_attr(miri, ignore = "spawns a child process")]
fn a_survivor_that_panics_after_a_kill_fails_the_sweep_with_its_message() {
    let s = Scenario::from_yaml("world: { fs: { files: { /book: \"4700\" } } }");
    let failure = crash_points(s, save)
        .run(|_, at| -> io::Result<()> { panic!("the survivor gave up at {}", at.point) })
        .expect_err("the survivor panics");
    expect(&failure.kind).is("run_failed");
    expect(&failure.what.as_str()).contains_substring("panicked: the survivor gave up at book.stage");
}

/// A bare point is a crash point like a call: recorded from it, the sweep kills there, after the
/// rename, and the survivor finds the new book.
#[test]
#[cfg_attr(miri, ignore = "spawns a child process")]
fn the_crash_sweep_kills_at_a_bare_point_recorded_from_it() {
    let s = Scenario::from_yaml("world: { fs: { files: { /book: \"4700\" } } }");
    let mut seen = Vec::new();
    let report = crash_points(s, save_and_announce)
        .record_from(announced::PUBLISHED)
        .run(|w, at| {
            seen.push(found(at, w));
            read_book(w)
        })
        .expect("the kill at the point survived");
    assert_eq!(seen, ["victim thread 0 at announced.published #1 (announced.published): /book Some(\"4800\"), /book.tmp None"]);
    expect(&report.covered).is("1");
}
