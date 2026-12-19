//! A cluster as a document: what is read from it, what is refused and where, and what a failing one
//! prints.

use std::{env, fs, panic, process::Command, time::Duration};

use cleantest::{
    prelude::*,
    several::{self, ClusterDecl, LinkDecl, MachineDecl, SimCluster, each_seed},
};
use worldports::{Timestamp, prelude::*};

const TRIO: &str = "
cluster:
  all:
    env: { DESK: SPX, LOTS: 1.10 }
    fs: { files: { /etc/desk.yaml: 'strike: 6000' } }
    clock: { drift: 1000ppm }
  machines:
    feed: { env: { LOTS: 2 }, clock: { wall: { offset: { ahead: 300ms }, steps: [ { at: 2s, back: 200ms } ] } } }
    desk: { env: { SIDE: bid }, clock: { drift: [0ppm, 0.5ppm] } }
    idle:
  links: [ { switch: [feed, desk, idle], latency: [5us, 50us] } ]
  clock: { at: 2026-12-18T14:30:00Z, horizon: 1h }
  threads: { seeds: 3 }
";

/// What the sweep of `cluster` fails with.
fn failure(cluster: several::Cluster, steps: fn(SimCluster)) -> String {
    let failed = panic::catch_unwind(|| cluster.each_seed(steps)).expect_err("the sweep passed");
    failed.downcast::<String>().map_or_else(|_| String::from("no text"), |text| *text)
}

#[test]
fn every_part_of_a_document_reaches_its_machine() {
    several::Cluster::from_yaml(TRIO).set("cluster.machines.idle.env.LOTS", 7).each_seed(|c| {
        let env = |m: &str, key: &str| c.machine(m).world().env().var(key);
        let lots = ["feed", "desk", "idle"].map(|m| env(m, "LOTS"));
        expect(&lots).is("['2', '1.10', '7']");
        expect(&(env("desk", "DESK"), env("desk", "SIDE"), env("feed", "SIDE"))).is("[SPX, bid, null]");
        let strike = c.machine("idle").world().fs().read_to_string("/etc/desk.yaml").expect("declared");
        expect(&strike.as_str()).eq("strike: 6000");

        let clocks = ["feed", "desk", "idle"].map(|m| c.machine(m).world().clock());
        expect(&clocks[2].wall_now().to_string().as_str()).eq("2026-12-18T14:30:00.000000000Z");
        let ahead = || clocks[0].wall_now().saturating_since(clocks[2].wall_now());
        expect(&ahead()).eq(Duration::from_millis(300));
        let began = [0, 1, 2].map(|i| clocks[i].now());
        c.sleep(Duration::from_secs(3));
        let passed = [0, 1, 2].map(|i| clocks[i].now() - began[i]);
        expect(&(passed[0], passed[2])).eq((Duration::from_millis(3003), Duration::from_millis(3003)));
        expect(&passed[1]).ge(Duration::from_secs(3)).le(Duration::from_nanos(3_000_001_500));
        expect(&ahead()).eq(Duration::from_millis(100));
    });
}

/// Each refusal names its place in the document, and says where a misplaced key belongs.
#[test]
fn what_a_document_gets_wrong_is_refused_at_its_place() {
    let refused = |path: &str, yaml: &str| {
        let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).expect("a value");
        failure(several::Cluster::from_yaml(TRIO).set(path, value), |_| ())
    };
    for (path, yaml, says) in [
        ("cluster.machines.feed.links", "[]", "cluster.machines.feed.links: is the cluster's: write it under `cluster.links:`"),
        ("cluster.machines.feed.threads", "{}", "cluster.machines.feed.threads: is the cluster's"),
        ("cluster.machines.feed.host", "{ cores: 4 }", "cluster.machines.feed.host"),
        ("cluster.machines.feed.ports", "{}", "`cluster.machines.feed.ports:` is not a key of a machine; expected one of host"),
        ("cluster.machines.feed.clock.at", "0", "cluster.machines.feed.clock.at: one value holds for all machines"),
        ("cluster.machines.feed.clock.drift", "40", "cluster.machines.feed.clock.drift: `40` is no drift: write `40ppm`"),
        ("cluster.machines.feed.clock.drift", "2000ppm", "cluster.machines.feed.clock.drift: 2000ppm: a drift goes"),
        ("cluster.machines.feed.clock.wall.offset", "300ms", "cluster.machines.feed.clock.wall.offset: `{ ahead: 1s }`"),
        ("cluster.clock.drift", "40ppm", "It is a machine's: `cluster.machines.<name>.clock.drift`"),
        ("cluster.clock.horizon", "5", "cluster.clock.horizon: a duration"),
        ("cluster.threads", "{}", "write `cluster: { threads: { seeds: 200 } }`"),
        ("cluster.threads.seed_count", "5", "`cluster.threads.seed_count:` is not a key"),
        ("cluster.links[0].switch", "[feed, dekc]", "cluster.links[0].switch: `dekc` is no port"),
        ("cluster.links[0].latencies", "5us", "cluster.links[0]: unknown field `latencies`"),
        ("cluster.runs", "[]", "`cluster.runs:` is not a key of a cluster"),
        ("cluster.duplicate_identity", "true", "cluster.duplicate_identity: `allowed`"),
    ] {
        let said = refused(path, yaml);
        assert!(said.contains(says), "{path}: {says}\n{said}");
    }
}

/// Machines that the test computes are structs.
#[test]
fn machines_are_declared_as_structs_too() {
    fn many() -> ClusterDecl {
        let names: Vec<String> = (0..5).map(|n| format!("desk{n}")).collect();
        ClusterDecl {
            machines: names
                .iter()
                .map(|n| MachineDecl {
                    world: several::world("env: { LOTS: 1.10 }"),
                    ..MachineDecl::named(n)
                })
                .collect(),
            links: vec![LinkDecl {
                latency: Some("5us".into()),
                ..LinkDecl::switch(names.iter().map(String::as_str))
            }],
            ..ClusterDecl::default()
        }
    }
    each_seed(2, many, |c| {
        let last = c.machine("desk4");
        expect(&last.world().env().var("LOTS")).is("'1.10'");
        expect(&last.address_of("desk0").to_string().as_str()).eq("10.0.0.1");
    });
}

/// A program says that it is ready in a way of its own, here with a file.
#[test]
fn a_test_waits_for_what_a_program_says() {
    several::Cluster::from_yaml(TRIO).each_seed(|c| {
        c.start("feed", "main", |w| {
            w.clock().sleep_by(w.clock().now() + Duration::from_millis(3));
            w.fs().write("/feed.ready", "")
        });
        let feed = c.machine("feed").world();
        expect_eventually(&feed.clock(), || feed.fs().read("/feed.ready").is_ok())
            .eq(true)
            .every(Duration::from_micros(100))
            .within(Duration::from_millis(5));
    });
}

#[test]
fn a_cluster_is_read_from_a_file() {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("trio.yaml");
    fs::write(&path, TRIO).expect("written");
    several::Cluster::from_file(&path).each_seed(|c| {
        expect(&c.names()).is("[feed, desk, idle]");
    });
}

#[test]
#[ignore = "a fixture: it fails on purpose, and the test below runs it in a child process"]
fn a_program_panics_fixture() {
    several::Cluster::from_yaml(TRIO).each_seed(|c| {
        c.start("desk", "main", |_| -> () { panic!("no chain") }).wait();
    });
}

#[test]
#[ignore = "a fixture: it fails on purpose, and the test below runs it in a child process"]
fn a_program_fails_a_check_fixture() {
    several::Cluster::from_yaml(TRIO).each_seed(|c| {
        c.start("desk", "main", |_| {
            expect(&0).eq(1240);
        })
        .wait();
    });
}

/// The steps are stopped as they wait for a socket that a dead program never opened.
#[test]
#[ignore = "a fixture: it fails on purpose, and the test below runs it in a child process"]
fn a_program_panics_and_the_steps_wait_fixture() {
    several::Cluster::from_yaml(TRIO).each_seed(|c| {
        c.start("desk", "main", |_| -> () { panic!("no chain") });
        let feed = c.machine("feed").world();
        feed.threads().park_by(Timestamp::MAX);
    });
}

/// What a program died of is printed once, with its own line, whatever the steps did about it.
#[test]
fn what_a_program_died_of_is_printed_once() {
    for (fixture, what, how) in [
        (
            "a_program_panics_fixture",
            "no chain",
            "the program `desk/main` panicked at tests/runner/runner-tests/tests/world/clusters.rs:",
        ),
        (
            "a_program_fails_a_check_fixture",
            "expected == 1240",
            "the program `desk/main` failed at tests/runner/runner-tests/tests/world/clusters.rs:",
        ),
        (
            "a_program_panics_and_the_steps_wait_fixture",
            "no chain",
            "the program `desk/main` panicked at tests/runner/runner-tests/tests/world/clusters.rs:",
        ),
    ] {
        let mut run = Command::new(env::current_exe().expect("this binary"));
        run.args([&format!("world::clusters::{fixture}"), "--exact", "--ignored", "--nocapture"]);
        for var in ["CLEANTEST_SEED", "CLEANTEST_REPLAY", "RUST_BACKTRACE"] {
            run.env_remove(var);
        }
        let out = run.output().expect("the fixture ran");
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && said.contains(how), "{said}");
        assert_eq!(said.matches(what).count(), 1, "{said}");
        assert!(said.contains(".set(\"cluster.threads.seed\", 0x1_u64)"), "{said}");
    }
}
