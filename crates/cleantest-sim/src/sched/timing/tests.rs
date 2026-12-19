//! The rule's stated properties, each as a scenario (`scenarios.yaml`: the calls a scheduler
//! makes, and what the rule decides), and the arithmetic of the steps.

use core::time::Duration;
use std::{format, string::String, vec::Vec};

use serde::Deserialize;

use super::{Call, Cause, Edge, Move, Timing, step_len};
use crate::sched::{
    place::{MachineId, MachineSet},
    rule::{StepGrowth, TimeRule},
};

/// One scenario: a rule, some threads, and the steps in order.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    name: String,
    #[serde(default)]
    rule: Rule,
    threads: usize,
    /// The machine of each thread, from 1 (0: of none, as the run's own thread); left out, the run
    /// lists no machine.
    #[serde(default)]
    on: Vec<u8>,
    #[serde(with = "serde_yaml_ng::with::singleton_map_recursive")]
    steps: Vec<Step>,
}

/// The settings a scenario changes; the rest are small so that a scenario stays short.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Rule {
    idle_after: u32,
    force_after: u32,
    stuck_after: u64,
    step_growth: String,
    first_step: u64,
    horizon: u64,
    /// The length of a forced move, in ticks.
    forced: u64,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            idle_after: 2,
            force_after: 6,
            stuck_after: 10,
            step_growth: String::from("eighth"),
            first_step: 1_000,
            horizon: 3_600_000_000_000,
            forced: super::forced_len(),
        }
    }
}

/// One call on the rule, or one expectation of it.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    /// `[thread, times]`.
    Spin(usize, u32),
    /// `[thread, times]`: a spin point and then a change of the thread's own, each time.
    Work(usize, u32),
    Read(usize),
    /// The thread whose change it is; `part` for a part's.
    Change(Who),
    /// An event on this machine.
    Event(u8),
    /// The software of this machine stands still.
    Still(u8),
    /// And goes on.
    GoesOn(u8),
    /// The thread, blocked on a condition of its own, is told to look again.
    Due(usize),
    /// It has looked, and its condition does not hold.
    Looked(usize),
    /// Time has reached the deadline of the thread's spin.
    SpinOver(usize),
    /// The runnable threads that are at rest.
    Resting(Vec<usize>),
    /// `[thread, kind, object]`.
    Call(usize, u32, usize),
    /// `[thread, named | unnamed]`.
    Block(usize, String),
    /// `[thread, event | thread | lock | started]`.
    Wake(usize, String),
    Start,
    End(usize),
    /// The earliest pending event from here on; `~` for nothing pending.
    Next(Option<u64>),
    /// The decision now, applied when it is a move: `stay`, `dead`, `past_horizon`,
    /// `livelock`, `quiet: <to>`, `forced: [to, left]` or `forced_short: [to, left]`.
    Expect(Expected),
    /// The same decision this many times in a row, after one spin point of the thread each.
    SpinUntil(usize, Expected),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Who {
    Thread(usize),
    /// The word `part`.
    Part(#[expect(dead_code, reason = "the word is only there to be read")] String),
}

#[derive(Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Expected {
    Stay,
    Dead,
    PastHorizon,
    Livelock,
    Quiet(u64),
    Forced(u64, u64),
    ForcedShort(u64, u64),
}

fn seen(made: Move) -> Expected {
    match made {
        Move::Stay => Expected::Stay,
        Move::Dead => Expected::Dead,
        Move::PastHorizon => Expected::PastHorizon,
        Move::Livelock { .. } => Expected::Livelock,
        Move::Quiet { to } => Expected::Quiet(to),
        Move::Forced { to, left, short: false, .. } => Expected::Forced(to, left),
        Move::Forced { to, left, short: true, .. } => Expected::ForcedShort(to, left),
    }
}

fn run(scenario: &Scenario) {
    let rule = TimeRule {
        idle_after: scenario.rule.idle_after,
        force_after: scenario.rule.force_after,
        stuck_after: scenario.rule.stuck_after,
        step_growth: StepGrowth::named(&scenario.rule.step_growth).expect("one of the four growths"),
        first_step: Duration::from_nanos(scenario.rule.first_step),
        horizon: Duration::from_nanos(scenario.rule.horizon),
        ..TimeRule::default()
    };
    let mut timing = Timing::with_forced_len(&rule, 0, scenario.rule.forced);
    for t in 0..scenario.threads {
        timing.start(MachineId::numbered(scenario.on.get(t).copied().unwrap_or(0)));
    }
    let mut next = None;
    let name = &scenario.name;
    for (i, step) in scenario.steps.iter().enumerate() {
        let at = format!("`{name}`, step {}", i + 1);
        match step {
            Step::Spin(t, times) => (0..*times).for_each(|_| timing.spin(*t)),
            Step::Work(t, times) => (0..*times).for_each(|_| {
                timing.spin(*t);
                timing.change(*t);
            }),
            Step::Read(t) => timing.read(*t),
            Step::Change(Who::Thread(t)) => timing.change(*t),
            Step::Change(Who::Part(_)) => timing.happened(MachineSet::ALL),
            Step::Event(machine) => timing.happened(MachineSet::of(MachineId::numbered(*machine))),
            Step::Still(machine) => timing.stand_still(MachineId::numbered(*machine), true),
            Step::GoesOn(machine) => timing.stand_still(MachineId::numbered(*machine), false),
            Step::Due(t) => timing.look(*t, true),
            Step::Looked(t) => timing.look(*t, false),
            Step::SpinOver(t) => timing.spin_over(*t),
            Step::Resting(expected) => {
                let resting = timing.resting();
                let at_rest: Vec<usize> = (0..timing.threads.len()).filter(|t| timing.threads[*t].moves() && timing.at_rest(resting, *t)).collect();
                assert_eq!(at_rest, *expected, "{at}: who rests");
            }
            Step::Call(t, kind, object) => timing.call(*t, Call { kind: *kind, object: *object }),
            Step::Block(t, edge) => timing.block(
                *t,
                match edge.as_str() {
                    "named" => Edge::Named,
                    "unnamed" => Edge::Unnamed,
                    other => panic!("{at}: `{other}` is no edge"),
                },
            ),
            Step::Wake(t, cause) => timing.wake(
                *t,
                match cause.as_str() {
                    "event" => Cause::Event,
                    "thread" => Cause::Thread,
                    "lock" => Cause::LockHandOver,
                    "started" => Cause::Started,
                    other => panic!("{at}: `{other}` is no cause"),
                },
            ),
            Step::Start => drop(timing.start(MachineId::NONE)),
            Step::End(t) => timing.end(*t),
            Step::Next(event) => next = *event,
            Step::Expect(expected) => {
                let made = timing.decide(next);
                assert_eq!(seen(made), *expected, "{at}, at {} ns", timing.now());
                timing.apply(made);
            }
            Step::SpinUntil(t, expected) => {
                let mut spins = 0_u32;
                let made = loop {
                    let made = timing.decide(next);
                    if made != Move::Stay {
                        break made;
                    }
                    timing.spin(*t);
                    spins += 1;
                    assert!(spins < 1_000_000, "{at}: time never moved");
                };
                assert_eq!(seen(made), *expected, "{at}, after {spins} spin points, at {} ns", timing.now());
                timing.apply(made);
            }
        }
    }
}

#[test]
fn every_scenario_of_the_rule_decides_as_written() {
    let scenarios: Vec<Scenario> = serde_yaml_ng::from_str(include_str!("scenarios.yaml")).expect("the scenarios parse");
    assert!(scenarios.len() >= 12, "the file holds the rule's scenarios");
    for scenario in &scenarios {
        run(scenario);
    }
}

/// The rule's cases around a cut forced move and a blocked clock reader, as traces: the counts,
/// the forced move and the first step are small plain numbers (a tick is one unit).
#[test]
fn every_trace_with_plain_numbers_decides_as_written() {
    let scenarios: Vec<Scenario> = serde_yaml_ng::from_str(include_str!("traces.yaml")).expect("the traces parse");
    assert!(scenarios.len() >= 8, "the file holds the traces");
    for scenario in &scenarios {
        run(scenario);
    }
}

#[test]
fn every_scenario_of_several_machines_decides_as_written() {
    let scenarios: Vec<Scenario> = serde_yaml_ng::from_str(include_str!("machines.yaml")).expect("the scenarios parse");
    assert!(scenarios.len() >= 10, "the file holds the scenarios");
    for scenario in &scenarios {
        run(scenario);
    }
}

/// Walks a lone clock reader's steps from zero, and returns each instant a move lands on until
/// the first at or past `until`.
fn landings(growth: StepGrowth, first_step: u64, until: u64) -> Vec<u64> {
    let mut now = 0;
    let mut out = Vec::new();
    while now < until {
        now += step_len(now, 0, first_step, growth.shift());
        out.push(now);
    }
    out
}

#[test]
fn the_steps_land_where_the_design_table_says() {
    // A retry loop that gives up at 600 ms sees its deadline at these instants.
    for (growth, seen_at) in [
        (StepGrowth::Half, 862_823_000),
        (StepGrowth::Quarter, 684_075_000),
        (StepGrowth::Eighth, 650_935_000),
        (StepGrowth::Sixteenth, 609_780_000),
    ] {
        let last = *landings(growth, 1_000, 600_000_000).last().expect("a move");
        assert_eq!((last + 500) / 1_000 * 1_000, seen_at, "{growth}");
    }
    // The first steps under the default: nine of the first step, then an eighth of the wait.
    let first = landings(StepGrowth::Eighth, 1_000, 11_000);
    assert_eq!(&first[..11], &[1_000, 2_000, 3_000, 4_000, 5_000, 6_000, 7_000, 8_000, 9_000, 10_125, 11_390]);
}

#[test]
fn a_wait_costs_the_moves_the_design_table_says() {
    let moves = |growth, first_step, wait| landings(growth, first_step, wait).len();
    assert_eq!(moves(StepGrowth::Eighth, 1_000, 1_000_000), 49);
    assert_eq!(moves(StepGrowth::Eighth, 1_000, 1_000_000_000), 108);
    assert_eq!(moves(StepGrowth::Eighth, 1_000, 30_000_000_000), 148);
    assert_eq!(moves(StepGrowth::Half, 1_000, 1_000_000), 18);
    assert_eq!(moves(StepGrowth::Half, 1_000, 30_000_000_000), 65);
    assert_eq!(moves(StepGrowth::Eighth, 100, 1_000_000), 69);
    assert_eq!(moves(StepGrowth::Eighth, 100_000, 1_000_000), 10);
    // No step is longer than a second.
    assert_eq!(step_len(600_000_000_000, 0, 1_000, StepGrowth::Half.shift()), 1_000_000_000);
}
