//! How a case ended, and the report of a suite's run.

use core::fmt;

/// Why a case stopped before its last step: what a case's body answers with `?`.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Stop {
    /// The library or the device did something else than the case requires.
    #[error("{0}")]
    Failed(String),
    /// The device does not offer what the case is about.
    #[error("absent: {0}")]
    Absent(String),
    /// The world could not bring about the condition the case is about.
    #[error("owed: {0}")]
    Owed(String),
    /// The rig is not what it was declared to be, or a device of it went away.
    #[error("the rig: {0}")]
    Environment(String),
}

/// How a case ended.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CaseEnd {
    /// Every step was as required.
    Passed,
    /// It stopped.
    Stopped(Stop),
}

/// One case of a run.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CaseReport {
    /// The case's name.
    pub name: &'static str,
    /// How it ended.
    pub end: CaseEnd,
}

impl CaseReport {
    /// Whether the case is no reason to fail the run: it passed, or had nothing to judge.
    #[must_use]
    pub const fn is_accepted(&self) -> bool {
        matches!(self.end, CaseEnd::Passed | CaseEnd::Stopped(Stop::Absent(_) | Stop::Owed(_)))
    }
}

/// Every case of a suite's run, in the order they ran.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SuiteReport {
    cases: Vec<CaseReport>,
}

impl SuiteReport {
    /// Adds the case `name`, which answered `answer`.
    pub fn record(&mut self, name: &'static str, answer: Result<(), Stop>) {
        let end = match answer {
            Ok(()) => CaseEnd::Passed,
            Err(stop) => CaseEnd::Stopped(stop),
        };
        self.cases.push(CaseReport { name, end });
    }

    /// The cases, in the order they ran.
    #[must_use]
    pub fn cases(&self) -> &[CaseReport] {
        &self.cases
    }

    /// Checks that no case failed and that the rig was as declared.
    ///
    /// # Panics
    ///
    /// Where a case failed, the rig was not as declared, or nothing was judged (no case passed):
    /// with the whole report.
    #[track_caller]
    pub fn assert_passed(&self) {
        assert!(self.cases.iter().all(CaseReport::is_accepted), "the suite failed\n{self}");
        assert!(self.cases.iter().any(|case| case.end == CaseEnd::Passed), "the suite judged nothing\n{self}");
    }
}

impl fmt::Display for SuiteReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for CaseReport { name, end } in &self.cases {
            match end {
                CaseEnd::Passed => writeln!(f, "passed  {name}")?,
                CaseEnd::Stopped(Stop::Failed(why)) => writeln!(f, "FAILED  {name}: {why}")?,
                CaseEnd::Stopped(stop) => writeln!(f, "------  {name}: {stop}")?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(ends: &[Result<(), Stop>]) -> SuiteReport {
        let mut report = SuiteReport::default();
        for end in ends {
            report.record("a_case", end.clone());
        }
        report
    }

    #[test]
    fn what_a_device_lacks_is_accepted_beside_a_case_that_passed() {
        run(&[Ok(()), Err(Stop::Absent("no windows".into()))]).assert_passed();
        run(&[Err(Stop::Owed("no fault".into())), Ok(())]).assert_passed();
    }

    #[test]
    #[should_panic(expected = "FAILED  a_case: it differs")]
    fn one_failed_case_fails_the_run() {
        run(&[Ok(()), Err(Stop::Failed("it differs".into()))]).assert_passed();
    }

    #[test]
    #[should_panic(expected = "the suite failed")]
    fn a_rig_that_is_not_as_declared_fails_the_run() {
        run(&[Ok(()), Err(Stop::Environment("another card".into()))]).assert_passed();
    }

    #[test]
    #[should_panic(expected = "the suite judged nothing")]
    fn a_run_in_which_nothing_passed_proves_nothing() {
        run(&[Err(Stop::Absent("no windows".into()))]).assert_passed();
    }
}
