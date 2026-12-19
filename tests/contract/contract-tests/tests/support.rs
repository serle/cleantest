//! What the world's modules share: a few checks in the fluent shape the runner's tests read, built
//! on `assert!` because the contract tier tests below the runner, a world built from its
//! declaration as a scenario's load builds it, and what a dual case (one generic check, run as a
//! test on `Host` and a test on `SimWorld`) reads its answers with.

use core::fmt::Debug;
use std::{
    env, fs, io,
    os::fd::AsFd,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    process, thread,
};

use cleantest_contract::{
    __private::{RunnerWorld, WorldDecl, test_id},
    SimClock, SimWorld, WorldError,
    scheduled::{REPLAY_VAR, SEED_VAR, Sweep},
};
use thiserror::Error;
use worldports::{Fs, Net, Os, Timestamp, World};

/// Why a test's `world:` block did not build a world.
#[derive(Debug, Error)]
pub enum BuildError {
    /// The text is not a `world:` block.
    #[error("not a world block: {0}")]
    Yaml(#[from] serde_yaml_ng::Error),
    /// The world refused the declaration.
    #[error(transparent)]
    World(#[from] WorldError),
}

/// Builds the world a `world:` block declares, as a scenario's load builds it, for the test
/// named `name`.
///
/// # Errors
///
/// [`BuildError::Yaml`] when `yaml` is not a `world:` block; [`BuildError::World`] when the
/// world refuses it.
pub fn world_from(yaml: &str, name: &str) -> Result<SimWorld, BuildError> {
    world_on(SimClock::at_zero(), yaml, name)
}

/// As [`world_from`], on `clock`.
///
/// # Errors
///
/// Those of [`world_from`].
pub fn world_on(clock: SimClock, yaml: &str, name: &str) -> Result<SimWorld, BuildError> {
    let decl: WorldDecl = serde_yaml_ng::from_str(yaml)?;
    decl.check()?;
    Ok(SimWorld::build(decl, clock, test_id(name, None))?)
}

/// Sweeps `body` over the seeds from 1 to `seeds`, eight at a time, each in a world of its own, on
/// threads that carry the test's name: a failure says it. What the runs share in the process
/// (a static, an address that is free again) `body` must not mind.
pub fn sweep_side_by_side(seeds: u64, body: fn(SimWorld)) {
    if [SEED_VAR, REPLAY_VAR].iter().any(|asked| env::var_os(asked).is_some()) {
        // One run is asked for, which the sweep finds.
        SimWorld::sweep(&Sweep::seeds(seeds), SimWorld::new, body);
        return;
    }
    let test = thread::current().name().unwrap_or_default().to_owned();
    let part = |from: u64| {
        for seed in (from..=seeds).step_by(8) {
            let mut one = Sweep::seeds(seeds);
            one.seed = Some(seed);
            SimWorld::sweep(&one, SimWorld::new, body);
        }
    };
    thread::scope(|all| {
        for from in 1..=8 {
            thread::Builder::new().name(test.clone()).spawn_scoped(all, move || part(from)).expect("a thread");
        }
    });
}

/// A value under check.
pub struct Expect<'a, T: ?Sized>(&'a T);

/// Checks `v`.
pub fn expect<T: ?Sized>(v: &T) -> Expect<'_, T> {
    Expect(v)
}

impl<T: ?Sized + Debug> Expect<'_, T> {
    /// It equals `want`.
    #[track_caller]
    pub fn eq<U: Debug>(self, want: U)
    where
        T: PartialEq<U>,
    {
        assert!(*self.0 == want, "expected {want:?}, got {:?}", self.0);
    }
    /// It is more than `than`.
    #[track_caller]
    pub fn gt<U: Debug>(self, than: U)
    where
        T: PartialOrd<U>,
    {
        assert!(*self.0 > than, "expected more than {than:?}, got {:?}", self.0);
    }
}

impl<T: Debug, E: Debug> Expect<'_, Result<T, E>> {
    /// It is `Ok`, holding `want`.
    #[track_caller]
    pub fn ok<U: Debug>(self, want: U)
    where
        T: PartialEq<U>,
    {
        assert!(self.0.as_ref().is_ok_and(|v| *v == want), "expected Ok({want:?}), got {:?}", self.0);
    }
    /// It is `Err`, holding `want`.
    #[track_caller]
    pub fn err<U: Debug>(self, want: U)
    where
        E: PartialEq<U>,
    {
        assert!(self.0.as_ref().is_err_and(|e| *e == want), "expected Err({want:?}), got {:?}", self.0);
    }
}

impl<T: AsRef<str> + ?Sized> Expect<'_, T> {
    /// Its text holds `part`.
    #[track_caller]
    pub fn contains_substring(self, part: &str) {
        let text = self.0.as_ref();
        assert!(text.contains(part), "expected a string containing {part:?}, got {text:?}");
    }
}

/// What a closure's panic said.
pub fn caught(f: impl FnOnce()) -> String {
    let e = catch_unwind(AssertUnwindSafe(f)).expect_err("a refusal");
    e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| (*s).to_owned())).unwrap_or_default()
}

/// Returns an answer as a dual case states it: `ok`, or the errno's number, which both worlds
/// must give alike.
pub fn shape<T>(r: &io::Result<T>) -> String {
    match r {
        Ok(_) => "ok".to_owned(),
        Err(e) => format!("errno {}", e.raw_os_error().unwrap_or(-1)),
    }
}

/// Checks a dual case's answers on `Host`: each line is `want`'s, except a line `either` names,
/// which may also be one of its alternatives. Those are the answers this machine's configuration
/// decides (memory pressure on a huge page's allocation), which a test world's model fixes.
#[track_caller]
pub fn expect_host_answers(got: &[String], want: &[&str], either: &[(&str, &[&str])]) {
    let fits = |(g, w): (&String, &&str)| g == w || either.iter().any(|(line, alts)| line == w && alts.contains(&g.as_str()));
    assert!(got.len() == want.len() && got.iter().zip(want).all(fits), "expected {want:?} (or for {either:?}), got {got:?}");
}

/// A directory under the system's temporary directory, removed when the guard drops, so a case
/// that panics midway leaves nothing behind.
pub struct ScratchDir(PathBuf);

impl ScratchDir {
    /// Names `<temp>/<name>-<pid>`, cleared of anything an earlier run left.
    pub fn new(name: &str) -> Self {
        let p = env::temp_dir().join(format!("{name}-{}", process::id()));
        let _ = fs::remove_dir_all(&p);
        Self(p)
    }
    /// Returns its path.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A world whose descriptors are real ones, as the production world's and the test world's are:
/// what a dual case reads through `as_fd` to compare the two.
pub trait RealDescriptors: World<Os: Os<Fd: AsFd>, Net: Net<UnixSeqpacket: AsFd>, Fs: Fs<File: AsFd>> {}
impl<W: World<Os: Os<Fd: AsFd>, Net: Net<UnixSeqpacket: AsFd>, Fs: Fs<File: AsFd>>> RealDescriptors for W {}

/// The deadline no wait reaches: a call that waits until it is answered.
pub const NEVER: Timestamp = Timestamp::MAX;
