//! `world:` as a scenario declares it, type-checked at load, and the later keys and variables
//! refused.

use std::{env, string::String, vec::Vec};

use serde::{Deserialize, de::IgnoredAny};

use super::{
    WorldError,
    device::armed,
    env::EnvDecl,
    fs::FsDecl,
    host_decl::{HostDecl, LinkDecl, Side, wiring},
    network::NetTiming,
    points::{Faults, FaultsDecl},
    provider::{Libraries, LibrariesDecl},
    sched::run,
    scheduled::makes_a_run,
};

/// The keys a world reads under `world:`.
#[doc(hidden)]
pub const KEYS: &[&str] = &["clock", "env", "faults", "fs", "host", "libraries", "links", "threads"];

/// `world:` as a scenario declares it: its parts' declarations, type-checked at load.
#[doc(hidden)]
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldDecl {
    /// Reads by the scenario, which owns the timeline.
    #[serde(default)]
    #[expect(dead_code, reason = "accepted here so the key is not unknown; the scenario reads it, because it owns the timeline")]
    clock: Option<IgnoredAny>,
    /// Read by a scheduled scenario's sweep: how many seeds, which one, what a cycle does.
    #[serde(default)]
    threads: Option<IgnoredAny>,
    #[serde(default)]
    pub(super) env: EnvDecl,
    #[serde(default)]
    pub(super) fs: FsDecl,
    #[serde(default)]
    pub(super) faults: FaultsDecl,
    #[serde(default)]
    pub(super) host: HostDecl,
    #[serde(default)]
    pub(super) libraries: LibrariesDecl,
    #[serde(default)]
    pub(super) links: Vec<LinkDecl>,
    /// The device memory's visibility rules default to what the machine measured (a family's
    /// conformance suite), not the adversarial setting.
    #[serde(skip)]
    pub(crate) measured: bool,
}

impl WorldDecl {
    /// Checks the declaration's own errors (a fault with no errno, a relative path) without
    /// building.
    ///
    /// # Errors
    ///
    /// Returns a [`WorldError`] when a part refuses a declaration, naming its key.
    pub fn check(&self) -> Result<(), WorldError> {
        self.fs.check()?;
        self.host.check()?;
        let cards = self.host.cards()?;
        let ports = self.host.ports(NetTiming::ADVERSARIAL)?;
        let side = Side {
            machine: "",
            cards: &cards,
            ports: &ports,
        };
        wiring("world.links", &self.links, &[side])?;
        armed(&cards, &self.faults)?;
        Libraries::new(&self.libraries)?;
        let in_one = self.threads.is_some() || run::simulated() || makes_a_run();
        Faults::new(&self.faults, &cards, in_one).map(drop)
    }
    /// The first software device a `backend: software` library needs that this host lacks,
    /// with why: a scenario declaring it skips with kind `requires`.
    #[must_use]
    pub fn missing_software(&self) -> Option<(&'static str, String)> {
        self.libraries.missing_software()
    }
}

/// The environment variables cleantest keeps and does not read: set, each would be ignored, so every world refuses to be built while one is set.
#[doc(hidden)]
pub const LATER_ENV: &[&str] = &["CLEANTEST_UPDATE", "CLEANTEST_WORLD", "CLEANTEST_KEEP"];

/// The keys cleantest keeps and does not read inside a part the world builds, as (path under
/// `world.`, what it does, what the world lacks): each is refused, never ignored.
#[doc(hidden)]
pub const LATER_WORLD_SUBKEYS: &[(&str, &str, &str)] = &[(
    "clock.poll_tick",
    "sets how far the clock may step past a fake device's idle poll loop",
    "device whose polling moves the clock",
)];

/// Returns the refusal of such a key inside a part (`clock.poll_tick`), if `path` is one.
#[doc(hidden)]
#[must_use]
pub fn later_world_subkey(path: &str) -> Option<WorldError> {
    let &(path, what, lacks) = LATER_WORLD_SUBKEYS.iter().find(|e| e.0 == path)?;
    Some(WorldError::LaterKey { path, what, lacks })
}

/// Returns the refusal of a variable of [`LATER_ENV`] that is set, if one is.
#[doc(hidden)]
#[must_use]
pub fn later_env() -> Option<WorldError> {
    LATER_ENV.iter().find(|v| env::var_os(v).is_some()).map(|&var| WorldError::LaterEnv { var })
}
