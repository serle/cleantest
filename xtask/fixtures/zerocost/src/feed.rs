//! An SPX quote feed whose host and strikes come through its world: a typestate generic over
//! its world, `Feed<S, W: World = Host>`.
use core::marker::PhantomData;
use std::path::PathBuf;

use cleantest_contract::{Report, invariants, sut, verb};
use serde::Deserialize;
use worldports::{Env, Fs, World};
use worldports_host::Host;

/// Not connected.
#[derive(Debug)]
pub enum Idle {}
/// Connected, taking quotes.
#[derive(Debug)]
pub enum Open {}

/// Where the feed's strikes are: `sut:` in a scenario.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedConfig {
    /// The file listing the strikes the desk may watch, one per line.
    pub strikes: PathBuf,
}

/// Why a feed would not open.
#[derive(Clone, Debug, PartialEq, Eq, Report)]
pub enum NotOpened {
    /// `FEED_HOST` is not set.
    NoHost,
    /// The strikes file could not be read: its errno.
    Unreadable {
        /// The OS error number.
        errno: i32,
    },
}

/// A strike outside the allowed list.
#[derive(Clone, Debug, PartialEq, Eq, Report)]
pub struct NotAllowed {
    /// The strike.
    pub strike: u32,
}

/// A quote feed in state `S`, its outside reached through `W`.
#[sut(states = [Idle, Open])]
#[derive(Debug, Report)]
pub struct Feed<S, W: World = Host> {
    w: W,
    #[report(skip)]
    cfg: FeedConfig,
    host: Option<String>,
    allowed: Vec<u32>,
    watching: Vec<u32>,
    _s: PhantomData<fn() -> S>,
}

impl Feed<Idle> {
    /// A feed on the real machine.
    #[must_use]
    pub fn new(cfg: FeedConfig) -> Self {
        Self::in_world(Host, cfg)
    }
}

#[sut(state)]
impl<W: World> Feed<Idle, W> {
    /// A feed in world `w`.
    pub fn in_world(w: W, cfg: FeedConfig) -> Self {
        Self {
            w,
            cfg,
            host: None,
            allowed: vec![],
            watching: vec![],
            _s: PhantomData,
        }
    }
    /// Connects: the host from `FEED_HOST`, the allowed strikes from the file.
    ///
    /// # Errors
    /// The host is unset or the file unreadable; the feed comes back idle.
    #[verb]
    pub fn open(self) -> Result<Feed<Open, W>, (Self, NotOpened)> {
        let Some(host) = self.w.env().var("FEED_HOST") else {
            return Err((self, NotOpened::NoHost));
        };
        let text = match self.w.fs().read_to_string(&self.cfg.strikes) {
            Ok(t) => t,
            Err(e) => {
                let errno = e.raw_os_error().unwrap_or(0);
                return Err((self, NotOpened::Unreadable { errno }));
            }
        };
        Ok(Feed {
            w: self.w,
            cfg: self.cfg,
            host: Some(host),
            allowed: text.lines().filter_map(|l| l.trim().parse().ok()).collect(),
            watching: vec![],
            _s: PhantomData,
        })
    }
}

#[sut(state)]
impl<W: World> Feed<Open, W> {
    /// Watches `strike`.
    ///
    /// # Errors
    /// `NotAllowed` for a strike outside the list.
    #[verb]
    pub fn watch(&mut self, strike: u32) -> Result<(), NotAllowed> {
        if !self.allowed.contains(&strike) {
            return Err(NotAllowed { strike });
        }
        self.watching.push(strike);
        Ok(())
    }
    /// Disconnects; what it watched is forgotten.
    #[must_use]
    #[verb]
    pub fn close(self) -> Feed<Idle, W> {
        Feed {
            w: self.w,
            cfg: self.cfg,
            host: None,
            allowed: vec![],
            watching: vec![],
            _s: PhantomData,
        }
    }
}

/// Every strike watched is allowed.
fn watches_only_allowed<S, W: World>(f: &Feed<S, W>, why: cleantest_contract::Detail<'_>) -> bool {
    match f.watching.iter().find(|s| !f.allowed.contains(s)) {
        Some(s) => {
            why.write_fmt(format_args!("watching {s}, not allowed"));
            false
        }
        None => true,
    }
}
invariants!(impl<S, W: World> Feed<S, W>: watches_only_allowed);
