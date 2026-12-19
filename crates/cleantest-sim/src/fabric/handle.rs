//! `w.links()`: the test's handle on its machine's links, to cut them, to pull a cable out and to
//! count what went over them.

use core::fmt;
use std::{string::String, sync::Arc};

use super::Fabric;
use crate::{SimWorld, sched::run};

/// A name that is no end of a link.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("`{name}` is no port of the world, and no card that speaks on a link; its ends are: {ends}")]
pub struct NoSuchEnd {
    /// The name asked for.
    pub name: String,
    /// The ends there are.
    pub ends: String,
}

/// Two ends with no way between them to cut or to heal.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NoSuchWay {
    /// One of the names is no end.
    #[error(transparent)]
    End(#[from] NoSuchEnd),
    /// Both are ends, and no link joins them.
    #[error("no link leads from `{from}` to `{to}`, so there is nothing to cut or to heal")]
    NotJoined {
        /// The end it was to lead from.
        from: String,
        /// The end it was to lead to.
        to: String,
    },
}

/// What an end sent and was given.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Traffic {
    /// The parcels it sent.
    pub sent: u64,
    /// Those of them that were lost, whatever lost them: one a switch sends to several ends is
    /// counted for each that missed it.
    pub lost: u64,
    /// Those of them over the link's MTU, which are among the lost.
    pub refused: u64,
    /// The parcels that arrived here.
    pub arrived: u64,
    /// Those of them that neither a card nor the kernel took.
    pub unclaimed: u64,
}

/// The test's handle on its machine's links. An end is named as it is declared: a port, or a card
/// that has no named port.
///
/// ```
/// use cleantest_sim::SimWorld;
///
/// let w = SimWorld::new();
/// let why = w.links().cut("eth0", "eth1").expect_err("the world has no card");
/// assert!(why.to_string().starts_with("`eth0` is no port of the world"));
/// ```
pub struct SimLinks<'w> {
    fabric: &'w Arc<Fabric>,
}

impl fmt::Debug for SimLinks<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SimLinks(..)")
    }
}

impl SimWorld {
    /// Returns the machine's links: `w.links().cut("eth0", "eth1")`.
    #[must_use]
    pub fn links(&self) -> SimLinks<'_> {
        SimLinks::of(self.process().machine.network.links().fabric())
    }
}

impl<'w> SimLinks<'w> {
    pub(crate) const fn of(fabric: &'w Arc<Fabric>) -> Self {
        Self { fabric }
    }
}

impl SimLinks<'_> {
    /// Cuts the way between two ends, both ways: what is on it is lost, and so is what is sent
    /// from here on. Neither end is told; its carrier stays.
    ///
    /// # Errors
    ///
    /// [`NoSuchWay`] for a name that is no end's, and for two ends no one link joins.
    pub fn cut(&self, one: &str, other: &str) -> Result<(), NoSuchWay> {
        self.cut_one_way(one, other)?;
        self.cut_one_way(other, one)
    }

    /// Cuts the way from `from` to `to` alone: `to` is still heard.
    ///
    /// # Errors
    ///
    /// [`NoSuchWay`] for a name that is no end's, and for two ends no one link joins.
    pub fn cut_one_way(&self, from: &str, to: &str) -> Result<(), NoSuchWay> {
        self.set_cut(from, to, true)
    }

    /// Ends the cuts between two ends, both ways. What was lost stays lost.
    ///
    /// # Errors
    ///
    /// [`NoSuchWay`] for a name that is no end's, and for two ends no one link joins.
    pub fn heal(&self, one: &str, other: &str) -> Result<(), NoSuchWay> {
        self.set_cut(one, other, false)?;
        self.set_cut(other, one, false)
    }

    /// Pulls the cable out of `end`, or plugs it in: its cards lose their carrier or find it, and
    /// so do those at the other end of a cable. What is on the way when it is pulled is lost.
    ///
    /// # Errors
    ///
    /// [`NoSuchEnd`] for a name that is none.
    pub fn set_carrier(&self, end: &str, up: bool) -> Result<(), NoSuchEnd> {
        let at = self.end(end)?;
        self.fabric.plug(at, up);
        Ok(())
    }

    /// Returns what `end` sent and was given so far.
    ///
    /// # Errors
    ///
    /// [`NoSuchEnd`] for a name that is none.
    pub fn traffic(&self, end: &str) -> Result<Traffic, NoSuchEnd> {
        let at = self.end(end)?;
        Ok(self.fabric.lock().ends[at].traffic)
    }

    fn end(&self, name: &str) -> Result<usize, NoSuchEnd> {
        let s = self.fabric.lock();
        s.named(name).ok_or_else(|| NoSuchEnd { name: name.into(), ends: s.names() })
    }

    fn set_cut(&self, from: &str, to: &str, on: bool) -> Result<(), NoSuchWay> {
        let (at, far) = (self.end(from)?, self.end(to)?);
        let now = run::with_core(|core, _| core.now()).unwrap_or(0);
        if self.fabric.lock().set_cut((at, far), on.then_some(now)) {
            return Ok(());
        }
        Err(NoSuchWay::NotJoined { from: from.into(), to: to.into() })
    }
}
