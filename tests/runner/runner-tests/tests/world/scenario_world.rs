//! The world as built now: the contract (`W: World = Host`), the spine (`s.world()`, the
//! journal, `TestId`, keep-on-failure, strict defaults) and the three parts it simulates (the
//! clock, the environment, the test's own files), with the empty host for every other part.

use std::{
    env, fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    process,
    sync::atomic::AtomicU32,
    thread,
    time::Duration,
};

use cleantest::{Scripted, Sink, TestId, prelude::*};
use serde::Deserialize;
use worldports::{CallError, Endpoint as _, LiveEndpoint, LiveStore, LoadFailure, LoadFlags, Port, Signal, Store as _, StoreError, Table, World, prelude::*};
use worldports_host::Host;

use crate::support::{caught, payload_text, shown_path};

/// A price feed's configuration: `sut:`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FeedConfig {
    /// Where its position limit is written.
    limits: PathBuf,
}

/// Why a feed would not start.
#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
enum FeedRefused {
    /// `DESK_REGION` is not set.
    NoRegion,
    /// The limits file could not be read.
    Unreadable { errno: i32 },
}

/// An SPX price feed that reads its region from the environment and its limit from a file, in
/// its world.
struct Feed<W: World = Host> {
    w: W,
    region: String,
    limit: u32,
}

impl<W: World> Report for Feed<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("region", &self.region).entry("limit", &self.limit).entry("at", &self.w.clock().now());
        });
    }
}

#[sut(crate = ::cleantest, world = w)]
impl<W: World> Feed<W> {
    /// The feed, started in world `w`.
    fn in_world(w: W, cfg: FeedConfig) -> Result<Self, FeedRefused> {
        let region = w.env().var("DESK_REGION").ok_or(FeedRefused::NoRegion)?;
        let text = w.fs().read_to_string(&cfg.limits).map_err(|e| FeedRefused::Unreadable { errno: e.raw_os_error().unwrap_or(0) })?;
        let limit = text.trim().parse().unwrap_or(0);
        Ok(Self { w, region, limit })
    }
    /// Raise the limit by `n`, and write it back.
    #[verb]
    pub fn raise(&mut self, n: u32) {
        self.limit += n;
        let _ = self.w.fs().write(Path::new("/etc/feed/limits.txt"), self.limit.to_string().as_bytes());
    }
}

const WORLD: &str = r#"
world:
  clock: { at: 2026-12-04T14:30:00Z }
  env: { DESK_REGION: us-east }
  fs: { files: { /etc/feed/limits.txt: "5" } }
sut: { limits: /etc/feed/limits.txt }
"#;

#[test]
fn a_world_sut_is_built_in_the_scenarios_world() {
    Feed::scenario(&format!(
        "{WORLD}steps: [ {{ raise: 2 }}, {{ clock.advance: 1s }} ]\nexpect: {{ region: us-east, limit: 7, at: t+1s }}\n"
    ))
    .run();
}

#[test]
fn a_refused_start_names_the_refusal_and_the_journal() {
    let f = Feed::scenario("world: { clock: { at: 0 } }\nsut: { limits: /etc/feed/limits.txt }\nsteps: [ { raise: 1 } ]\n")
        .try_run()
        .unwrap_err()
        .to_string();
    expect(&f).contains_substring("the start: `Feed::in_world` refused with NoRegion, and a refused start ends the run");
    expect(&f).contains_substring("--- world\n  test: world::scenario_world::a_refused_start_names_the_refusal_and_the_journal\n");
    expect(&f).contains_substring("    env.var DESK_REGION unset @0s\n");
}

#[test]
fn a_declared_fault_gives_its_errno() {
    let yaml = format!("{WORLD}  ").replace(
        "fs: { files: { /etc/feed/limits.txt: \"5\" } }",
        "fs: { files: { /etc/feed/limits.txt: \"5\" } }\n  faults: { fs.read_to_string: { fail: EIO, path: /etc/feed/limits.txt } }",
    );
    let f = Feed::scenario(&format!("{yaml}\nsteps: [ {{ raise: 1 }} ]\n")).try_run().unwrap_err().to_string();
    expect(&f).contains_substring("refused with Unreadable { errno: 5 }");
    expect(&f).contains_substring("fs.read_to_string /etc/feed/limits.txt EIO @0s");
}

#[test]
fn a_fault_that_never_fires_fails_the_test() {
    let yaml = WORLD.replace(
        "fs: { files: { /etc/feed/limits.txt: \"5\" } }",
        "fs: { files: { /etc/feed/limits.txt: \"5\" } }\n  faults: { fs.rename: { fail: ENOSPC, path: /etc/feed/limits.txt } }",
    );
    let f = Feed::scenario(&format!("{yaml}steps: [ {{ raise: 1 }} ]\nexpect: {{ limit: 6, .. }}\n"))
        .try_run()
        .unwrap_err()
        .to_string();
    expect(&f).contains_substring("world.faults.fs.rename: the fault never fired (no matching call); mark it `optional: true` if it may not");
}

#[test]
fn a_failed_test_keeps_its_files_and_journal() {
    let run = thread::spawn(|| Feed::scenario(&format!("{WORLD}steps: [ {{ raise: 2 }} ]\nexpect: {{ limit: 8, .. }}\n")).run());
    let f = run.join().expect_err("the test fails");
    let f = payload_text(&*f);
    let at = f.find("  evidence: ").expect("the evidence line") + "  evidence: ".len();
    let kept = shown_path(&f[at..at + f[at..].find("/ (kept").expect("the path's end")]);
    expect(&fs::read_to_string(kept.join("fs/etc/feed/limits.txt")).expect("the kept file")).eq("7");
    let journal = fs::read_to_string(kept.join("journal.txt")).expect("the kept journal");
    expect(&journal).contains_substring("fs.write /etc/feed/limits.txt \"7\" @0s");
    fs::remove_dir_all(&kept).expect("clean up");
}

#[test]
fn a_failure_taken_with_try_run_keeps_nothing() {
    let f = Feed::scenario(&format!("{WORLD}steps: [ {{ raise: 2 }} ]\nexpect: {{ limit: 8, .. }}\n"))
        .try_run()
        .unwrap_err()
        .to_string();
    expect(&f).contains_substring("(kept when the test fails)");
    let at = f.find("  evidence: ").expect("the evidence line") + "  evidence: ".len();
    let kept = shown_path(&f[at..at + f[at..].find("/ (kept").expect("the path's end")]);
    expect(&kept.exists()).eq(false);
}

#[test]
fn a_passing_test_leaves_nothing() {
    let s = Scenario::from_yaml(WORLD);
    let w = s.world();
    let real = w.fs().real_path(Path::new("/etc/feed/limits.txt")).expect("the world's real path");
    // /dev/shm/cleantest-<uid>/<pid>-<start>-<target hash>/<slug>-0/fs/etc/feed/limits.txt
    // Under Miri, whose isolation is lifted for these tests, the root is the temporary directory's.
    let root = if cfg!(miri) { env::temp_dir().join("cleantest-miri") } else { "/dev/shm/cleantest-".into() };
    expect(&real.to_string_lossy().starts_with(&*root.to_string_lossy())).eq(true);
    expect(&fs::read_to_string(&real).expect("a real file")).eq("5");
    let dir = real.ancestors().nth(4).expect("the world's directory").to_path_buf();
    let run = real.ancestors().nth(5).expect("the process's directory").to_path_buf();
    expect(&dir.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with("-0"))).eq(true);
    expect(&run.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&format!("{}-", process::id())))).eq(true);
    drop(w);
    drop(s);
    expect(&dir.exists()).eq(false);
    // The process's directory goes with its last world: a passing test leaves nothing. Under
    // `cargo test` the process runs other tests' worlds beside this one, so only nextest (one
    // test per process) can see it go.
    if env::var_os("NEXTEST").is_some() {
        expect(&run.exists()).eq(false);
    }
}

#[test]
fn the_test_id_names_the_test() {
    let s = Scenario::from_yaml("world: { clock: { at: 0 } }");
    let w = s.world();
    let id: &TestId = w.test_id();
    expect(&id.name()).eq("world::scenario_world::the_test_id_names_the_test");
    expect(&w.test_id().slug().starts_with("world-scenario_world-the_test_id_names_the_test-")).eq(true);
}

#[test]
fn the_journal_records_every_effect_and_what_a_test_adds() {
    let s = Scenario::from_yaml(WORLD);
    let w = s.world();
    let _ = w.env().var("DESK_REGION");
    let _ = w.env().var("HOME");
    w.journal().record("pricer", "quote", &"SPX 5800C 12.40");
    s.world().clock().advance(Duration::from_millis(250));
    let _ = w.fs().read(Path::new("/etc/feed/limits.txt"));
    expect(&w.journal().lines()).eq(vec![
        "env.var DESK_REGION \"us-east\" @0s".to_owned(),
        "env.var HOME unset @0s".to_owned(),
        "pricer.quote \"SPX 5800C 12.40\" @0s".to_owned(),
        "fs.read /etc/feed/limits.txt @250ms".to_owned(),
    ]);
}

#[test]
fn the_host_model_paths_are_answered_from_the_model() {
    let w = SimWorld::new();
    // The default machine, never the build host's: one node, CPUs 0-3, THP `madvise`, no pools.
    let meminfo = String::from_utf8(w.fs().read(Path::new("/proc/meminfo")).unwrap()).unwrap();
    expect(&meminfo).contains_substring("HugePages_Total:");
    let thp = w.fs().read_to_string("/sys/kernel/mm/transparent_hugepage/enabled").unwrap();
    expect(&thp).contains_substring("[madvise]");
    let status = w.fs().read_to_string("/etc/../proc/self/status").unwrap();
    expect(&status).contains_substring("Cpus_allowed_list:\t0-3");
    // A path the model does not project is the kernel's ENOENT, never the real machine's file.
    let e = w.fs().read(Path::new("/dev/hugepages")).unwrap_err();
    assert_eq!(e.raw_os_error(), Some(libc::ENOENT));
    // A modelled write reaches the model: the read after it sees it.
    w.fs().write("/sys/kernel/mm/transparent_hugepage/enabled", "never").unwrap();
    expect(&w.fs().read_to_string("/sys/kernel/mm/transparent_hugepage/enabled").unwrap()).contains_substring("[never]");
}

#[test]
fn the_os_answers_from_the_model_and_refuses_a_stop() {
    let end = caught(|| {
        let w = SimWorld::new();
        // The model's machine: the default kernel, the test process its first participant.
        assert_eq!(w.os().uname().unwrap().release, "7.0.0");
        let word = AtomicU32::new(0);
        assert_eq!(w.os().futex_wake(&word, 1), 0);
        let m = caught(|| {
            let _ = w.signals().kill(w.os().getpid(), Signal::STOP);
        });
        expect(&m).contains_substring("a stop signal aimed at a participant");
    });
    expect(&end).contains_substring("`os.kill");
}

#[test]
fn every_library_is_absent_in_glibcs_words() {
    let s = Scenario::from_yaml("world: { clock: { at: 0 } }");
    let w = s.world();
    expect(&w.loader().in_process(c"libcuda.so.1").is_none()).eq(true);
    // SAFETY: the world declares no library, so the open loads nothing and no initialiser runs.
    let Err(e) = (unsafe { w.loader().open(c"libcuda.so.1", LoadFlags::standard()) }) else {
        panic!("a library was served")
    };
    // glibc's own text for a library no directory holds: what devlib reads as a plain absence.
    assert_eq!(
        e,
        LoadFailure::Absent {
            soname: c"libcuda.so.1".to_owned(),
            reason: "libcuda.so.1: cannot open shared object file: No such file or directory".to_owned(),
        }
    );
    expect(&w.journal().lines()).eq(vec![
        "loader.in_process libcuda.so.1 absent @0s".to_owned(),
        "loader.open libcuda.so.1 absent: the test's world does not declare it @0s".to_owned(),
    ]);
}

/// A scenario's `world.libraries` declares a library absent, or present and failing to load
/// with the loader's own text; neither needs a provider.
#[test]
fn a_scenario_declares_a_library_absent_or_failing() {
    let s = Scenario::from_yaml("world: { clock: { at: 0 }, libraries: { libcuda.so.1: absent, libnccl.so.2: { fails: \"libnccl.so.2: undefined symbol: cuMemCreate\" } } }");
    let w = s.world();
    // SAFETY: the world serves neither library from a file, so this open and the next load
    // nothing.
    let absent = unsafe { w.loader().open(c"libcuda.so.1", LoadFlags::standard()) };
    // SAFETY: as above.
    let failing = unsafe { w.loader().open(c"libnccl.so.2", LoadFlags::standard()) };
    expect(&absent.err().map(|e| e.to_string())).eq(Some("libcuda.so.1: cannot open shared object file: No such file or directory".to_owned()));
    expect(&failing.err().map(|e| e.to_string())).eq(Some("libnccl.so.2: undefined symbol: cuMemCreate".to_owned()));
    expect(&w.journal().lines()).eq(vec![
        "loader.open libcuda.so.1 absent: the test's world declares it absent @0s".to_owned(),
        "loader.open libnccl.so.2 fails, as declared @0s".to_owned(),
    ]);
}

#[test]
fn the_main_program_is_the_test_binary_and_answers_no_symbol() {
    let w = SimWorld::new();
    let main = w.loader().main_program();
    let obj = w.loader().object_of(main);
    assert_eq!(obj, w.loader().object_of(w.loader().main_program()));
    // The main program's link-map name is empty: no path, as on `Host`.
    expect(&w.loader().file_of(obj)).eq(None::<PathBuf>);
    expect(&w.loader().symbol(main, c"main").is_none()).eq(true);
}

#[test]
fn a_library_token_of_another_world_is_refused() {
    let a = SimWorld::new();
    let theirs = SimWorld::new().loader().main_program();
    let m = caught(|| {
        let _ = a.loader().symbol(theirs, c"x");
    });
    expect(&m).contains_substring("was given a library or object of another world");
    expect(&a.take_declined()).len(1);
    let sim = SimWorld::new();
    let obj = sim.loader().object_of(sim.loader().main_program());
    let m = caught(|| {
        let _ = Host.loader().file_of(obj);
    });
    expect(&m).contains_substring("`Host.loader().file_of(..)` was given a library or object of another world");
}

#[test]
#[cfg_attr(miri, ignore = "the real loader is a foreign call (`dlopen`) Miri cannot make")]
fn the_real_loader_answers_its_own_identity_questions() {
    let l = Host.loader();
    // SAFETY: no directory holds `libcleantest-none.so.9`, so nothing is loaded and no
    // initialiser runs.
    let Err(LoadFailure::Absent { reason, .. }) = (unsafe { l.open(c"libcleantest-none.so.9", LoadFlags::standard()) }) else {
        panic!("loaded")
    };
    expect(&reason).eq("libcleantest-none.so.9: cannot open shared object file: No such file or directory");
    let libc_so = l.in_process(c"libc.so.6").expect("libc is loaded");
    let getpid = l.symbol(libc_so, c"getpid").expect("getpid");
    assert_eq!(l.object_at(getpid), Some(l.object_of(libc_so)));
    expect(&l.file_of(l.object_of(libc_so)).map(|p| p.to_string_lossy().into_owned())).some(m::contains_substring("libc.so.6"));
    expect(&l.symbol_at(getpid).map(|s| s.into_string().unwrap_or_default())).some(m::contains_substring("getpid"));
    expect(&l.mapped_file_at(getpid).is_some_and(|p| p.is_absolute())).eq(true);
    expect(&l.is_undefined_at(getpid)).eq(false);
    expect(&l.global_symbol(c"getpid").is_some()).eq(true);
}

/// A pricing service's request/response, as a SUT declares it.
struct Pricing;
#[derive(Debug, Report, Deserialize)]
#[report(crate = ::cleantest)]
struct Quote {
    bid: f64,
}
/// Never built: the world of a test declares no endpoint.
struct NoLive;
impl LiveEndpoint<Pricing> for NoLive {
    async fn call(&self, _req: String) -> Result<Quote, CallError> {
        unreachable!("not built")
    }
}
impl Port for Pricing {
    const NAME: &'static str = "pricing";
    type Req = String;
    type Resp = Quote;
    type Live<W: World> = NoLive;
    fn connect<W: World>(_w: &W, _addr: SocketAddr) -> NoLive {
        NoLive
    }
}

#[test]
fn an_undeclared_endpoint_fails_the_test_when_called() {
    let w = SimWorld::new();
    let ep = w.endpoint(Pricing, "10.0.0.7:9000".parse().expect("an address"));
    let m = caught(|| {
        let _ = pollster::block_on(ep.call("SPX 5800C".to_owned()));
    });
    expect(&m).contains_substring("was declined: cleantest simulates no endpoint, so a call to `pricing` has no answer");
    expect(&w.take_declined().len()).eq(1);
    expect(&w.journal().lines()).eq(vec!["pricing.connect 10.0.0.7:9000 @0s".to_owned(), "pricing.declined call \"SPX 5800C\" @0s".to_owned()]);
}

/// A table of positions, as a SUT declares it.
struct Positions;
struct NoStore;
impl LiveStore<Positions> for NoStore {
    async fn get(&self, _k: &String) -> Result<Option<u32>, StoreError> {
        unreachable!("not built")
    }
    async fn put(&self, _k: String, _r: u32) -> Result<(), StoreError> {
        unreachable!("not built")
    }
    async fn delete(&self, _k: &String) -> Result<(), StoreError> {
        unreachable!("not built")
    }
    async fn scan(&self, _a: &String, _b: &String) -> Result<Vec<(String, u32)>, StoreError> {
        unreachable!("not built")
    }
}
impl Table for Positions {
    const NAME: &'static str = "positions";
    type Key = String;
    type Row = u32;
    type Live<W: World> = NoStore;
    fn connect<W: World>(_w: &W, _url: &str) -> NoStore {
        NoStore
    }
}

#[test]
fn an_undeclared_store_fails_the_test_when_called() {
    let w = SimWorld::new();
    let st = w.store(Positions, "postgres://desk");
    let m = caught(|| {
        let _ = pollster::block_on(st.get(&"SPX".to_owned()));
    });
    expect(&m).contains_substring("was declined: cleantest simulates no store, so a call to `positions` has no answer");
    expect(&w.take_declined().len()).eq(1);
}

#[test]
fn a_world_sut_built_outside_a_scenario_is_refused() {
    let d = serde_yaml_ng::Deserializer::from_str("limits: /etc/feed/limits.txt");
    let e = <Feed<SimWorld> as Scripted>::from_sut(d).err().expect("refused").to_string();
    expect(&e).contains_substring("a world SUT (one generic over `W: World`) is built by a scenario's runner from `sut:`, in the scenario's world");
}

#[test]
fn production_runs_on_the_real_machine() {
    let p = env::temp_dir().join(format!("cleantest-world-{}.txt", process::id()));
    fs::write(&p, "9").expect("a real file");
    // SAFETY: this test's process sets one variable no other test reads.
    unsafe { env::set_var("DESK_REGION_PRODUCTION_TEST", "eu-west") };
    let feed = Feed::in_world(Host, FeedConfig { limits: p.clone() }).map(|f| f.limit);
    expect(&feed.is_err()).eq(true);
    expect(&Host.env().var("DESK_REGION_PRODUCTION_TEST")).eq(Some("eu-west".to_owned()));
    expect(&Host.fs().read_to_string(&p).expect("read")).eq("9");
    fs::remove_file(&p).expect("clean up");
}

/// A desk that prices from the pricing service, falling back to its last price when the call
/// fails (on a helper thread, as a timeout guard would run it).
#[derive(Debug, Report)]
#[report(crate = ::cleantest)]
struct Pricer<W: World = Host> {
    w: W,
    bid: f64,
}

#[sut(crate = ::cleantest)]
impl<W: World> Pricer<W> {
    fn in_world(w: W) -> Self {
        Self { w, bid: 12.40 }
    }
    #[verb]
    pub fn price(&mut self) {
        let ep = self.w.endpoint(Pricing, "10.0.0.7:9000".parse().expect("an address"));
        let call = thread::spawn(move || pollster::block_on(ep.call("SPX 5800C".to_owned())));
        if let Ok(Ok(q)) = call.join() {
            self.bid = q.bid;
        }
    }
}

/// The fallback is what the test exercises, so it takes the declined call: an undeclared
/// endpoint is always declined.
#[test]
fn a_fallback_test_takes_the_declined_endpoint_call() {
    Pricer::scenario(
        r#"
        steps: [ price ]
        expect: { bid: 12.40 }
        expect_declined: [ { part: pricing, call: 'call "SPX 5800C"', .. } ]
        "#,
    )
    .run();
}
