//! What several machines are declared to be.

use core::{fmt, ops::RangeInclusive, time::Duration};
use std::{format, string::String, vec::Vec};

use worldports::WallTime;

use super::WallStep;
use crate::{
    WorldDecl, WorldError,
    error::refused,
    host_decl::LinkDecl,
    sched::{place::MachineId, schedule::Rng},
};

/// The most a clock may be off, in parts in a billion: a real one further off is broken.
const MOST_DRIFT: i32 = 1_000_000;

/// The machines of a run, and the links between them.
///
/// A sweep declares it anew for each run: [`each_seed`](super::each_seed) takes the function that does.
#[derive(Debug, Default)]
pub struct ClusterDecl {
    /// The machines, in their order.
    pub machines: Vec<MachineDecl>,
    /// Their links. An end is `<machine>.<port or card>`, or the machine's name alone when it has
    /// one end.
    pub links: Vec<LinkDecl>,
    /// The date when the run begins.
    pub at: WallTime,
    /// Whether two ends of one link may have one address: a switch sends to the one it heard from
    /// last.
    pub duplicate_identity: bool,
}

/// One machine.
#[derive(Debug, Default)]
pub struct MachineDecl {
    /// Its name, which no other machine of the run has: lower-case letters, digits, `_` and `-`.
    pub name: String,
    /// Its world: its files, its cards, its variables. Its `links:` are the cluster's to declare.
    pub world: WorldDecl,
    /// How its clock runs.
    pub clock: ClockDecl,
}

impl MachineDecl {
    /// Returns an empty machine of that name, with a perfect clock: one port, no file and no card.
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self { name: name.into(), ..Self::default() }
    }
}

/// How a machine's clock runs, and what its calendar time does.
#[derive(Clone, Debug, Default)]
pub struct ClockDecl {
    /// How far its rate is off.
    pub drift: Drift,
    /// How far its date is off when the run begins.
    pub offset: WallStep,
    /// Steps of its date, each at a time of its own clock since the run began.
    pub steps: Vec<(Duration, WallStep)>,
}

/// How far a clock's rate is off, in parts in a million (ppm): one value, or a range that a value is
/// drawn from once a run. A fast clock's is positive, and 1 ppm is 86 ms a day.
///
/// It is kept to a thousandth of one ppm, and may be 1000 ppm at most: a clock further off is broken.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Drift {
    /// The least it may be, in parts in a billion.
    least: i32,
    /// The most it may be, in parts in a billion.
    most: i32,
}

impl fmt::Debug for Drift {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ppm = |ppb: i32| f64::from(ppb) / PPB;
        match self.least == self.most {
            true => write!(f, "{}ppm", ppm(self.least)),
            false => write!(f, "[{}ppm, {}ppm]", ppm(self.least), ppm(self.most)),
        }
    }
}

/// How many parts in a billion one ppm is.
const PPB: f64 = 1000.0;

impl Drift {
    /// Returns a drift of `ppm` exactly.
    ///
    /// ```
    /// use cleantest_sim::several::Drift;
    ///
    /// assert_eq!(format!("{:?}", Drift::ppm(-12.5)), "-12.5ppm");
    /// ```
    #[must_use]
    pub fn ppm(ppm: f64) -> Self {
        Self::between(ppm..=ppm)
    }
    /// Returns a drift that each run draws from a range of ppm: `Drift::between(-100.0..=100.0)`.
    #[must_use]
    pub fn between(ppm: RangeInclusive<f64>) -> Self {
        #[expect(clippy::cast_possible_truncation, reason = "a float past an i32 becomes its largest, which is refused as too far off, as is no number")]
        let ppb = |ppm: f64| if ppm.is_nan() { i32::MAX } else { (ppm * PPB).round() as i32 };
        Self {
            least: ppb(*ppm.start()),
            most: ppb(*ppm.end()),
        }
    }
    pub(crate) fn draw(self, draws: &mut Rng) -> i32 {
        let wide = usize::try_from(i64::from(self.most) - i64::from(self.least)).unwrap_or(0);
        // The range is one that was checked, so a draw from it fits.
        self.least.saturating_add(i32::try_from(draws.below(wide + 1)).unwrap_or(0))
    }
}

impl ClusterDecl {
    /// Refuses what no machine can be, whatever its world declares.
    pub(super) fn check(&self) -> Result<(), WorldError> {
        if self.machines.is_empty() || self.machines.len() > MachineId::MOST {
            return Err(refused("machines", format!("a run has 1 to {} machines, and {} are declared", MachineId::MOST, self.machines.len())));
        }
        for (at, m) in self.machines.iter().enumerate() {
            let key = format!("machines.{}", m.name);
            let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-';
            if m.name.is_empty() || !m.name.chars().all(plain) {
                return Err(refused(key, format!("`{}` is no machine's name: lower-case letters, digits, `_` and `-`", m.name)));
            }
            if self.machines[..at].iter().any(|o| o.name == m.name) {
                return Err(refused(key, "another machine has that name"));
            }
            if !m.world.links.is_empty() {
                return Err(refused(
                    format!("{key}.links"),
                    "a machine among several declares no links: its ends are joined by the cluster's `links:`",
                ));
            }
            let drift = m.clock.drift;
            let allowed = -MOST_DRIFT..=MOST_DRIFT;
            if drift.least > drift.most || !allowed.contains(&drift.least) || !allowed.contains(&drift.most) {
                let why = format!("{drift:?}: a drift goes from the least to the most, and is within 1000 ppm either way, since a clock further off is broken");
                return Err(refused(format!("{key}.clock.drift"), why));
            }
        }
        Ok(())
    }
}
