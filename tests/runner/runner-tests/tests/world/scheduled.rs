//! A scheduled scenario: the document declares how many seeds, the steps run once per seed
//! with each run's threads taking turns the seed draws, and time is the scheduler's.
use core::time::Duration;
use std::sync::Arc;

use cleantest::prelude::*;
use worldports::{Timestamp, prelude::*};
use worldports_host::Host;

use crate::support::{NoConfig, caught};

/// A book of fills for one SPX strike: two fillers add a fill each under the book's lock, a
/// reporter sleeps a simulated second between its looks, and the desk waits for all three.
const BOOK: &str = r"
world:
  threads: { seeds: 40 }
  clock: { at: 0, step_growth: quarter }
  fs: { files: { /etc/desk.yaml: 'strike: 4500' } }
checks: { fills: 2, strike: 'strike: 4500' }
";

fn two_fills(s: Scenario) {
    let w = s.world();
    let t = w.threads();
    let book = Arc::new(t.mutex(0_u32));
    let mut fillers = Vec::new();
    for name in ["filler-a", "filler-b"] {
        let (theirs, book) = (w.clone(), Arc::clone(&book));
        let filler = t.spawn(name, move || {
            let threads = theirs.threads();
            let mut fills = threads.lock_by(&book, Timestamp::MAX).expect("no deadline");
            threads.yield_now();
            *fills += 1;
        });
        fillers.push(filler.expect("a thread"));
    }
    let theirs = w.clone();
    let mut reporter = t
        .spawn("reporter", move || {
            let clock = theirs.clock();
            let started = clock.now();
            clock.sleep_by(started + Duration::from_secs(1));
            clock.now() - started
        })
        .expect("a thread");
    for mut filler in fillers {
        t.join_by(&mut filler, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
    }
    let slept = t.join_by(&mut reporter, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
    expect(&slept).eq(Duration::from_secs(1));
    let fills = *t.lock_by(&book, Timestamp::MAX).expect("no deadline");
    s.check("fills", &fills);
    s.check("strike", &w.fs().read_to_string("/etc/desk.yaml").expect("declared"));
}

#[test]
fn a_scheduled_scenario_runs_its_steps_under_every_seed() {
    Scenario::from_yaml(BOOK).each_seed(two_fills);
}

#[test]
fn one_seed_set_in_code_is_the_one_run() {
    Scenario::from_yaml(BOOK).set("world.threads.seed", 0x5eed_0042_u64).each_seed(two_fills);
}

/// The lost update: both fillers read the count, give way, and store what they read plus one.
fn lost_fill(s: Scenario) {
    type Count = <<SimWorld as World>::Threads as Threads>::Atomic<u32>;
    use core::sync::atomic::Ordering::SeqCst;

    let w = s.world();
    let t = w.threads();
    let fills = Arc::new(Count::new(0));
    let mut fillers = Vec::new();
    for name in ["filler-a", "filler-b"] {
        let (theirs, fills) = (w.clone(), Arc::clone(&fills));
        let filler = t.spawn(name, move || {
            let seen = fills.load(SeqCst);
            theirs.threads().yield_now();
            fills.store(seen + 1, SeqCst);
        });
        fillers.push(filler.expect("a thread"));
    }
    for mut filler in fillers {
        t.join_by(&mut filler, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
    }
    s.check("fills", &fills.load(SeqCst));
}

#[test]
fn a_seed_that_loses_an_update_fails_with_its_seed_and_the_schedule_that_replays_it() {
    let said = caught(|| Scenario::from_yaml("world: { threads: { seeds: 200 } }\nchecks: { fills: 2 }").each_seed(lost_fill));
    for part in [
        "failed (seed 0x",
        "strategy random",
        "fills",
        "schedule: ",
        "replay:   CLEANTEST_REPLAY=",
        ".set(\"world.threads.seed\", 0x",
    ] {
        assert!(said.contains(part), "the report lacks `{part}`:\n{said}");
    }
}

#[test]
fn the_keys_of_a_scheduled_world_are_checked_when_the_document_loads() {
    for (yaml, want) in [
        ("world: { threads: { seeds: 0 } }", "world.threads.seeds: 0 would run nothing and pass"),
        ("world: { threads: { sedes: 3 } }", "`world.threads.sedes:` is not a key of the threads"),
        ("world: { threads: { cycles: sometimes } }", "world.threads.cycles: `fail` or `note`"),
        ("world: { clock: { step_growth: third } }", "world.clock.step_growth: one of half, quarter, eighth, sixteenth"),
        ("world: { clock: { first_step: 2ms } }", "world.clock.first_step: from 1ns to 1ms"),
    ] {
        let said = caught(|| Scenario::from_yaml(yaml).each_seed(|_| ()));
        assert!(said.contains(want), "`{yaml}` should say `{want}`:\n{said}");
    }
}

/// A sweep of one seed nobody asked for would pass and test next to nothing.
#[test]
fn a_sweep_that_names_no_seeds_is_refused_with_what_to_write() {
    const WANT: &str = "this one does not: write `world: { threads: { seeds: 200 } }` for how many, or `seed: 0x5eed0042` there for one";
    for yaml in ["checks: { fills: 2 }", "world: { clock: { at: 0 } }", "world: { threads: { cycles: fail } }"] {
        let said = caught(|| Scenario::from_yaml(yaml).each_seed(|_| ()));
        assert!(said.contains(WANT), "`{yaml}`:\n{said}");
        let said = caught(|| Scenario::from_yaml("world: { threads: { wall_limit: 5s } }").on_clock::<RealClock>().each_seed(|_| ()));
        assert!(said.contains(WANT), "on the machine's clock:\n{said}");
    }
    let said = caught(|| Fills::scheduled("sut: { fills: 0 }\nsteps: [ fill ]\n").run());
    assert!(said.contains(WANT), "steps as data:\n{said}");
}

/// The failing scenario the replay test below runs in a process of its own: not a test of this
/// suite, so it is ignored.
#[test]
#[ignore = "a fixture: it fails on purpose, and the replay test runs it in a child process"]
fn the_lost_fill_fixture() {
    Scenario::from_yaml("world: { threads: { seeds: 200 } }\nchecks: { fills: 2 }").each_seed(lost_fill);
}

/// Runs one test of this binary in a child process, with `vars` set: whether it passed, its
/// exit status, and what it wrote to stderr.
pub(super) fn child(test: &str, ignored: bool, vars: &[(&str, &str)]) -> (Option<i32>, String) {
    let mut command = std::process::Command::new(std::env::current_exe().expect("this binary"));
    command.args(["--exact", test, "--nocapture", "--test-threads", "1"]);
    if ignored {
        command.arg("--ignored");
    }
    for name in ["CLEANTEST_SEED", "CLEANTEST_REPLAY", "CLEANTEST_CHECK_DETERMINISM"] {
        command.env_remove(name);
    }
    command.envs(vars.iter().copied());
    let out = command.output().expect("the child ran");
    (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn the_schedule_file_of_a_failure_replays_it_in_a_new_process_and_only_where_it_was_recorded() {
    const FIXTURE: &str = "world::scheduled::the_lost_fill_fixture";
    let (status, said) = child(FIXTURE, true, &[]);
    assert_ne!(status, Some(0), "the fixture fails:\n{said}");
    let line = said.lines().find_map(|l| l.trim().strip_prefix("schedule: ")).unwrap_or_else(|| panic!("no schedule line:\n{said}"));
    let seed = said.split("failed (seed ").nth(1).and_then(|rest| rest.split(',').next()).expect("the seed").to_owned();

    // The recorded test takes the replay: one run, the recorded seed, the same failure.
    let (status, again) = child(FIXTURE, true, &[("CLEANTEST_REPLAY", line)]);
    assert_ne!(status, Some(0), "the replay fails as the run did:\n{again}");
    assert!(again.contains(&format!("failed (seed {seed},")), "the replay ran seed {seed}:\n{again}");
    assert!(again.contains("recorded end: Panicked"), "the replay names the recorded end:\n{again}");

    // The seed set in the document is the same run again.
    let said = caught(|| {
        Scenario::from_yaml("world: { threads: { seeds: 200 } }\nchecks: { fills: 2 }")
            .set("world.threads.seed", u64::from_str_radix(seed.trim_start_matches("0x"), 16).expect("hexadecimal"))
            .each_seed(lost_fill)
    });
    assert!(said.contains(&format!("failed (seed {seed},")), "{said}");

    // A test that did not record it does not take it, and the process says so and fails.
    let (status, other) = child("world::scheduled::a_scheduled_scenario_runs_its_steps_under_every_seed", false, &[("CLEANTEST_REPLAY", line)]);
    assert_eq!(status, Some(101), "a replay nothing took exits 101:\n{other}");
    assert!(other.contains("no call took the replay recorded at"), "{other}");
}

/// A sweep whose check fails on a thread the steps started: run in a process of its own, as a
/// failing test is.
#[test]
#[ignore = "a fixture: it fails on purpose, and the test below runs it in a child process"]
fn the_failed_expect_fixture() {
    Scenario::from_yaml("world: { threads: { seeds: 3 } }").each_seed(|s| {
        let w = s.world();
        let t = w.threads();
        let filler = t.spawn("filler", || {
            expect(&1).eq(2);
        });
        let mut filler = filler.expect("a thread");
        t.join_by(&mut filler, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
    });
}

/// The report names the test and has one way to replay it, under libtest's threads, whose names
/// are all a run's threads have, and under nextest, one test a process.
#[test]
fn a_failed_expect_in_a_sweep_names_its_test_and_one_way_to_replay_it() {
    const FIXTURE: &str = "world::scheduled::the_failed_expect_fixture";
    let libtest = ["the_failed_expect_fixture", "--ignored", "--nocapture", "--test-threads", "2"].as_slice();
    let nextest = [FIXTURE, "--exact", "--ignored", "--nocapture"].as_slice();
    for (args, runner, command) in [(libtest, None, format!("-- --exact {FIXTURE}")), (nextest, Some("1"), format!("test(={FIXTURE})'"))] {
        let mut run = std::process::Command::new(std::env::current_exe().expect("this binary"));
        run.args(args).env_remove("NEXTEST").env_remove("CLEANTEST_SEED").env_remove("CLEANTEST_REPLAY");
        run.envs(runner.map(|on| ("NEXTEST", on)));
        let out = run.output().expect("the fixture ran");
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success(), "the fixture fails:\n{said}");
        assert!(said.contains(&format!("---- {FIXTURE} (")), "the report names its test:\n{said}");
        for part in ["unknown test", "reproduce:"] {
            assert!(!said.contains(part), "the report says `{part}`:\n{said}");
        }
        let replays: Vec<&str> = said.lines().filter(|l| l.trim_start().starts_with("replay:")).collect();
        assert!(
            matches!(&*replays, [one] if one.contains("CLEANTEST_REPLAY=") && one.ends_with(&command)),
            "one line replays it, with `{command}`:\n{said}"
        );
    }
}

/// A book of fills as a SUT, for the steps-as-data door: `fill` has two threads add a fill each
/// under the book's lock, `wait` sleeps on the world's clock and answers how long it slept.
#[derive(Debug, Report)]
pub struct Fills<W: World = Host> {
    #[report(skip)]
    w: W,
    fills: u32,
}

#[sut]
impl<W: World> Fills<W> {
    /// An empty book in world `w`.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w, fills: 0 }
    }
    /// Two fillers add `each` fills apiece, taking turns at the book's lock.
    #[verb]
    pub fn fill(&mut self, each: u32) -> u32 {
        let t = self.w.threads();
        let book = Arc::new(t.mutex(self.fills));
        let mut fillers = Vec::new();
        for name in ["filler-a", "filler-b"] {
            let (theirs, book) = (self.w.clone(), Arc::clone(&book));
            let filler = t.spawn(name, move || {
                let threads = theirs.threads();
                for _ in 0..each {
                    *threads.lock_by(&book, Timestamp::MAX).expect("no deadline") += 1;
                    threads.yield_now();
                }
            });
            fillers.push(filler.expect("a thread"));
        }
        for mut filler in fillers {
            t.join_by(&mut filler, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
        }
        self.fills = *t.lock_by(&book, Timestamp::MAX).expect("no deadline");
        self.fills
    }
    /// Sleeps `ms` milliseconds of the world's clock, and answers the milliseconds that passed.
    #[verb]
    pub fn wait(&mut self, ms: u64) -> u128 {
        let c = self.w.clock();
        let started = c.now();
        c.sleep_by(started + Duration::from_millis(ms));
        (c.now() - started).as_millis()
    }
}

const FILLS: &str = "
world: { threads: { seeds: 30 }, clock: { at: 0 } }
steps:
  - fill: 3
    out: 6
  - wait: 250
    out: 250
expect: { fills: 6 }
";

#[test]
fn a_scheduled_scenario_of_steps_as_data_runs_under_every_seed() {
    Fills::scheduled(FILLS).run();
}

#[test]
fn a_scheduled_scenario_of_steps_as_data_hands_each_run_to_code_that_looks_at_it() {
    Fills::scheduled(FILLS).each_seed(|s| {
        let w = s.world();
        s.run();
        expect(&w.clock().now()).ge(Timestamp::ZERO + Duration::from_millis(250));
    });
}

#[test]
fn a_scheduled_scenario_of_steps_as_data_fails_with_its_seed() {
    let said = caught(|| Fills::scheduled("world: { threads: { seeds: 3 } }\nsteps: [ { fill: 1, out: 3 } ]").run());
    assert!(said.contains("failed (seed 0x"), "{said}");
}
