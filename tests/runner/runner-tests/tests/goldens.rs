//! One planted failure per class, each `#[ignore]`d as it fails on purpose: `--ignored` prints
//! the reports. The guide quotes some of their lines: `cargo xtask bless goldens` rewrites those
//! quotes from the captures when a line moves.

use std::{cmp, collections::BTreeMap, env, fmt, fmt::Display, fs, path::Path, process, thread};

use cleantest::{Sink, prelude::*};
use programs::{
    bank::Bank,
    block::{Anon, AnyBlock},
    probe::{AnyProbe, Probe, Raw},
    watchlist::{Refused, Watchlist},
};
use worldports::{Env, Fs, PageSize, Shm, World};
use worldports_host::Host;

use crate::support::{planted, quotes};

const FULL_REFUSES: &str = r"
sut: { capacity: 2 }
steps:
  - add: 5000
  - add: 5050
  - add: 5100
    expect_error: Full
expect: { capacity: 2, strikes: [5000, 5050] }
";

#[test]
#[ignore = "fails on purpose: the Mismatch golden"]
fn mismatch() {
    Watchlist::scenario(&FULL_REFUSES.replace("[5000, 5050] }", "[5000, 5100] }")).run();
}

#[test]
#[ignore = "fails on purpose: the NotRefused golden"]
fn not_refused() {
    Watchlist::scenario(&FULL_REFUSES.replace("capacity: 2 }\nsteps", "capacity: 3 }\nsteps")).run();
}

#[test]
#[ignore = "fails on purpose: the Refused golden"]
fn refused() {
    Watchlist::scenario(&FULL_REFUSES.replace("    expect_error: Full\n", "")).run();
}

#[test]
#[ignore = "fails on purpose: the Invariant golden"]
fn invariant() {
    Bank::scenario(
        r"
        sut: { min: 10.0, max: -10.0 }
        steps:
          - read: { sensor: t1, celsius: 0.0 }
            expect_error: { OutOfRange: { .. } }
        ",
    )
    .run();
}

#[test]
#[ignore = "fails on purpose: the Load golden"]
fn load() {
    Watchlist::scenario(&FULL_REFUSES.replace("  - add: 5050", "  - ad: 5050")).run();
}

#[test]
#[ignore = "fails on purpose: the Unchecked golden"]
fn unchecked() {
    let s = Scenario::from_yaml("sut: { capacity: 1 }\nsteps: [ { add: 5000 }, { add: 5050 } ]\nexpect: { capacity: 1, strikes: [5000] }");
    let mut w: Watchlist = s.sut();
    s.attempt("add", |k| w.add(k));
}

#[test]
#[ignore = "fails on purpose: the mode-2 step golden (P6 with a planted offset)"]
fn mode_2_step() {
    let s = Scenario::from_yaml(
        r"
        sut: { sensor: t1, offset: -0.5 }
        steps:
          - calibrate: 0.25
            out: { sensor: t1, offset: -0.75 }
        ",
    );
    let probe: Probe<Raw> = s.sut();
    s.step("calibrate", |delta| probe.calibrate(delta));
}

#[test]
#[ignore = "fails on purpose: the free-expect golden (P0 with a planted value)"]
fn free_expect() {
    let alarms = [0u32, 120];
    expect(&alarms).is("[0, 130]");
}

#[test]
#[ignore = "fails on purpose: the wrong-variant golden, YAML"]
fn variant_yaml() {
    Watchlist::scenario(&FULL_REFUSES.replace("  - add: 5100\n    expect_error: Full", "  - add: 5050\n    expect_error: Full")).run();
}

#[test]
#[ignore = "fails on purpose: the wrong-variant golden, Rust"]
fn variant_rust() {
    let r: Result<(), Refused> = Err(Refused::Listed { strike: 5050 });
    expect(&r).is("{ Err: Full }");
}

#[test]
#[ignore = "fails on purpose: the never-run golden"]
#[expect(unused_must_use, reason = "the scenario is dropped unrun on purpose")]
fn never_run() {
    Watchlist::scenario(FULL_REFUSES);
}

/// A desk's settings, as a test reads them from its world.
#[derive(Report)]
#[report(crate = ::cleantest)]
struct DeskSettings {
    region: String,
    limit: u32,
}

#[test]
#[ignore = "fails on purpose: the world golden (a mismatch with the world's block)"]
fn world() {
    let s = Scenario::from_yaml(
        r#"
        world:
          clock: { at: 2026-12-04T14:30:00Z }
          env: { DESK_REGION: us-east }
          fs: { files: { /etc/desk/limit.txt: "5" } }
        expect: { region: us-east, limit: 6 }
        "#,
    );
    let w = s.world();
    let region = w.env().var("DESK_REGION").unwrap_or_default();
    let limit = w.fs().read_to_string(Path::new("/etc/desk/limit.txt")).map_or(0, |t| t.trim().parse().unwrap_or(0));
    s.finish(&DeskSettings { region, limit });
}

#[test]
#[ignore = "fails on purpose: an `Option` keeps its `Some` (a present `()` is not `None`)"]
fn option_some() {
    // A cache that holds a unit for "seen": `Some(())` is present, never `None`.
    let seen: Option<()> = Some(());
    expect(&seen).none();
}

/// Why a desk would not start.
#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
enum NotLoaded {
    Unreadable { errno: i32 },
}

/// A desk that reads its limit at its start.
#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
struct Desk<W: World = Host> {
    w: W,
    limit: u32,
}

#[sut(crate = ::cleantest)]
impl<W: World> Desk<W> {
    fn in_world(w: W) -> Result<Self, NotLoaded> {
        let text = w
            .fs()
            .read_to_string("/etc/desk/limit.txt")
            .map_err(|e| NotLoaded::Unreadable { errno: e.raw_os_error().unwrap_or(0) })?;
        Ok(Self {
            w,
            limit: text.trim().parse().unwrap_or(0),
        })
    }
    #[verb]
    pub fn raise(&mut self, n: u32) {
        self.limit += n;
    }
}

#[test]
#[ignore = "fails on purpose: a refused start, printed in Rust's form"]
fn refused_start() {
    Desk::scenario("steps: [ { raise: 1 } ]\nexpect: { limit: 6 }\n").run();
}

#[test]
#[ignore = "fails on purpose: a declined call that a spawned thread swallowed"]
fn swallowed_declined() {
    // A call no world declares now: the quotes endpoint (`support/quotes.rs`).
    let s = Scenario::from_yaml("world: {}");
    let w = s.world();
    // The SUT's helper thread fails, and the SUT carries on: the world still saw the call.
    let helper = thread::Builder::new().name("quoter".into());
    let price = helper.spawn(move || quotes::ask(&w, "SPX").ok()).expect("a thread").join().ok().flatten();
    s.expect(&price).none();
}

/// A release version, ordered by its numeric parts and reported as written (`Sink::ordered`).
struct Version(Vec<u32>, String);
impl PartialEq for Version {
    fn eq(&self, o: &Self) -> bool {
        self.0 == o.0
    }
}
impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Self) -> Option<cmp::Ordering> {
        self.0.partial_cmp(&o.0)
    }
}
impl Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.1)
    }
}
impl Report for Version {
    fn report(&self, out: Sink<'_>) {
        out.ordered(self);
    }
}

#[test]
#[ignore = "fails on purpose: a value reported as text against a YAML number"]
fn ordered_against_a_number() {
    let v = Version(vec![10200], "10200".to_owned());
    expect(&v).is("10200");
}

#[test]
#[ignore = "fails on purpose: the environment holds what the scenario wrote"]
fn env_as_written() {
    let s = Scenario::from_yaml("world: { env: { V: 1.10, H: 0x1F, E: 1e3 } }\nchecks: { read: [1.1, 31, 1000] }");
    let w = s.world();
    let read: Vec<String> = ["V", "H", "E"].iter().map(|k| w.env().var(k).unwrap_or_default()).collect();
    s.check("read", &read);
}

#[test]
#[ignore = "fails on purpose: bytes against a string that is not their text"]
fn bytes_as_hex() {
    AnyBlock::<Anon>::scenario(
        r"
        sut: { len: 8192 }
        steps: [place, populate, reach, prime_zeroed]
        expect: { state: Primed, head: '0000', .. }
        ",
    )
    .run();
}

#[test]
#[ignore = "fails on purpose: a typestate's verb the state reached does not have"]
fn typestate_walk() {
    AnyProbe::scenario(
        r"
        sut: { sensor: t1, offset: -0.5 }
        steps:
          - read: 72.0
          - calibrate: 0.25
        ",
    )
    .run();
}

#[test]
#[ignore = "fails on purpose: a run that leaves the typestate's scripted path"]
fn typestate_left_path() {
    AnyBlock::<Anon>::scenario(
        r"
        sut: { len: 4096, fail_at: Reach }
        steps: [place, populate, reach, prime_zeroed]
        ",
    )
    .run();
}

/// The goldens, each with its capture in `tests/goldens/<name>.txt`: what the test prints on
/// stderr, from libtest's first line to the reproduce line.
const GOLDENS: &[&str] = &[
    "mismatch",
    "not_refused",
    "refused",
    "invariant",
    "load",
    "unchecked",
    "mode_2_step",
    "free_expect",
    "variant_yaml",
    "variant_rust",
    "never_run",
    "world",
    "option_some",
    "refused_start",
    "swallowed_declined",
    "ordered_against_a_number",
    "env_as_written",
    "bytes_as_hex",
    "typestate_walk",
    "typestate_left_path",
    "region_leak",
    "quoted_key",
    "unit_struct",
];

/// Each golden prints its capture: the test runs its own binary once per golden, as nextest
/// would (`NEXTEST`, the binary id), and compares the report with the file.
/// `CLEANTEST_GOLDENS=write` writes the captures instead (`cargo xtask bless goldens`).
#[test]
#[cfg_attr(miri, ignore = "runs the test binary in a child process")]
fn every_golden_prints_its_capture() {
    let me = env::current_exe().expect("the test binary");
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/goldens");
    let write = env::var("CLEANTEST_GOLDENS").as_deref() == Ok("write");
    let mut bad = vec![];
    let runs = GOLDENS
        .iter()
        .map(|n| (*n, me.clone()))
        .chain(PLANTED_BUILDS.iter().map(|(n, r, p)| (*n, planted::build(&me, n, *r, p))));
    for (name, exe) in runs {
        let out = process::Command::new(&exe)
            .args([format!("goldens::{name}").as_str(), "--exact", "--ignored", "--nocapture"])
            .env("NEXTEST", "1")
            .env("NEXTEST_BINARY_ID", "runner-tests::runner")
            .output()
            .expect("run the test binary");
        let err = String::from_utf8_lossy(&out.stderr);
        let lines: Vec<&str> = err.lines().collect();
        let from = lines
            .iter()
            .position(|l| l.starts_with(&format!("thread 'goldens::{name}' failed at")))
            .unwrap_or_else(|| panic!("{name}: no report:\n{err}"));
        let to = from
            + lines[from..]
                .iter()
                .position(|l| l.starts_with("reproduce: "))
                .unwrap_or_else(|| panic!("{name}: no reproduce line:\n{err}"));
        let got = lines[from..=to].join("\n") + "\n";
        let file = dir.join(format!("{name}.txt"));
        if write {
            fs::create_dir_all(&dir).expect("the captures' directory");
            fs::write(&file, &got).expect("write a capture");
        } else if fs::read_to_string(&file).unwrap_or_default() != got {
            bad.push(format!("{name}: prints\n{got}"));
        }
    }
    assert!(
        bad.is_empty(),
        "goldens that differ from tests/goldens/*.txt (write them with `cargo xtask bless goldens`):\n{}",
        bad.join("\n")
    );
}

#[test]
#[ignore = "fails on purpose: a shared-memory region still mapped when its world ends"]
fn region_leak() {
    let s = Scenario::from_yaml("world: {}");
    let w = s.world();
    // The SUT maps its order ring and the test forgets to drop it before the world ends.
    let ring = w.shm().create("orders", 4096, PageSize::Base).expect("a region");
    drop(w);
    drop(s);
    drop(ring);
}

// The planted failure below quotes a key path that is not bare.

#[test]
#[ignore = "fails on purpose: a key that is not bare is quoted in the failure's path"]
fn quoted_key() {
    let m = BTreeMap::from([("window.ms", 1u32), ("a b.c", 1)]);
    expect(&m).is(r#"{ window.ms: 2, "a b.c": 2 }"#);
}

/// A send under a lease id the row no longer holds: a unit struct, reported as its name.
#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
struct Gone;

#[test]
#[ignore = "fails on purpose: a unit struct refusal against another name"]
fn unit_struct() {
    let r: Result<(), Gone> = Err(Gone);
    expect(&r).is("{ Err: Stale }");
}

/// The goldens of a build other than this one, each run from a link to this binary in a unit
/// directory of its own, beside the record of the build it plants there (none: no record, as
/// for a copied binary), under the profile's directory it names. One planted build turns on a
/// feature past the defaults and a `--cfg`; another is a release build for a named target.
const PLANTED_BUILDS: &[(&str, Option<&str>, &str)] = &[
    (
        "feature_gated",
        Some(r#"{"features":"[\"default\",\"device\",\"gated\"]","declared_features":"[\"default\",\"device\",\"gated\"]","rustflags":["--cfg","dst"]}"#),
        "debug",
    ),
    (
        "profile_gated",
        Some(r#"{"features":"[\"default\",\"device\"]","declared_features":"[\"default\",\"device\",\"gated\"]","rustflags":[]}"#),
        "x86_64-unknown-linux-gnu/release",
    ),
    ("build_not_known", None, "debug"),
];

#[test]
#[ignore = "fails on purpose: a failure in a build with a feature and a cfg (run from a planted build)"]
fn feature_gated() {
    let strikes = [5000u32, 5050];
    expect(&strikes).is("[5000, 5100]");
}

#[test]
#[ignore = "fails on purpose: a failure in a release build for a named target (run from a planted build)"]
fn profile_gated() {
    let strikes = [5000u32, 5050];
    expect(&strikes).is("[5000, 5100]");
}

#[test]
#[ignore = "fails on purpose: a failure whose build is not known (run from a binary with no record)"]
fn build_not_known() {
    let strikes = [5000u32, 5050];
    expect(&strikes).is("[5000, 5100]");
}
