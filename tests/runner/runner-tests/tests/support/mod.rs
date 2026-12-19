//! What several modules share: the panic a run ends with, and where the build's files are.
use std::{
    any::Any,
    env,
    future::poll_fn,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    pin::pin,
    task::Poll,
};

use serde::Deserialize;
use worldports::{Threads, Timestamp, World};

pub mod hang;
pub mod planted;
pub mod quotes;

/// A SUT's configuration when `sut:` gives none: `in_world(w, NoConfig {})`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoConfig {}

/// A thread of world `W` that returns an `R`, to be joined.
pub type Worker<W, R> = <<W as World>::Threads as Threads>::JoinHandle<R>;

/// Starts an unnamed thread of `w`: in a test world the clock counts it, so an `advance` waits
/// for it to park on the clock or finish.
///
/// # Panics
///
/// When the world starts no thread.
pub fn start<W: World, R: Send + 'static>(w: &W, f: impl FnOnce() -> R + Send + 'static) -> Worker<W, R> {
    w.threads().spawn("", f).expect("the world starts a thread")
}

/// Joins a thread of `w`, however long it takes, and returns what it returned.
///
/// # Panics
///
/// With the thread's own panic, or when the join fails.
pub fn join<W: World, R: Send + 'static>(w: &W, mut worker: Worker<W, R>) -> R {
    match w.threads().join_by(&mut worker, Timestamp::MAX).expect("the thread is joined") {
        Some(Ok(v)) => v,
        Some(Err(p)) => std::panic::resume_unwind(p),
        None => unreachable!("a join with no deadline ends with the thread"),
    }
}

/// Returns the text a panic's payload carries (a `String` or a `&str`), or an empty string.
pub fn payload_text(p: &(dyn Any + Send)) -> String {
    p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_owned())).unwrap_or_default()
}

/// Returns what `f`'s panic said, or `None` when it returned. `f`'s value is dropped inside the
/// guarded frame, so a check that reports when dropped is caught too.
pub fn panic_text<R>(f: impl FnOnce() -> R) -> Option<String> {
    catch_unwind(AssertUnwindSafe(|| drop(f()))).err().map(|p| payload_text(&*p))
}

/// Returns what `f`'s panic said: the report a failing check or scenario raises.
///
/// # Panics
///
/// When `f` returns without panicking.
#[track_caller]
pub fn caught<R>(f: impl FnOnce() -> R) -> String {
    panic_text(f).expect("the run fails")
}

/// Returns what `f`'s panic said, or `<passed>` when it returned.
pub fn report<R>(f: impl FnOnce() -> R) -> String {
    panic_text(f).unwrap_or_else(|| String::from("<passed>"))
}

/// Returns what the future `f`'s panic said, or `<passed>` when it completed: [`report`] for a
/// run that is awaited.
pub async fn report_async<F: Future>(f: F) -> String {
    let mut f = pin!(f);
    poll_fn(|cx| match catch_unwind(AssertUnwindSafe(|| f.as_mut().poll(cx))) {
        Ok(Poll::Ready(_)) => Poll::Ready(String::from("<passed>")),
        Ok(Poll::Pending) => Poll::Pending,
        Err(p) => Poll::Ready(payload_text(&*p)),
    })
    .await
}

/// Returns the build's target directory, as the test world finds it: the directory above this
/// binary's profile (`<target>/debug/deps/runner-…`), with Miri's `<target>/miri/<triple>` read
/// as the target above it.
///
/// # Panics
///
/// When the test binary does not sit under a profile directory.
pub fn target_dir() -> PathBuf {
    let exe = env::current_exe().expect("invariant: a running test binary has a path");
    let profile = exe
        .ancestors()
        .find(|a| matches!(a.file_name().and_then(|n| n.to_str()), Some("debug" | "release")))
        .expect("invariant: cargo builds a test binary under its profile directory");
    let mut target = profile.parent().expect("invariant: a profile directory sits in the target directory").to_path_buf();
    if target.parent().and_then(Path::file_name).is_some_and(|n| n == "miri") {
        target = target
            .parent()
            .and_then(Path::parent)
            .expect("invariant: Miri's target sits two levels under the target directory")
            .to_path_buf();
    } else if target.file_name().is_some_and(|n| n == "miri") {
        target.pop();
    }
    target
}

/// Returns a path as a report shows it, on disk: from `target/` on it is under [`target_dir`].
pub fn shown_path(shown: &str) -> PathBuf {
    shown.strip_prefix("target/").map_or_else(|| PathBuf::from(shown), |rest| target_dir().join(rest))
}

/// Returns the load error `f` reports, whether it returns it or panics with it.
///
/// # Panics
///
/// When `f` accepts its input: it returns `None`.
#[track_caller]
pub fn load_error(f: impl FnOnce() -> Option<String>) -> String {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Some(m)) => m,
        Ok(None) => panic!("the input is accepted; a load error was expected"),
        Err(p) => payload_text(&*p),
    }
}
