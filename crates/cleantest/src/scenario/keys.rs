//! The YAML keys each mode reads, the keys cleantest keeps and does not read, refused, and the `world:` block.

use cleantest_contract::{__private, SimClock};
use serde_yaml_ng::{Mapping, Value as Y};
use worldports::{Clock, WallTime};

use crate::{Sim, error::Error, scenario::Steps, world::world_decl};
pub(super) const MODE1_KEYS: &[&str] = &[
    "sut",
    "world",
    "steps",
    "expect",
    "expect_declined",
    "expect_sites",
    "invariants",
    "relations",
    "requires",
    "seed",
    "type",
    "meta",
    "generate",
    "cover",
];
/// The top-level keys cleantest keeps and does not read, each with what does its work: refused
/// rather than ignored.
pub(super) const LATER_KEYS: &[(&str, &str)] = &[
    ("cases", "a `table` runs one function over many rows, and `#[each_file]` makes a test of each file in a directory"),
    ("matrix", "a `table` runs one function over many rows, and `#[each_file]` makes a test of each file in a directory"),
    ("seeds", "`world: { threads: { seeds: 200 } }` runs it under 200 seeds"),
    ("known_failure", "mark the test `#[should_panic]`, or `#[ignore]` with the reason"),
    ("isolate", "`#[isolated_test]` runs a test in a process of its own, and `w.child` starts a second process in its world"),
    ("env", "the SUT's environment is the world's, `world: { env: { NAME: value } }`"),
    ("skip", "name what the test needs under `requires:`, or return `cleantest::skip` with the reason from the test"),
    ("expect_files", "read the file in code, through the world, and check what it holds"),
    (
        "repeat",
        "a test of a world gives the same answer each time; `world: { threads: { seeds: 200 } }` varies the order of its threads",
    ),
];
/// The steps cleantest keeps for the world's parts, refused: the world's children and their crash points,
/// its machine, its links and its services.
/// A dotted one is the world's always (no part may take its name); `spawn`, `kill` and
/// `crash_at` are refused when the type has no such verb.
pub(super) const LATER_STEPS: &[&str] = &[
    "spawn",
    "kill",
    "crash_at",
    "child.spawn",
    "child.wait",
    "child.kill",
    "child.park_at",
    "machine.crash",
    "machine.reuse_pid",
    "port.partition",
    "port.repair",
    "service.restart",
    "service.kill",
    "service.pause",
    "service.resume",
    "service.park_at",
];
/// The reserved families of steps, each with what its steps act on: a step under one of these
/// prefixes is never a type's verb, and is refused unless it is the clock's own `clock.advance`.
pub(super) const RESERVED_FAMILIES: &[(&str, &str)] = &[
    ("child.", "the world's children"),
    ("clock.", "the scenario's clock, whose one step is `clock.advance:`"),
    ("device.", "the machine's cards"),
    ("disk.", "the machine's disks"),
    ("link.", "the links between a cluster's machines"),
    ("machine.", "the world's machine"),
    ("network.", "the world's simulated network"),
    ("port.", "the world's simulated network"),
    ("process.", "the machine's processes"),
    ("program.", "the programs of a cluster"),
    ("service.", "the world's services"),
    ("thread.", "a process's threads"),
];
/// The keys under `world:` that cleantest keeps and does not read, each with what to do instead:
/// refused at load, never ignored.
pub(super) const LATER_WORLD_KEYS: &[(&str, &str)] = &[
    ("os", "system calls are answered by the machine of `world: { host: }`, and `world: { faults: }` makes one fail"),
    ("random", "the world's random numbers come from the test's name and, in a sweep, from the run's seed"),
    ("shm", "the program makes its shared memory itself, in the world's own `/dev/shm`"),
    ("endpoints", "cleantest simulates no endpoint: give the SUT a client that the test writes"),
    ("stores", "cleantest simulates no store: give the SUT a client that the test writes"),
    ("services", "cleantest simulates no service: start one in the test, in code, with `w.child`"),
    ("logs", "check what the program wrote in code, as any other value"),
];
/// Mode 2 returns into the test body, so it cannot loop over cases, end the test or re-execute
/// it: those keys are mode 1's.
pub(super) const MODE2_KEYS: &[&str] = &["sut", "world", "types", "steps", "checks", "expect", "expect_declined", "expect_sites", "seed", "meta"];

/// The refusal of a top-level key of [`LATER_KEYS`]: refused at load, never ignored, and never
/// listed as a key a scenario may write. It says what does the key's work.
pub(super) fn later_key(k: &str) -> Option<String> {
    let (_, instead) = LATER_KEYS.iter().find(|(l, _)| *l == k)?;
    Some(format!("`{k}:` is not a key of a scenario: {instead}"))
}

/// The refusal of a key of [`LATER_WORLD_KEYS`] under `world:`.
pub(super) fn later_world_key(k: &str) -> Option<String> {
    let (_, instead) = LATER_WORLD_KEYS.iter().find(|(l, _)| *l == k)?;
    Some(format!("`world.{k}:` is not a key of the world: {instead}"))
}

/// Checks `world:`: a mapping of the parts cleantest builds (`clock`, `env`, `fs`) and the faults;
/// a key it keeps and does not read is refused; the declarations are checked here, before
/// anything runs.
pub(super) fn check_world(doc: &Mapping) -> Result<(), Error> {
    let Some(w) = doc.get("world") else { return Ok(()) };
    let Y::Mapping(w) = w else {
        return Err(Error::World("world: a mapping of the world's parts (`clock:`, `env:`, `fs:`)".into()));
    };
    for k in w.keys() {
        let k = k.as_str().unwrap_or_default();
        if let Some(e) = later_world_key(k) {
            return Err(Error::World(e));
        }
    }
    if let Some(Y::Mapping(env)) = w.get("env")
        && let Some((k, _)) = env.iter().find(|(_, v)| v.as_str().is_some_and(|v| v.contains("${env.")))
    {
        return Err(Error::World(format!(
            "world.env.{}: cleantest replaces no `${{env.NAME}}` in a value: write the value itself",
            k.as_str().unwrap_or_default()
        )));
    }
    if let Some(k) = w.keys().filter_map(Y::as_str).find(|k| !__private::KEYS.contains(k)) {
        return Err(Error::World(format!("`world.{k}:` is not a key of the world; expected one of {}", __private::KEYS.join(", "))));
    }
    world_decl(w)?.check()?;
    world_clock(doc).map(drop)
}

/// Inside a `#[sim_test]`, a mode-2 scenario's clock is the sim's: the declared one must read
/// the sim's time.
pub(super) fn in_sim(clock: Option<SimClock>, steps: Steps) -> Result<Option<SimClock>, Error> {
    Ok(match (clock, if steps == Steps::InCode { Sim::current() } else { None }) {
        (Some(c), Some(sim)) => {
            let now = Clock::now(&sim.clock());
            let at = Clock::now(&c);
            if at != now {
                return Err(Error::Clock(format!(
                    "world.clock: at: {at}, but inside a `#[sim_test]` the scenario's clock is the sim's, now {now}: start the sim there (`#[cleantest::sim_test(at = \"{at}\")]`), or write `world: {{ clock: {{ at: {now} }} }}`"
                )));
            }
            Some(sim.clock())
        }
        (c, _) => c,
    })
}

/// `world.clock`'s clock, or `None` when the scenario declares none: `{ at: <RFC 3339> }` or
/// `{ at: 0 }`. A later key (`poll_tick`, the device engine's) is refused.
pub(crate) fn world_clock(doc: &Mapping) -> Result<Option<SimClock>, Error> {
    let shape = "world.clock: `{ at: <RFC 3339> }` or `{ at: 0 }`";
    match doc.get("world").and_then(|w| w.get("clock")) {
        None => Ok(None),
        Some(Y::Mapping(m)) => {
            if m.contains_key("poll_tick")
                && let Some(e) = __private::later_world_subkey("clock.poll_tick")
            {
                return Err(Error::World(e.to_string()));
            }
            // The keys of a scheduled run's time rule sit beside `at:`, and are read by the sweep.
            let rule = m.keys().filter_map(Y::as_str).filter(|k| super::scheduled::CLOCK_KEYS.contains(k)).count();
            if m.len() != rule + usize::from(m.contains_key("at")) {
                return Err(Error::Clock(shape.into()));
            }
            match m.get("at") {
                None if rule > 0 => Ok(Some(SimClock::at_zero())),
                Some(Y::Number(n)) if n.as_u64() == Some(0) => Ok(Some(SimClock::at_zero())),
                Some(Y::String(t)) => {
                    WallTime::parse_rfc3339(t).map_err(|e| format!("world.clock: at: `{t}` is {e}")).map_err(Error::World)?;
                    Ok(Some(SimClock::at(t)))
                }
                _ => Err(Error::Clock(shape.into())),
            }
        }
        Some(_) => Err(Error::Clock(shape.into())),
    }
}
