//! The time rule's record: every setting that decides where simulated time moves in a
//! scheduled run, with the version of the rule itself. A schedule's header holds it, and a
//! replay under another record is refused.

use core::{fmt, time::Duration};
use std::{format, string::String, vec::Vec};

use thiserror::Error;

/// The version of the rule that moves a scheduled world's time: raised whenever a move could
/// land on another instant with every setting equal.
pub const TIME_RULE_VERSION: u32 = 2;

/// The fraction of the wait so far that each step of the clock takes beside a thread that
/// reads the clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StepGrowth {
    /// Each step is half the wait so far.
    Half,
    /// A quarter of it.
    Quarter,
    /// An eighth of it.
    #[default]
    Eighth,
    /// A sixteenth of it.
    Sixteenth,
}

impl StepGrowth {
    /// The four values, as a scenario writes them.
    pub const NAMES: [&'static str; 4] = ["half", "quarter", "eighth", "sixteenth"];

    /// Returns the value a scenario's `step_growth:` names; `None` for any other word.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "half" => Some(Self::Half),
            "quarter" => Some(Self::Quarter),
            "eighth" => Some(Self::Eighth),
            "sixteenth" => Some(Self::Sixteenth),
            _ => None,
        }
    }
    /// Returns the word a scenario writes for this value.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Half => "half",
            Self::Quarter => "quarter",
            Self::Eighth => "eighth",
            Self::Sixteenth => "sixteenth",
        }
    }
    /// The power of two the wait so far is divided by.
    pub(crate) const fn shift(self) -> u32 {
        match self {
            Self::Half => 1,
            Self::Quarter => 2,
            Self::Eighth => 3,
            Self::Sixteenth => 4,
        }
    }
    const fn code(self) -> u8 {
        match self {
            Self::Half => 1,
            Self::Quarter => 2,
            Self::Eighth => 3,
            Self::Sixteenth => 4,
        }
    }
    const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Half),
            2 => Some(Self::Quarter),
            3 => Some(Self::Eighth),
            4 => Some(Self::Sixteenth),
            _ => None,
        }
    }
}

impl fmt::Display for StepGrowth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// What a read of the cycle counter answers in a scheduled world.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ticks {
    /// The world's elapsed time at the declared rate.
    #[default]
    Clock,
    /// This many ticks more for every scheduling point, with the time where it is.
    PerPoint(u64),
}

impl fmt::Display for Ticks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Clock => f.write_str("clock"),
            Self::PerPoint(n) => write!(f, "per_point: {n}"),
        }
    }
}

/// Every setting that decides where a scheduled world's time moves, as one run resolved them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeRule {
    /// The version of the rule: [`TIME_RULE_VERSION`] in a record this build makes.
    pub version: u32,
    /// `world.clock.step_growth`.
    pub step_growth: StepGrowth,
    /// `world.clock.first_step`: the first step, and the least any step is.
    pub first_step: Duration,
    /// `world.clock.idle_after`: spin points in a row before a thread counts as waiting.
    pub idle_after: u32,
    /// `world.clock.force_after`: spin points by every thread after which time moves whatever
    /// changed.
    pub force_after: u32,
    /// `world.clock.stuck_after`: spin points with nothing able to move time before a livelock
    /// is reported.
    pub stuck_after: u64,
    /// `world.clock.horizon`: the latest simulated time, counted from the clock's start.
    pub horizon: Duration,
    /// `world.threads.max_unyielding`: scheduling points since time last moved before the
    /// budget's report.
    pub max_unyielding: u64,
    /// `world.clock.ticks`.
    pub ticks: Ticks,
}

impl Default for TimeRule {
    fn default() -> Self {
        Self {
            version: TIME_RULE_VERSION,
            step_growth: StepGrowth::Eighth,
            first_step: Duration::from_micros(1),
            idle_after: 128,
            force_after: 10_000,
            stuck_after: 1_000_000,
            horizon: Duration::from_secs(3600),
            max_unyielding: 100_000_000,
            ticks: Ticks::Clock,
        }
    }
}

/// The least and the most `first_step` may be: the clock's tick, and a forced move.
pub(crate) const FIRST_STEP_RANGE: (Duration, Duration) = (Duration::from_nanos(1), Duration::from_millis(1));

/// A record's size in a schedule's header.
pub(crate) const RECORD_BYTES: usize = 4 + 1 + 8 + 4 + 4 + 8 + 8 + 8 + 1 + 8;

impl TimeRule {
    /// The record as a schedule's header holds it.
    pub(crate) fn to_bytes(self) -> [u8; RECORD_BYTES] {
        let mut out = [0_u8; RECORD_BYTES];
        let mut at = 0;
        let mut put = |bytes: &[u8]| {
            out[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        };
        put(&self.version.to_le_bytes());
        put(&[self.step_growth.code()]);
        put(&nanos(self.first_step).to_le_bytes());
        put(&self.idle_after.to_le_bytes());
        put(&self.force_after.to_le_bytes());
        put(&self.stuck_after.to_le_bytes());
        put(&nanos(self.horizon).to_le_bytes());
        put(&self.max_unyielding.to_le_bytes());
        let (kind, n) = match self.ticks {
            Ticks::Clock => (0, 0),
            Ticks::PerPoint(n) => (1, n),
        };
        put(&[kind]);
        put(&n.to_le_bytes());
        out
    }
    /// Reads a record a header holds; `None` when a field names no value.
    pub(crate) fn from_bytes(bytes: &[u8; RECORD_BYTES]) -> Option<Self> {
        let mut at = 0;
        let mut take = |n: usize| {
            let part = &bytes[at..at + n];
            at += n;
            part
        };
        let u32_of = |b: &[u8]| b.try_into().map(u32::from_le_bytes).ok();
        let u64_of = |b: &[u8]| b.try_into().map(u64::from_le_bytes).ok();
        let version = u32_of(take(4))?;
        let step_growth = StepGrowth::from_code(take(1)[0])?;
        let first_step = Duration::from_nanos(u64_of(take(8))?);
        let idle_after = u32_of(take(4))?;
        let force_after = u32_of(take(4))?;
        let stuck_after = u64_of(take(8))?;
        let horizon = Duration::from_nanos(u64_of(take(8))?);
        let max_unyielding = u64_of(take(8))?;
        let kind = take(1)[0];
        let n = u64_of(take(8))?;
        let ticks = match kind {
            0 => Ticks::Clock,
            1 => Ticks::PerPoint(n),
            _ => return None,
        };
        Some(Self {
            version,
            step_growth,
            first_step,
            idle_after,
            force_after,
            stuck_after,
            horizon,
            max_unyielding,
            ticks,
        })
    }
    /// The settings in which `self` (a recording's) and `requested` differ, each as
    /// `(key, recorded, requested)`; the version is not among them.
    pub(crate) fn differing(&self, requested: &Self) -> Vec<(&'static str, String, String)> {
        let mut out = Vec::new();
        let mut cmp = |key: &'static str, a: String, b: String| {
            if a != b {
                out.push((key, a, b));
            }
        };
        cmp("step_growth", self.step_growth.name().into(), requested.step_growth.name().into());
        cmp("first_step", format!("{:?}", self.first_step), format!("{:?}", requested.first_step));
        cmp("idle_after", format!("{}", self.idle_after), format!("{}", requested.idle_after));
        cmp("force_after", format!("{}", self.force_after), format!("{}", requested.force_after));
        cmp("stuck_after", format!("{}", self.stuck_after), format!("{}", requested.stuck_after));
        cmp("horizon", format!("{:?}", self.horizon), format!("{:?}", requested.horizon));
        cmp("max_unyielding", format!("{}", self.max_unyielding), format!("{}", requested.max_unyielding));
        cmp("ticks", format!("{}", self.ticks), format!("{}", requested.ticks));
        out
    }
}

impl fmt::Display for TimeRule {
    /// The record as a report's `clock:` line prints it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "rule {}, step_growth: {}, first_step: {:?}, idle_after: {}, force_after: {}, stuck_after: {}, horizon: {:?}, max_unyielding: {}, ticks: {}",
            self.version, self.step_growth, self.first_step, self.idle_after, self.force_after, self.stuck_after, self.horizon, self.max_unyielding, self.ticks
        )
    }
}

/// A duration in the clock's ticks, at most what a `u64` holds.
pub(crate) fn nanos(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

/// Why a recorded schedule was not replayed.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ReplayError {
    /// The schedule was recorded under another time rule: under this one it is another run's.
    #[error("{}", time_rule_text(.recorded, .requested))]
    TimeRuleDiffers {
        /// The record in the schedule's header.
        recorded: TimeRule,
        /// The record the replaying call resolved.
        requested: TimeRule,
    },
    /// The schedule was recorded over other machines: its choices would be of other threads.
    #[error("the schedule was recorded over the machines [{}], and this replay is over [{}]", .recorded.join(", "), .requested.join(", "))]
    MachinesDiffer {
        /// The names in the schedule's header.
        recorded: Vec<String>,
        /// The names the replaying call gave.
        requested: Vec<String>,
    },
    /// No call of the test took the replay: the document, the steps or the call's place changed
    /// since the recording.
    #[error("no call took the replay recorded at {recorded}: {}", .candidates.join("; "))]
    NotTaken {
        /// The recorded call: its place, its test and its document's digest.
        recorded: String,
        /// Each call that was skipped, with what differs between it and the recording.
        candidates: Vec<String>,
    },
}

/// [`ReplayError::TimeRuleDiffers`]'s text: every field that differs, and no other.
fn time_rule_text(recorded: &TimeRule, requested: &TimeRule) -> String {
    if recorded.version != requested.version {
        return format!(
            "the schedule was recorded under version {} of the time rule, and this build has version {}: replay it with the build that recorded it",
            recorded.version, requested.version
        );
    }
    let differing = recorded.differing(requested);
    let side = |recorded: bool| {
        let words = differing.iter().map(|(key, was, asked)| format!("`{key}: {}`", if recorded { was } else { asked }));
        words.collect::<Vec<_>>().join(", ")
    };
    format!(
        "the schedule was recorded with {}; this replay asks for {}. Set the recorded values to replay it.",
        side(true),
        side(false)
    )
}

#[cfg(test)]
mod tests {
    use core::time::Duration;

    use std::string::ToString as _;

    use super::{ReplayError, StepGrowth, TimeRule};

    #[test]
    fn a_record_reads_back_from_a_headers_bytes() {
        let rule = TimeRule {
            step_growth: StepGrowth::Quarter,
            first_step: Duration::from_nanos(100),
            ticks: super::Ticks::PerPoint(10),
            ..TimeRule::default()
        };
        assert_eq!(TimeRule::from_bytes(&rule.to_bytes()), Some(rule));
        let mut bytes = rule.to_bytes();
        bytes[4] = 9;
        assert_eq!(TimeRule::from_bytes(&bytes), None, "a growth that is none of the four");
    }

    #[test]
    fn a_difference_names_each_field_that_differs_and_no_other() {
        let recorded = TimeRule::default();
        let requested = TimeRule {
            step_growth: StepGrowth::Quarter,
            force_after: 20_000,
            ..recorded
        };
        let text = ReplayError::TimeRuleDiffers { recorded, requested }.to_string();
        assert_eq!(
            text,
            "the schedule was recorded with `step_growth: eighth`, `force_after: 10000`; this replay asks for `step_growth: quarter`, `force_after: 20000`. Set the recorded values to replay it."
        );
        let newer = TimeRule {
            version: recorded.version + 1,
            ..recorded
        };
        let text = ReplayError::TimeRuleDiffers { recorded, requested: newer }.to_string();
        assert!(text.starts_with("the schedule was recorded under version 2 of the time rule, and this build has version 3"), "{text}");
    }

    #[test]
    fn the_four_growths_are_the_words_a_scenario_writes() {
        for name in StepGrowth::NAMES {
            assert_eq!(StepGrowth::named(name).map(StepGrowth::name), Some(name));
        }
        assert_eq!(StepGrowth::named("double"), None);
    }
}
