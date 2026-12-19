//! The world's rules a test can break by accident, each a refusal or a kept record: a declined
//! call on another thread or task, worlds that would share a directory, evidence a panic or a
//! kill would lose, a composite part from another world, the world's reserved names, the frozen
//! clock, a SUT with no configuration, and an `Option` whose `Some` reports null.
#![cfg(not(miri))]

use std::{
    collections::BTreeSet,
    env, fs, io, panic,
    path::{Path, PathBuf},
    process, thread,
    time::Duration,
};

use cleantest::{Size, prelude::*, sim_test};
use cleantest_contract::__private::{RunnerWorld, exact_test, test_id};
use worldports::{PageSize, WallClockId, WallTime, World, prelude::*};
use worldports_host::Host;

use crate::support::{caught, quotes, target_dir};

/// A SUT that sizes a pool from the quotes service on a helper thread and falls back when the
/// helper fails: "best effort, fall back". It takes no configuration.
#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
struct Sizer<W: World = Host> {
    w: W,
    pages: u64,
}

#[sut(crate = ::cleantest)]
impl<W: World> Sizer<W> {
    fn in_world(w: W) -> Self {
        Self { w, pages: 0 }
    }
    /// Ask the quotes service on a helper thread; on any failure, fall back to 64 pages.
    #[verb]
    pub fn size(&mut self) {
        let w = self.w.clone();
        let h = thread::spawn(move || quotes::ask(&w, "SPX").map(u64::from));
        self.pages = match h.join() {
            Ok(Ok(n)) => n,
            _ => 64,
        };
    }
    /// Ask for a second quote on a helper thread; on failure, carry on.
    #[verb]
    pub fn poke(&mut self) {
        let w = self.w.clone();
        let h = thread::spawn(move || quotes::ask(&w, "NDX"));
        self.pages = if h.join().is_ok() { 1 } else { 2 };
    }
}

#[test]
fn a_declined_call_a_fallback_catches_on_a_thread_fails_the_test() {
    let f = Sizer::scenario("steps: [ size ]\nexpect: { pages: 64 }\n").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("the SUT's call `quotes.call \"SPX\"`");
    expect(&f).contains_substring("nothing failed the test with it (a fallback, a spawned thread or task, a `catch_unwind` or a `Drop` caught its panic)");
    let f = Sizer::scenario("steps: [ poke ]\nexpect: { pages: 2 }\n").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("the SUT's call `quotes.call \"NDX\"`");
}

#[test]
fn a_declined_call_the_scenario_expects_is_taken_and_passes() {
    Sizer::scenario("steps: [ size ]\nexpect: { pages: 64 }\nexpect_declined: [ { part: quotes, call: 'call \"SPX\"', .. } ]\n").run();
}

#[test]
fn an_expected_declined_call_that_differs_fails() {
    let f = Sizer::scenario("steps: [ size ]\nexpect: { pages: 64 }\nexpect_declined: [ { part: pricing, .. } ]\n")
        .try_run()
        .unwrap_err()
        .to_string();
    expect(&f).contains_substring("expect_declined[0].part: expected pricing, got quotes");
}

#[test]
fn a_declined_call_taken_in_code_passes() {
    let s = Scenario::from_yaml("world: {}");
    let mut sizer = Sizer::in_world(s.world());
    sizer.size();
    s.expect(&sizer.pages).eq(64);
    s.expect_declined().len(1);
}

#[test]
fn a_world_in_code_takes_its_declined_calls() {
    let w = SimWorld::new();
    let w2 = w.clone();
    let _ = thread::spawn(move || quotes::ask(&w2, "SPX")).join();
    let r = w.take_declined();
    expect(&r.len()).eq(1);
    expect(&r[0].part()).eq("quotes");
    expect(&r[0].call()).eq("call \"SPX\"");
    expect(&r[0].message()).contains_substring("cleantest simulates no endpoint, so a call to `quotes` has no answer");
}

#[test]
fn a_world_in_code_with_an_untaken_declined_call_fails_at_its_end() {
    let m = caught(|| {
        let w = SimWorld::default();
        let w2 = w.clone();
        let _ = thread::spawn(move || quotes::ask(&w2, "SPX")).join();
        drop(w);
    });
    expect(&m).contains_substring("the world found, at its end:");
    expect(&m).contains_substring("the SUT's call `quotes.call \"SPX\"`");
    let _ = fs::remove_dir_all(kept(&test_id("world::world_rules::a_world_in_code_with_an_untaken_declined_call_fails_at_its_end", None).slug()));
}

/// Two worlds in one test: each its own directory, and the first's files outlive the second.
#[test]
fn two_worlds_in_one_test_never_share_a_directory() {
    let s1 = Scenario::from_yaml("world: { fs: { files: { /etc/a.txt: \"first\" } } }");
    let w1 = s1.world();
    let s2 = Scenario::from_yaml("world: { fs: { files: { /etc/b.txt: \"second\" } } }");
    let w2 = s2.world();
    expect(&w1.test_id().slug()).eq(w2.test_id().slug());
    expect(&w1.fs().real_path("/etc").expect("the world's real path").parent().map(Path::to_path_buf)).ne(w2.fs().real_path("/etc").expect("the world's real path").parent().map(Path::to_path_buf));
    expect(&w1.fs().read_to_string("/etc/b.txt").map_err(|e| e.kind() == io::ErrorKind::NotFound)).eq(Err::<String, bool>(true));
    drop(w2);
    drop(s2);
    expect(&w1.fs().read_to_string("/etc/a.txt").ok()).some("first");
}

/// 2000 cases of one long test name: 2000 slugs (a 64-bit hash, never cut).
#[test]
fn the_slugs_of_2000_cases_are_distinct() {
    let name = "pair::scenarios_for_the_creator_and_reader_choreography";
    let slugs: BTreeSet<String> = (0..2000).map(|i| test_id(name, Some(&format!("tests/scenarios/pair/case_{i:04}.yaml"))).slug()).collect();
    expect(&slugs.len()).eq(2000);
}

/// A SUT that reads the clock, for composites and the sim.
#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
struct Stamp<W>
where
    W: World,
{
    #[report(skip)]
    w: W,
    born: WallTime,
}

#[sut(crate = ::cleantest)]
impl<W> Stamp<W>
where
    W: World,
{
    fn in_world(w: W, _: ()) -> Self {
        let born = w.os().clock_gettime(WallClockId::Realtime);
        Self { w, born }
    }
    #[verb]
    pub fn tick(&mut self) {}
}

#[sut(crate = ::cleantest)]
struct Pair {
    a: Stamp<SimWorld>,
    b: Stamp<SimWorld>,
}

#[test]
fn a_composite_part_from_another_world_is_refused() {
    let other = Scenario::from_yaml("world: { clock: { at: 2030-01-01T00:00:00Z } }");
    let s = Pair::scenario("world: { clock: { at: 0 } }\nsteps: [ { clock.advance: 1s } ]\nexpect: { a: { born: 0 }, b: { born: 0 } }\n");
    let pair = Pair {
        a: Stamp::in_world(s.world(), ()),
        b: Stamp::in_world(other.world(), ()),
    };
    let f = s.with_sut(pair).try_run().unwrap_err().to_string();
    // Both worlds are this test's: the message tells them apart by their ordinal.
    expect(&f).contains_substring("`.with_sut(..)`: the start was built in this test's world 1, not this scenario's (its world 0)");
}

const STAMP: &str = "world: { clock: { at: 2026-12-04T14:30:00Z } }\nsteps: [ tick ]\nexpect: { born: \"2026-12-04T14:30:00.000000000Z\" }\n";

#[test]
fn a_start_built_in_code_reads_the_declared_time() {
    let s = Stamp::scenario(STAMP);
    let st = Stamp::in_world(s.world(), ());
    s.with_sut(st).run();
}

#[sim_test]
async fn a_start_built_in_code_under_a_sim_reads_the_declared_time(sim: Sim) {
    let s = Stamp::scenario(STAMP);
    let st = Stamp::in_world(s.world(), ());
    s.with_sut(st).run_in(&sim).await;
}

#[sim_test]
async fn the_sims_world_is_on_the_sims_clock(sim: Sim) {
    let w = sim.world();
    expect(&w.clock().same(&sim.clock())).eq(true);
    expect(&sim.world().is_same(&w)).eq(true);
    sim.advance(Duration::from_secs(1)).await;
    expect(&w.clock().now().to_string()).eq("t+1s");
}

#[test]
fn one_frozen_clock_from_the_scenario_and_its_world() {
    let s = Scenario::from_yaml("world: {}");
    let w = s.world();
    expect(&s.world().clock().same(&w.clock())).eq(true);
    expect(&s.world().clock().now().to_string()).eq("t+0s");
    let want = "the scenario's world declares no clock, so its clock is frozen at 0; add `world: { clock: { at: 0 } }`";
    expect(&caught(|| s.world().clock().advance(Duration::from_secs(1)))).eq(want);
    expect(&caught(|| w.clock().advance(Duration::from_secs(1)))).eq(want);
}

#[test]
fn a_world_in_code_has_a_clock_the_test_moves() {
    let w = SimWorld::new();
    w.clock().advance(Duration::from_millis(250));
    expect(&w.clock().now().to_string()).eq("t+0.25s");
}

/// A SUT whose start panics (an `expect` on a file it needs) after writing a file.
#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
struct Brittle<W: World = Host> {
    w: W,
}

#[sut(crate = ::cleantest)]
impl<W: World> Brittle<W> {
    fn in_world(w: W) -> Self {
        w.fs().write("/brittle.started", b"1").expect("the world's files");
        let _ = w.fs().read_to_string("/etc/brittle.toml").expect("the config file");
        Self { w }
    }
    #[verb]
    pub fn tick(&mut self) {}
}

fn kept(slug: &str) -> PathBuf {
    target_dir().join("cleantest").join(format!("{slug}-0"))
}

#[test]
fn a_panic_in_in_world_keeps_the_evidence() {
    // Under nextest the world is this test's, whatever thread builds it. Under libtest a thread
    // the test starts cannot know its test, so the world is named by the scenario's call site,
    // as `SimWorld::new()` names its world; never by the thread.
    let at = include_str!("world_rules.rs")
        .lines()
        .position(|l| l.trim_start().starts_with("Brittle::scenario(\"world: { fs: { files: { /etc/other.toml"))
        .expect("the call")
        + 1;
    let site = format!("{}:{at}", file!());
    let name = if exact_test().is_some() {
        "world::world_rules::a_panic_in_in_world_keeps_the_evidence"
    } else {
        site.as_str()
    };
    let slug = test_id(name, None).slug();
    let _ = fs::remove_dir_all(kept(&slug));
    let h = thread::Builder::new()
        .name("brittle_inner".into())
        .spawn(|| {
            // The scenario's call site, which names the world under libtest:
            Brittle::scenario("world: { fs: { files: { /etc/other.toml: \"x\" } } }\nsteps: [ tick ]\n").run();
        })
        .expect("a thread");
    expect(&h.join().is_err()).eq(true);
    expect(&fs::read_to_string(kept(&slug).join("fs/brittle.started")).ok()).some("1");
    expect(&fs::read_to_string(kept(&slug).join("journal.txt")).unwrap_or_default()).contains_substring("fs.write /brittle.started");
    let _ = fs::remove_dir_all(kept(&slug));
}

/// A test whose process the runner kills: run by `a_killed_tests_evidence_is_kept_by_the_next_run`.
#[test]
#[ignore = "run by a_killed_tests_evidence_is_kept_by_the_next_run, which kills it"]
fn killed_child_body() {
    let s = Scenario::from_yaml("world: { fs: { files: { /etc/k.txt: \"alive\" } } }");
    let w = s.world();
    w.fs().write("/progress", b"half").expect("the world's files");
    process::abort();
}

#[test]
fn a_killed_tests_evidence_is_kept_by_the_next_run() {
    let slug = test_id("world::world_rules::killed_child_body", None).slug();
    let _ = fs::remove_dir_all(kept(&slug));
    let me = env::current_exe().expect("the test binary");
    let out = process::Command::new(&me)
        .args(["--exact", "world::world_rules::killed_child_body", "--ignored"])
        .output()
        .expect("run the child");
    expect(&out.status.success()).eq(false);
    // A process's first world reaps the dead processes' worlds into `target/`: this one's under
    // nextest, and a fresh process's under libtest (whose one process built its first world
    // before the child died).
    let w = SimWorld::new();
    let _ = w.fs().real_path("/x").expect("the world's real path");
    let next = process::Command::new(&me)
        .args(["--exact", "world::world_rules::a_world_in_code_has_a_clock_the_test_moves"])
        .output()
        .expect("run the next process");
    expect(&next.status.success()).eq(true);
    expect(&fs::read_to_string(kept(&slug).join("fs/progress")).ok()).some("half");
    let journal = fs::read_to_string(kept(&slug).join("journal.txt")).unwrap_or_default();
    expect(&journal).contains_substring("fs.write /progress");
    expect(&journal).contains_substring("killed: the test's process");
    let _ = fs::remove_dir_all(kept(&slug));
}

#[test]
fn the_worlds_reserved_names_are_refused() {
    let f = Stamp::scenario("env: { DESK_REGION: us-east }\nsteps: [ tick ]\n").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("`env:` is not a key of a scenario: the SUT's environment is the world's, `world: { env: { NAME: value } }`");
    let f = Stamp::scenario("steps: [ { spawn: creator } ]\n").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("`spawn` is done in code");
    let f = Stamp::scenario("world: { services: [pricer] }\nsteps: [ tick ]\n").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("`world.services:` is not a key of the world: cleantest simulates no service");
    let f = Stamp::scenario("world: { logs: {} }\nsteps: [ tick ]\n").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("`world.logs:` is not a key of the world: ");
}

#[test]
fn a_variable_may_be_a_number_or_a_boolean() {
    let s = Scenario::from_yaml("world: { env: { PORT: 8080, VERBOSE: true } }");
    let w = s.world();
    expect(&w.env().var("PORT")).some("8080");
    expect(&w.env().var("VERBOSE")).some("true");
}

#[test]
fn a_sut_with_no_configuration_takes_none() {
    Sizer::scenario("sut: {}\nsteps: [ poke ]\nexpect: { pages: 2 }\nexpect_declined: [ { part: quotes, .. } ]\n").run();
    let f = Sizer::scenario("sut: { pages: 3 }\nsteps: [ poke ]\n").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("`in_world(w)` takes no configuration, so `sut:` is absent or `{}`");
}

/// A start that may fail with an I/O error, through a `Result` alias.
type Started<T> = io::Result<T>;

#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
struct Reader<W: World = Host> {
    w: W,
    text: String,
}

#[sut(crate = ::cleantest)]
impl<W: World> Reader<W> {
    fn in_world(w: W) -> Started<Self> {
        let text = w.fs().read_to_string("/etc/reader.txt")?;
        Ok(Self { w, text })
    }
    #[verb]
    pub fn tick(&mut self) {}
}

#[test]
fn a_refused_start_prints_in_rusts_form() {
    Reader::scenario("world: { fs: { files: { /etc/reader.txt: hi } } }\nsteps: [ tick ]\nexpect: { text: hi }\n").run();
    let f = Reader::scenario("steps: [ tick ]\n").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("the start: `Reader::in_world` refused with { kind: NotFound, errno: 2 }");
}

#[test]
fn the_test_worlds_shared_memory_refuses_what_the_systems_refuses() {
    let s = Scenario::from_yaml("world: {}");
    let w = s.world();
    let e = w.shm().create("fix9-huge", 3, PageSize::Huge2M).map(|_| ()).unwrap_err();
    expect(&e.raw_os_error()).some(22);
    let r = w.shm().create("fix9-huge", 2 << 20, PageSize::Huge2M).expect("a huge region");
    expect(&r.len()).eq(2 << 20);
    // A huge-page region is anonymous, as `memfd_create` makes it: never opened by name.
    expect(&w.shm().open("fix9-huge").map(|_| ()).unwrap_err().raw_os_error()).some(2);
}

#[test]
fn an_option_keeps_its_some() {
    expect(&caught(|| {
        expect(&Some(())).none();
    }))
    .contains_substring("expected null, got { Some: null }");
    expect(&caught(|| {
        expect(&Some(None::<u32>)).eq(None::<Option<u32>>);
    }))
    .contains_substring("got { Some: null }");
    let r: Result<(), u8> = Ok(());
    let ok = r.ok();
    expect(&caught(|| {
        expect(&ok).none();
    }))
    .contains_substring("expected null");
    expect(&Some(())).is_some();
    expect(&Some(None::<u32>)).some(m::none());
    expect(&None::<()>).none();
    expect(&Some(5u32)).some(5);
}

/// What a size reads as in a program's own setting, and what the host declaration makes of the
/// same text.
fn read_both_ways(size: &str) -> (Option<u64>, Option<u64>) {
    let setting = serde_yaml_ng::from_str::<Size>(&format!("'{size}'")).ok().map(|s| s.0);
    let yaml = format!("world: {{ host: {{ rlimits: {{ memlock: '{size}' }} }} }}");
    let memlock = panic::catch_unwind(|| {
        let s = Scenario::from_yaml(&yaml);
        let limits = s.world().fs().read_to_string("/proc/self/limits").expect("the limits");
        expect(&limits).contains_substring("Max locked memory");
        let line = limits.lines().find(|l| l.starts_with("Max locked memory")).expect("the limit's line");
        line.split_whitespace().nth(3).expect("the soft limit").parse().expect("bytes")
    })
    .ok();
    (setting, memlock)
}

#[test]
fn a_size_reads_the_same_in_a_setting_and_under_the_host() {
    for (size, bytes) in [
        ("4096", 4096),
        ("8k", 8 << 10),
        ("8KiB", 8 << 10),
        ("2m", 2 << 20),
        ("2MiB", 2 << 20),
        ("8g", 8 << 30),
        ("8GiB", 8 << 30),
        ("1t", 1_u64 << 40),
        ("1TiB", 1 << 40),
    ] {
        expect(&read_both_ways(size)).eq((Some(bytes), Some(bytes)));
    }
    for size in ["8K", "8kB", "8M", "8MB", "8G", "8GB", "8 GiB", "512B", "1.5g"] {
        expect(&read_both_ways(size)).eq((None::<u64>, None::<u64>));
    }
}

#[test]
fn a_page_size_is_a_size_and_is_declared_once() {
    let said = |pools: &str| {
        Stamp::scenario(&format!(
            "world: {{ host: {{ numa: [ {{ cpus: 0-3, hugepages: {{ {pools} }} }} ] }} }}\nsteps: [ tick ]\nexpect: {{ .. }}\n"
        ))
        .try_run()
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default()
    };
    expect(&said("2m: { nr: 1 }").contains("hugepages")).eq(false);
    expect(&said("2MB: { nr: 1 }")).contains_substring("numa[0].hugepages: `2MB` is not a size: write a whole number of bytes");
    expect(&said("3MiB: { nr: 1 }")).contains_substring("numa[0].hugepages: `3MiB` is not a huge page size");
    expect(&said("2m: { nr: 1 }, 2MiB: { nr: 2 }")).contains_substring("numa[0].hugepages: 2MiB is declared twice, in two spellings");
}
