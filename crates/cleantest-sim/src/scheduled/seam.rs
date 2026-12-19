//! The test world as a simulator of worldports' conformance suite: it runs a program in a
//! fresh world under a seed, replays a recorded schedule, and says how each run ended.

use core::time::Duration;
use std::{
    string::String,
    sync::{Arc, Mutex, PoisonError},
};

use worldports::conformance::{Program, RunEnd, Schedule, Simulator, StoppedThread};

use super::{RunEnded, RunReport, RunSettings, TimeRule, place_of, read_schedule};
use crate::{
    SimWorld,
    sched::{core::Recording, schedule::digest},
};

/// The watchdog's bounds for a run of the seam, in real time. A case's program passes its points
/// within microseconds, and the watchdog counts no time a thread waits for a processor, so the
/// first is short: some cases sit it out several times. The second counts the wall.
const STALL: Duration = Duration::from_millis(300);
const STILL: Duration = Duration::from_secs(3);

/// The test world, as a simulator: each run is one scheduled run in a world of its own.
///
/// ```
/// use cleantest_sim::scheduled::SimSeam;
/// use worldports::conformance::{Program, RunEnd, Simulator};
///
/// fn quote(_world: cleantest_sim::SimWorld, input: &str) -> Result<String, worldports::conformance::Breach> {
///     Ok(format!("{input} 4500"))
/// }
///
/// let sim = SimSeam::new();
/// let end = sim.run(7, Program::new(quote), "SPX");
/// assert!(matches!(&end, RunEnd::Finished { output, .. } if output == "SPX 4500"));
/// assert_eq!(sim.replay(end.schedule(), Program::new(quote), "SPX"), end);
/// ```
#[derive(Clone, Debug, Default)]
pub struct SimSeam {
    rule: TimeRule,
}

impl SimSeam {
    /// Returns the simulator under the default time rule.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    /// Returns the simulator under `rule`.
    #[must_use]
    pub const fn with_rule(rule: TimeRule) -> Self {
        Self { rule }
    }

    fn settings(&self, seed: u64) -> RunSettings {
        let mut settings = RunSettings::seeded(seed);
        settings.rule = self.rule;
        // One place for every run of the seam: a schedule is matched by its program and input.
        settings.place = String::from("conformance");
        // Each run is bounded by the case itself (`report_within`, and 5 s more): a run that
        // stalls or stands still is reported well inside it.
        settings.stall_after = STALL;
        settings.still_after = STILL;
        settings
    }
    /// Runs `program` as the steps of one scheduled run, and returns the run's end.
    fn end(&self, seed: u64, replay: Option<Recording>, program: Program<SimWorld>, input: &str) -> RunEnd {
        let said = Arc::new(Mutex::new(None));
        let (theirs, text) = (Arc::clone(&said), String::from(input));
        let place = place_of(program.as_fn() as usize);
        let ran: RunReport = SimWorld::new().scheduled(&self.settings(seed), replay, place, input.as_bytes(), move |w| {
            let answered = program.call(w, &text).map_err(|breach| std::string::ToString::to_string(&breach));
            *theirs.lock().unwrap_or_else(PoisonError::into_inner) = Some(answered);
        });
        let schedule = Schedule::new(ran.schedule);
        let answered = said.lock().unwrap_or_else(PoisonError::into_inner).take();
        match (ran.end, answered) {
            (RunEnded::Finished, Some(Ok(output))) => RunEnd::Finished { seed, schedule, output },
            (RunEnded::Finished, Some(Err(message))) => RunEnd::Failed { seed, schedule, message },
            (RunEnded::Panicked(payload), _) => RunEnd::Panicked { seed, schedule, payload },
            (RunEnded::Stopped { threads, .. }, _) => RunEnd::Stopped {
                seed,
                schedule,
                threads: threads.into_iter().map(|(name, call)| StoppedThread::new(name, call)).collect(),
                unreplayable: false,
            },
            (RunEnded::Finished, None) => unreachable!("a run that finished ran its steps to their end"),
        }
    }
}

impl Simulator for SimSeam {
    type World = SimWorld;

    fn run(&self, seed: u64, program: Program<SimWorld>, input: &str) -> RunEnd {
        assert!(
            input.len() <= self.longest_input(),
            "the input is {} bytes, longer than the {} a run carries",
            input.len(),
            self.longest_input()
        );
        self.end(seed, None, program, input)
    }

    fn replay(&self, schedule: &Schedule, program: Program<SimWorld>, input: &str) -> RunEnd {
        let bytes = schedule.as_bytes();
        let (header, recording) = read_schedule(bytes).unwrap_or_else(|e| panic!("replay: {e}"));
        assert!(header.place == "conformance", "replay: the schedule was recorded at `{}`, not by this simulator", header.place);
        assert!(header.program == place_of(program.as_fn() as usize), "replay: the program is not the recorded run's");
        assert!(
            header.input_len == input.len() as u64 && header.input_digest == digest(input.as_bytes()),
            "replay: the input is not the recorded run's"
        );
        let differing = header.rule.differing(&self.rule);
        assert!(differing.is_empty(), "replay: the schedule was recorded under another time rule: {}", header.rule);
        self.end(header.seed, Some(recording), program, input)
    }

    /// Covers a run that computes to its end, not only one that stalls: a million points of a
    /// livelock take some 6 s in a debug build, and more on a machine with other work.
    fn report_within(&self) -> Duration {
        Duration::from_secs(30)
    }

    fn simulated_time_within(&self) -> Duration {
        self.rule.horizon
    }
}
