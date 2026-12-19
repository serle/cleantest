//! `TestId`: the identity that names a test's worlds.

use core::fmt;
use std::{
    borrow::ToOwned,
    env, format,
    panic::Location,
    path::Path,
    string::{String, ToString as _},
    vec::Vec,
};

use crate::sched::schedule::digest;

/// A test's identity: its module path and name as nextest names it
/// (`world_desk::a_short_pool_starts_on_the_cpu`), extended by the scenario file under
/// `#[each_file]`, so it is unique per test body and case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestId {
    name: String,
    case: Option<String>,
    hash: u64,
}

impl TestId {
    /// Returns the identity of test `name`, for its `case` (a scenario file), in this test binary.
    #[must_use]
    pub(crate) fn new(name: &str, case: Option<&str>) -> Self {
        Self {
            name: name.to_owned(),
            case: case.map(str::to_owned),
            hash: hash(name, case),
        }
    }
    /// Returns the identity of a world made at `at`: the test's, where its name is known, or else
    /// the site's. Never a thread's, whose names collide.
    pub(crate) fn made_at(at: &Location<'_>) -> Self {
        let name = exact_test().unwrap_or_else(|| format!("{}:{}", at.file(), at.line()));
        Self::new(&name, None)
    }
    /// The test's module path and name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    /// The scenario file, when the test body runs once per file.
    #[must_use]
    pub fn case(&self) -> Option<&str> {
        self.case.as_deref()
    }
    /// The seed the test's draws start from: FNV-1a over the identity as it is shown.
    pub(crate) fn seed(&self) -> u64 {
        digest(self.to_string().as_bytes())
    }
    /// Returns a filesystem-safe form of the test's identity, the same on every run.
    ///
    /// In SQL, quote it: it holds `-`. It is up to 48 readable characters, then 16 hex digits of
    /// a 64-bit hash of the whole identity (the package, the test binary, the name and the case),
    /// never cut, so two tests differ in their slug even when their readable part is cut at the
    /// same place (`world_desk-a_short_pool_starts_on-3f9c0a1e77d2b845`).
    #[must_use]
    pub fn slug(&self) -> String {
        let mut s = String::new();
        let full = match &self.case {
            Some(c) => format!("{}::{c}", self.name),
            None => self.name.clone(),
        };
        for ch in full.chars() {
            let c = ch.to_ascii_lowercase();
            if c.is_ascii_alphanumeric() || c == '_' {
                s.push(c);
            } else if !s.ends_with('-') && !s.is_empty() {
                s.push('-');
            }
        }
        let mut s = s.trim_end_matches('-').to_owned();
        if s.len() > 48 {
            s.truncate(48);
            s = s.trim_end_matches('-').to_owned();
        }
        format!("{s}-{:016x}", self.hash)
    }
}

impl fmt::Display for TestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.case {
            Some(c) => write!(f, "{} [{c}]", self.name),
            None => f.write_str(&self.name),
        }
    }
}

/// FNV-1a over the package, the test binary's name (without cargo's build hash), the test's
/// name and its case: 64 bits, never cut. Two packages' tests of one name in one target differ.
/// The package is `CARGO_PKG_NAME`, which cargo and nextest set when they run a test binary; a
/// binary run directly has none, and then its whole name, cargo's build hash included (which
/// differs per package), stands in for it, so the two packages' slugs still differ.
fn hash(name: &str, case: Option<&str>) -> u64 {
    let binary = binary_stem();
    let package = env::var("CARGO_PKG_NAME").unwrap_or_else(|_| binary_name());
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in package
        .bytes()
        .chain([0])
        .chain(binary.bytes())
        .chain([0])
        .chain(name.bytes())
        .chain([0])
        .chain(case.unwrap_or_default().bytes())
    {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The test binary's whole file name (`world_desk-1a2b3c4d5e6f7a8b`); none under Miri.
fn binary_name() -> String {
    if cfg!(miri) {
        return String::new();
    }
    env::current_exe().ok().and_then(|e| e.file_name().map(|s| s.to_string_lossy().into_owned())).unwrap_or_default()
}

/// The test binary's name without cargo's hash (`world_desk`). Under Miri, whose isolation
/// refuses `readlink`, none: the slug is still unique by name and case.
fn binary_stem() -> String {
    if cfg!(miri) {
        return String::new();
    }
    let exe = env::current_exe().ok();
    let stem = exe.as_deref().and_then(Path::file_stem).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    stem.rsplit_once('-').map_or(stem.as_str(), |(b, _)| b).to_owned()
}

/// Returns the one test an `--exact` run names: how nextest runs each test (one per process), and
/// how a report's reproduce line does. Whatever thread asks, it names the test.
#[must_use]
#[doc(hidden)]
pub fn exact_test() -> Option<String> {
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
