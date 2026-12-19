//! Shared helpers: reading YAML strictly, the test's name and directory, reading a scenario file.

use core::any::type_name;
use std::{
    env, fs,
    panic::Location,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    thread,
};

use cleantest_contract::Scripted;
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_yaml_ng::{Value as Y, with::singleton_map_recursive};

use crate::error::Error;

/// Reads a YAML value as `T`, every enum at any depth from its one-key map (`add: 5000`,
/// `{ OutOfRange: { … } }`) or its bare name (`Full`).
pub(crate) fn de<T: DeserializeOwned>(y: Y) -> Result<T, serde_yaml_ng::Error> {
    singleton_map_recursive::deserialize(y)
}

/// [`de`] for a starting value or a named input: a key the type's `Deserialize` ignored (a
/// misspelt field of a type without `deny_unknown_fields`) is an error naming it, never a silent
/// pass. `at` is the YAML path of the value (`sut`, `types.filter`).
pub(crate) fn de_strict<T: DeserializeOwned>(y: Y, at: &str) -> Result<T, Error> {
    de_strict_as::<T>(y, at, type_name::<T>())
}

/// The start of a scenario's SUT, through its [`Scripted::from_sut`]:
/// built from `sut:` by the type's own `Deserialize` when it has one.
pub(crate) struct FromSut<S>(pub(crate) S);
impl<'de, S: Scripted> Deserialize<'de> for FromSut<S> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        S::from_sut(d).map(FromSut)
    }
}

/// `sut:` as the start of `S`, as [`de_strict`] reads a value.
pub(crate) fn sut_strict<S: Scripted>(y: Y, at: &str) -> Result<S, Error> {
    de_strict_as::<FromSut<S>>(y, at, type_name::<S>()).map(|f| f.0)
}

pub(super) fn de_strict_as<T: DeserializeOwned>(y: Y, at: &str, ty: &str) -> Result<T, Error> {
    let mut ignored = vec![];
    let mut note = |p: serde_ignored::Path<'_>| ignored.push(p.to_string());
    let d = serde_ignored::Deserializer::new(y, &mut note);
    let v: T = singleton_map_recursive::deserialize(d).map_err(|e: serde_yaml_ng::Error| e.to_string()).map_err(Error::Document)?;
    drop(note);
    match ignored.first() {
        None => Ok(v),
        Some(k) => {
            let ty = ty.split('<').next().unwrap_or(ty);
            let ty = ty.rsplit("::").next().unwrap_or(ty);
            Err(Error::Document(format!(
                "{at}.{k}: {ty} has no field `{}` (its `Deserialize` would ignore it)",
                k.rsplit('.').next().unwrap_or(k)
            )))
        }
    }
}

pub(crate) fn manifest_dir() -> PathBuf {
    env::var_os("CARGO_MANIFEST_DIR").map_or_else(|| PathBuf::from("."), PathBuf::from)
}

/// The source of an inline scenario or check: the test file and line that wrote it.
#[track_caller]
pub(crate) fn inline() -> String {
    let at = Location::caller();
    format!("{}:{} (inline)", at.file(), at.line())
}

/// Who is asking for the running test's name.
pub(crate) enum TestName {
    /// The running test's name.
    Known(String),
    /// The name of a thread that is not the test's own (a spawned or scoped thread, a tokio
    /// worker) under libtest, where the test is not known.
    OffThread(String),
}

/// Returns the running test's name. Under nextest (one test per process) it is on the command
/// line, whatever thread asks; under libtest it is the test's thread's name, checked against the
/// binary's list of tests.
pub(crate) fn test_name() -> TestName {
    let thread = thread::current().name().unwrap_or("<unnamed>").to_owned();
    if let Some(n) = exact_arg() {
        return TestName::Known(n);
    }
    if thread != "main" && thread != "<unnamed>" && (cfg!(miri) || test_list().contains(&thread)) {
        return TestName::Known(thread);
    }
    TestName::OffThread(thread)
}

/// The one test an `--exact` run names: how nextest runs each test (one per process), and how a
/// report's reproduce line does. Whatever thread asks, it names the test.
pub(super) fn exact_arg() -> Option<String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if !args.iter().any(|a| a == "--exact") {
        return None;
    }
    let free: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    match free.as_slice() {
        [one] => Some((*one).clone()),
        _ => None,
    }
}

/// The binary's tests, by `--list` (read once, when a name must be checked).
pub(super) fn test_list() -> &'static [String] {
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    LIST.get_or_init(|| {
        let Ok(exe) = env::current_exe() else { return vec![] };
        let Ok(out) = Command::new(exe).args(["--list", "--format", "terse"]).output() else {
            return vec![];
        };
        String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.strip_suffix(": test")).map(str::to_owned).collect()
    })
}

/// The test's name for a ledger or a message: its name, or the thread it ran on.
pub(crate) fn test_or_thread() -> String {
    match test_name() {
        TestName::Known(n) | TestName::OffThread(n) => n,
    }
}

pub(crate) fn read(path: &Path) -> (String, String) {
    let full = manifest_dir().join(path);
    let text = fs::read_to_string(&full).unwrap_or_else(|e| panic!("{}: cannot read: {e}", path.display()));
    (path.display().to_string(), text)
}

/// The name of a world made at `at`: the test's name, or, off the test's thread under libtest
/// (where the test is not known), the call site (`file:line`), as `SimWorld::new()` names its
/// world: a world is never named by a thread, whose names collide.
pub(crate) fn test_or_site(at: &Location<'_>) -> String {
    match test_name() {
        TestName::Known(n) => n,
        TestName::OffThread(_) => format!("{}:{}", at.file(), at.line()),
    }
}

/// A type's name as a reader writes it: its last path segment, without generic arguments
/// (`Ring` for `programs::ring::Ring`, `Desk` for `Desk<SimWorld>`).
pub(crate) fn short_type<T: ?Sized>() -> &'static str {
    short_name(type_name::<T>())
}

/// Returns a type's name without its path or generics: `Book` for `programs::book::Book<u32>`.
pub(crate) fn short_name(full: &str) -> &str {
    let head = full.split('<').next().unwrap_or(full);
    head.rsplit("::").next().unwrap_or(head)
}
