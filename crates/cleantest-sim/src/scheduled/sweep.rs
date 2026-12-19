//! `each_seed`: one scheduled run per seed, each in a world of its own, with the failure
//! report a test author reads and the replay it names.
//!
//! ```text
//!   CLEANTEST_SEED=0x5eed0042          run that seed alone
//!   CLEANTEST_REPLAY=<schedule file>   replay the recorded run, at the call that recorded it
//!   CLEANTEST_CHECK_DETERMINISM=1      run every seed twice: the two runs must be one
//! ```

use core::{
    cell::Cell,
    panic::Location,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};
use std::{
    boxed::Box,
    env, format, fs,
    io::{self, Write as _},
    path::PathBuf,
    process,
    string::String,
    sync::{Once, OnceLock},
    thread,
    time::Instant,
    vec::Vec,
};

use super::{ReplayError, RunEnded, RunReport, RunSettings, STALL_AFTER, STILL_AFTER, Stopped, TimeRule, place_of, read_schedule, recorded_end, replay_one, run_one};
use crate::{SimWorld, dirs::target_dir, sched::schedule::digest, test_id::exact_test};

/// The variable that names one seed to run.
pub const SEED_VAR: &str = "CLEANTEST_SEED";
/// The variable that caps how many seeds a sweep runs.
pub const SEEDS_VAR: &str = "CLEANTEST_SEEDS";
/// The variable that names a schedule file to replay.
pub const REPLAY_VAR: &str = "CLEANTEST_REPLAY";
/// The variable that asks for every seed to be run twice and compared.
pub const CHECK_DETERMINISM_VAR: &str = "CLEANTEST_CHECK_DETERMINISM";

/// A sweep's settings: how many seeds, or the one seed, and the time rule.
///
/// ```
/// use cleantest_sim::scheduled::Sweep;
///
/// let sweep = Sweep::seeds(200);
/// assert_eq!((sweep.count, sweep.seed), (200, None));
/// ```
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct Sweep {
    /// How many seeds to run, from seed 1 on; `CLEANTEST_SEEDS=<n>` lowers it to `n`.
    pub count: u64,
    /// The one seed to run in their place.
    pub seed: Option<u64>,
    /// When each run's time moves.
    pub rule: TimeRule,
    /// End a run at any cycle of waits.
    pub cycles_fail: bool,
    /// The scenario's document as it stands at the call; empty with none.
    pub document: String,
    /// Each run's bound of real time with no scheduling point ([`RunSettings::stall_after`]).
    pub stall_after: Duration,
    /// Each run's bound of real time with no move of its time ([`RunSettings::still_after`]).
    pub still_after: Duration,
    /// The real time the whole sweep may take, shared by its runs: 60 s. A sweep it cuts
    /// fails, whatever its finished seeds did.
    pub wall_limit: Duration,
    /// The runs are on the machine's clock, over libraries that may be real, and one call may
    /// stay inside one for this long ([`CALL_LIMIT`](super::CALL_LIMIT)). `None`: their time is simulated.
    pub call_limit: Option<Duration>,
    /// Runs every seed twice, and fails at a seed whose two runs differ: what
    /// `CLEANTEST_CHECK_DETERMINISM=1` sets.
    pub twice: bool,
}

/// [`Sweep::wall_limit`]'s default.
pub const WALL_LIMIT: Duration = Duration::from_secs(60);

impl Sweep {
    /// Returns a sweep of `count` seeds under the default time rule.
    #[must_use]
    pub fn seeds(count: u64) -> Self {
        Self {
            count,
            seed: None,
            rule: TimeRule::default(),
            cycles_fail: false,
            document: String::new(),
            stall_after: STALL_AFTER,
            still_after: STILL_AFTER,
            wall_limit: WALL_LIMIT,
            call_limit: None,
            twice: false,
        }
    }
}

std::thread_local! {
    /// Whether this thread is making what a sweep's next run takes.
    static MAKES_A_RUN: Cell<bool> = const { Cell::new(false) };
}

/// Whether the calling thread is making what a sweep's next run takes: a world made here is that
/// run's, though no run has begun.
pub(crate) fn makes_a_run() -> bool {
    MAKES_A_RUN.get()
}

/// Returns how many of a sweep's `count` seeds to run: no more than [`SEEDS_VAR`] says, and the
/// test's output names a count that was lowered.
#[expect(clippy::print_stderr, reason = "a test's output is where a sweep that ran fewer seeds says so")]
fn capped(count: u64, said: &Said<'_>) -> u64 {
    let Some(cap) = env::var_os(SEEDS_VAR) else { return count };
    let cap = cap.to_string_lossy();
    let Some(most) = cap.parse().ok().filter(|&most| most > 0) else {
        panic!("{SEEDS_VAR}={cap}: not a count of seeds (a number from 1 on)");
    };
    if most < count {
        std::eprintln!("cleantest: {}: {SEEDS_VAR}={most} caps its {count} seeds at {most}", said.name());
    }
    count.min(most)
}

/// Makes what a sweep's next run takes.
pub(crate) fn made<T>(make: &mut impl FnMut() -> T) -> T {
    struct Made(bool);
    impl Drop for Made {
        fn drop(&mut self) {
            MAKES_A_RUN.set(self.0);
        }
    }
    let _made = Made(MAKES_A_RUN.replace(true));
    make()
}

/// Returns the command that runs one test alone, given its name where it is known.
type Command = fn(Option<&str>) -> String;
/// The runner's [`Command`], which knows the package, the binary and nextest.
static COMMAND: OnceLock<Command> = OnceLock::new();

/// Sets the command a failure's `replay:` line names; the runner calls it before `main`.
/// Without a runner it is `cargo test -- --exact <name>`.
pub fn name_command(command: Command) {
    COMMAND.get_or_init(|| command);
}

/// A replay some call of this process took.
static TAKEN: AtomicBool = AtomicBool::new(false);
/// Schedule files written by this process.
static WRITTEN: AtomicU64 = AtomicU64::new(0);
/// The places `each_seed` was called at under a replay, for the report of one no call took.
static CANDIDATES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The test's full name: the one an `--exact` run names, or the test thread's.
pub(crate) fn test_name() -> Option<String> {
    exact_test().or_else(|| thread::current().name().filter(|n| *n != "main").map(String::from))
}

/// A seed as the variable spells it: decimal, or hexadecimal after `0x`.
fn parse_seed(text: &str) -> Option<u64> {
    let text = text.trim().replace('_', "");
    match text.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

/// Writes a run's schedule to a file of its own, and returns the file's absolute path.
fn write_schedule(report: &RunReport, test: Option<&str>, at: &Location<'_>) -> Option<PathBuf> {
    let folder = match test {
        Some(test) => test.replace("::", "/"),
        None => {
            let stem = std::path::Path::new(at.file()).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            format!("_unnamed/{stem}-{}", at.line())
        }
    };
    let dir = target_dir().join("cleantest").join("schedules").join(folder);
    fs::create_dir_all(&dir).ok()?;
    let n = WRITTEN.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("{:x}-{}-{n}.sched", report.seed, process::id()));
    fs::write(&path, &report.schedule).ok()?;
    Some(path)
}

/// A sweep as its failures name it: the test's name where it is known, the place of its call, and
/// whether its runs are on the machine's clock.
struct Said<'a> {
    test: Option<&'a str>,
    at: &'a Location<'a>,
    real: bool,
    /// Whether a document declares it, which can keep a seed.
    scenario: bool,
    /// The document's key with the sweep's settings.
    root: &'static str,
}

impl Said<'_> {
    fn name(&self) -> String {
        self.test.map_or_else(|| format!("{}:{}:{}", self.at.file(), self.at.line(), self.at.column()), String::from)
    }
    fn command(&self) -> String {
        match (COMMAND.get(), self.test) {
            (Some(command), test) => command(test),
            (None, Some(test)) => format!("cargo test -- --exact {test}"),
            (None, None) => String::from("cargo test"),
        }
    }
}

/// The failure a test author reads: what failed, the report, the schedule and how to replay.
fn failure(report: &RunReport, said: &Said<'_>) -> String {
    let what = match &report.end {
        RunEnded::Finished => String::from("finished"),
        // A failed check says where it stands, and has printed nothing itself.
        RunEnded::Panicked(payload) if payload.starts_with("failed at ") => format!("the steps {payload}"),
        // What a program of several machines' said as it failed is whole.
        RunEnded::Panicked(payload) if payload.starts_with("the program `") => payload.clone(),
        RunEnded::Panicked(payload) => format!("the steps panicked: {payload}"),
        RunEnded::Stopped { report, .. } => report.clone(),
    };
    let mut text = format!(
        "cleantest: {} failed (seed {:#x}, strategy random, point {})\n  {}",
        said.name(),
        report.seed,
        report.points,
        what.replace('\n', "\n  ")
    );
    if said.real {
        text.push_str("\n  clock:    the machine's, over a library that may be real: this seed may not repeat");
    }
    for note in &report.notes {
        text.push_str(&format!("\n  note: {note}"));
    }
    match write_schedule(report, said.test, said.at) {
        Some(path) => {
            text.push_str(&format!("\n  schedule: {}\n  replay:   {REPLAY_VAR}={} {}", path.display(), path.display(), said.command()));
            if said.test.is_none() {
                text.push_str("\n            every test of the binary then runs; only the call at the recorded place replays");
            }
        }
        None => text.push_str(&format!(
            "\n  schedule: not written (no directory under the target); the seed replays it: {SEED_VAR}={:#x}",
            report.seed
        )),
    }
    if said.scenario {
        text.push_str(&format!("\n  keep:     .set(\"{}.threads.seed\", {:#x}_u64)", said.root, report.seed));
    }
    text
}

/// At the process's end, a replay no call took fails it.
extern "C" fn replay_not_taken() {
    if TAKEN.load(Ordering::Acquire) {
        return;
    }
    let recorded = env::var(REPLAY_VAR)
        .ok()
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| read_schedule(&b).ok())
        .map_or_else(String::new, |(h, ..)| h.place);
    let candidates = CANDIDATES.lock().map(|c| c.clone()).unwrap_or_default();
    drop(writeln!(io::stderr(), "cleantest: {}", ReplayError::NotTaken { recorded, candidates }));
    // SAFETY: `_exit` ends the process at once; the handlers still to run are skipped by
    // design, since the process is failing.
    unsafe { libc::_exit(101) }
}

impl SimWorld {
    /// Runs `steps` once for each of `seeds` seeds, each run scheduled in a fresh world, and
    /// fails the test at the first run that does not finish: with the run's report, its seed,
    /// its schedule's file and the command that replays it.
    ///
    /// The steps are a function that captures nothing: what a run needs it makes itself.
    ///
    /// ```
    /// use cleantest_sim::SimWorld;
    /// use worldports::{Threads, Timestamp, World};
    ///
    /// SimWorld::each_seed(20, |w| {
    ///     let theirs = w.clone();
    ///     let mut quote = w.threads().spawn("quote", move || theirs.threads().yield_now()).expect("a thread");
    ///     assert!(w.threads().join_by(&mut quote, Timestamp::MAX).expect("joined").is_some());
    /// });
    /// ```
    ///
    /// # Panics
    ///
    /// When a run does not finish; when `seeds` is 0; and under `CLEANTEST_CHECK_DETERMINISM=1`
    /// when two runs of one seed differ.
    #[track_caller]
    pub fn each_seed(seeds: u64, steps: fn(Self)) {
        Self::sweep(&Sweep::seeds(seeds), Self::new, steps);
    }

    /// As [`each_seed`](Self::each_seed), with the sweep's settings and the function that
    /// makes each run's world.
    ///
    /// # Panics
    ///
    /// As [`each_seed`](Self::each_seed).
    #[track_caller]
    pub fn sweep(sweep: &Sweep, world: impl Fn() -> Self, steps: fn(Self)) {
        sweep_runs(sweep, steps as usize, || {
            let owner = world();
            let inside = owner.clone();
            let body: Box<dyn FnOnce() + Send> = Box::new(move || {
                inside.attach_scheduled();
                steps(inside);
            });
            (owner, body)
        });
    }
}

/// Runs a sweep whose runs are not one world's.
///
/// For each run `make` answers what the caller keeps until the run has ended (a world's
/// owning handle) and the run's body, which joins each world it uses with
/// [`SimWorld::attach_scheduled`]. `steps` is the address of the function the body runs, which
/// a replay is matched by.
///
/// # Panics
///
/// As [`SimWorld::each_seed`].
#[track_caller]
pub fn sweep_runs<G>(sweep: &Sweep, steps: usize, make: impl FnMut() -> (G, Box<dyn FnOnce() + Send>)) {
    sweep_over(sweep, &[], steps, make);
}

/// The same, where each run is over several `machines`.
#[track_caller]
pub(crate) fn sweep_over<G>(sweep: &Sweep, machines: &[String], steps: usize, mut make: impl FnMut() -> (G, Box<dyn FnOnce() + Send>)) {
    let at = Location::caller();
    assert!(sweep.count > 0, "`seeds` counts from 1: `each_seed(0, ..)` would run nothing and pass");
    let test = test_name();
    let program = place_of(steps);
    let mut settings = RunSettings::seeded(0);
    settings.rule = sweep.rule;
    settings.cycles_fail = sweep.cycles_fail;
    settings.place = format!("{}:{}:{}", at.file(), at.line(), at.column());
    settings.test = test.clone().unwrap_or_default();
    settings.document.clone_from(&sweep.document);
    settings.call_limit = sweep.call_limit;
    let real = sweep.call_limit.is_some();
    let said = Said {
        test: test.as_deref(),
        at,
        real,
        scenario: !sweep.document.is_empty(),
        root: if machines.is_empty() { "world" } else { "cluster" },
    };
    settings.swept = Some(said.name());

    if let Some(path) = env::var_os(REPLAY_VAR) {
        static AT_EXIT: Once = Once::new();
        AT_EXIT.call_once(|| {
            // SAFETY: the handler is a plain function that reads statics and exits.
            unsafe { libc::atexit(replay_not_taken) };
        });
        if let Ok(mut candidates) = CANDIDATES.lock() {
            candidates.push(settings.place.clone());
        }
        let bytes = fs::read(&path).unwrap_or_else(|e| panic!("{REPLAY_VAR}={}: {e}", PathBuf::from(&path).display()));
        let (header, ..) = read_schedule(&bytes).unwrap_or_else(|e| panic!("{REPLAY_VAR}={}: {e}", PathBuf::from(&path).display()));
        // The first call at the recorded place, with the recorded document and steps, takes
        // the replay; any other call does nothing.
        let mine = header.place == settings.place && digest(header.document.as_bytes()) == digest(settings.document.as_bytes()) && header.program == program;
        if !mine || TAKEN.swap(true, Ordering::AcqRel) {
            return;
        }
        let (kept, body) = made(&mut make);
        let ran = replay_one(&bytes, &sweep.rule, machines, sweep.call_limit, settings.swept, body).unwrap_or_else(|e| panic!("cleantest: {e}"));
        let recorded = recorded_end(&bytes).map_or_else(|| String::from("a recording that was cut off"), |end| format!("recorded end: {:?} at point {}", end.kind, end.points));
        for note in ran.notes.iter().filter(|_| real) {
            drop(writeln!(io::stderr(), "cleantest: {note}"));
        }
        assert!(ran.end == RunEnded::Finished, "{}\n  ({recorded})", failure(&ran, &said));
        drop(kept);
        return;
    }

    let one = sweep.seed.or_else(|| {
        let said = env::var(SEED_VAR).ok()?;
        Some(parse_seed(&said).unwrap_or_else(|| panic!("{SEED_VAR}={said}: not a seed (a number, or hexadecimal after `0x`)")))
    });
    // On the machine's clock no replay is promised, so there is nothing to compare.
    let twice = !real && (sweep.twice || env::var(CHECK_DETERMINISM_VAR).is_ok_and(|v| v == "1"));
    let seeds: Vec<u64> = one.map_or_else(|| (1..=capped(sweep.count, &said)).collect(), |seed| std::vec![seed]);
    let started = Instant::now();
    settings.stall_after = sweep.stall_after;
    settings.still_after = sweep.still_after;
    settings.wall_until = started.checked_add(sweep.wall_limit);
    let total = seeds.len();
    let cut = |ran: usize, seed: u64, how: &str| {
        format!(
            "cleantest: the wall limit ({:?}) ended the sweep: {ran} of {total} seeds ran, and all {ran} passed; seed {seed:#x} {how}\n  a sweep its wall limit cuts has not tested what it was asked to: raise `{}.threads.wall_limit`, or run fewer `seeds`",
            sweep.wall_limit, said.root
        )
    };
    for (done, seed) in seeds.into_iter().enumerate() {
        settings.seed = seed;
        if settings.wall_until.is_some_and(|until| Instant::now() >= until) {
            panic!("{}", cut(done, seed, "was not started"));
        }
        let (kept, body) = made(&mut make);
        let ran = run_one(&settings, machines, None, program, &[], body);
        if let RunEnded::Stopped { kind: Stopped::WallLimit, .. } = ran.end {
            panic!("{}\n{}", cut(done, seed, &format!("was stopped at point {}", ran.points)), failure(&ran, &said));
        }
        assert!(ran.end == RunEnded::Finished, "{}", failure(&ran, &said));
        drop(kept);
        if twice {
            let (kept, body) = made(&mut make);
            let again = run_one(&settings, machines, None, program, &[], body);
            if let RunEnded::Stopped { kind: Stopped::WallLimit, .. } = again.end {
                panic!("{}\n{}", cut(done, seed, &format!("was stopped at point {} of its second run", again.points)), failure(&again, &said));
            }
            assert!(
                again.schedule == ran.schedule,
                "cleantest: seed {seed:#x} ran twice and the two runs differ ({} points, then {}): something in the steps is decided outside the world (a real clock, a real thread, a hash map's order, an address)\n{}",
                ran.points,
                again.points,
                failure(&again, &said)
            );
            drop(kept);
        }
    }
}
