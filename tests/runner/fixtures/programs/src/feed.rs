//! An SPX quote feed whose host and strikes come through its world: a typestate generic over
//! its world, `Feed<S, W: World = Host>`.
use core::marker::PhantomData;
use std::path::PathBuf;

use cleantest_contract::{Detail, Report, invariants, sut, verb};
use serde::Deserialize;
use thiserror::Error;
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
#[derive(Clone, Debug, PartialEq, Eq, Error, Report)]
#[non_exhaustive]
pub enum NotOpened {
    /// `FEED_HOST` is not set.
    #[error("`FEED_HOST` is not set")]
    NoHost,
    /// The strikes file could not be read: its errno.
    #[error("the strikes file could not be read (errno {errno})")]
    Unreadable {
        /// The OS error number.
        errno: i32,
    },
    /// The strikes file is not UTF-8 text.
    #[error("the strikes file is not UTF-8 text")]
    NotText,
    /// A line of the strikes file is not a strike.
    #[error("line {line} of the strikes file is not a strike")]
    BadStrike {
        /// The line's number, counted from 1.
        line: usize,
    },
}

/// A strike outside the allowed list.
#[derive(Clone, Debug, PartialEq, Eq, Error, Report)]
#[error("strike {strike} is not on the allowed list")]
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
    /// Creates an idle feed on the real machine.
    #[must_use]
    pub fn new(cfg: FeedConfig) -> Self {
        Self::in_world(Host, cfg)
    }
}

#[sut(state)]
impl<W: World> Feed<Idle, W> {
    /// Creates an idle feed in world `w`.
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
    ///
    /// [`NotOpened::NoHost`] when `FEED_HOST` is unset; [`NotOpened::Unreadable`] or
    /// [`NotOpened::NotText`] when the strikes file cannot be read; [`NotOpened::BadStrike`] for a
    /// line that is not a strike. The feed comes back idle with each.
    #[verb]
    pub fn open(self) -> Result<Feed<Open, W>, (Self, NotOpened)> {
        let Some(host) = self.w.env().var("FEED_HOST") else {
            return Err((self, NotOpened::NoHost));
        };
        let text = match self.w.fs().read_to_string(&self.cfg.strikes) {
            Ok(t) => t,
            Err(e) => {
                let refused = match e.raw_os_error() {
                    Some(errno) => NotOpened::Unreadable { errno },
                    None => NotOpened::NotText,
                };
                return Err((self, refused));
            }
        };
        let mut allowed = vec![];
        for (n, line) in text.lines().enumerate().map(|(n, l)| (n + 1, l.trim())).filter(|(_, l)| !l.is_empty()) {
            match line.parse() {
                Ok(strike) => allowed.push(strike),
                Err(_) => return Err((self, NotOpened::BadStrike { line: n })),
            }
        }
        Ok(Feed {
            w: self.w,
            cfg: self.cfg,
            host: Some(host),
            allowed,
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
    ///
    /// [`NotAllowed`] for a strike outside the list.
    #[verb]
    pub fn watch(&mut self, strike: u32) -> Result<(), NotAllowed> {
        if !self.allowed.contains(&strike) {
            return Err(NotAllowed { strike });
        }
        self.watching.push(strike);
        Ok(())
    }
    /// Disconnects and forgets what it watched.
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
fn watches_only_allowed<S, W: World>(f: &Feed<S, W>, why: Detail<'_>) -> bool {
    match f.watching.iter().find(|s| !f.allowed.contains(s)) {
        Some(s) => {
            why.write_fmt(format_args!("watching {s}, not allowed"));
            false
        }
        None => true,
    }
}
invariants!(impl<S, W: World> Feed<S, W>: watches_only_allowed);
