//! What is reserved or refused now so that the later world is additive: each fails here, so a
//! new version gives it a meaning without breaking a test that passes today.

// ---- A declined call the host model may answer is never taken; one always declined is.
use std::convert::Infallible;

use cleantest::{Capability, Journal, Sut, prelude::*, sut};
use programs::watchlist::Watchlist;
use serde::Deserialize;
use worldports::{LiveStore, PageSize, Shm, ShmRegion, Signal, Store, StoreError, Table, World, prelude::*};

use crate::support::caught;

#[test]
fn expect_declined_may_not_name_a_call_of_the_host_model() {
    for pat in [
        "{ part: os, call: ioctl 3 PAGEMAP_SCAN, .. }",
        "{ part: os, call: { $starts_with: io_uring }, .. }",
        "{ part: fs, call: read /proc/meminfo, .. }",
        "{ part: fs, call: { $contains_substring: /sys/kernel }, .. }",
        "{ call: read_to_string /dev/nvidia0, .. }",
    ] {
        let f = Watchlist::scenario(&format!("sut: {{ capacity: 1 }}\nexpect_declined: [ {pat} ]")).try_run().unwrap_err().to_string();
        expect(&f).contains_substring("expect_declined[0]: this call may not be expected to be declined");
    }
}

#[test]
fn expect_declined_may_name_a_call_that_is_always_declined() {
    for pat in [
        "{ part: os, .. }",
        "{ part: os, call: kill 1 STOP, .. }",
        "{ part: quotes, call: 'call \"/proc/meminfo\"', .. }",
        "{ part: loader, call: open libcuda.so.1, .. }",
    ] {
        let f = Watchlist::scenario(&format!("sut: {{ capacity: 1 }}\nexpect_declined: [ {pat} ]")).try_run().map_err(|e| e.to_string());
        expect(&f.is_err_and(|f| f.contains("may not be expected to be declined"))).eq(false);
    }
}

#[test]
fn a_scenarios_expect_declined_takes_a_stop_signal_aimed_at_a_participant() {
    let s = Scenario::from_yaml("world: { clock: { at: 0 } }");
    let w = s.world();
    let _ = caught(|| {
        let _ = w.signals().kill(w.os().getpid(), Signal::STOP);
    });
    s.expect_declined().len(1);
}

#[test]
fn a_worlds_take_declined_takes_a_stop_signal_aimed_at_a_participant() {
    let w = SimWorld::new();
    let _ = caught(|| {
        let _ = w.signals().kill(w.os().getpid(), Signal::STOP);
    });
    let taken = w.take_declined();
    expect(&taken.len()).eq(1);
    expect(&taken[0].part()).eq("os");
    expect(&taken[0].call()).starts_with("kill ");
}

// ---- A region alive at the world's end is a leak.

#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn a_region_alive_at_the_worlds_end_is_a_leak() {
    let mut kept = None;
    let end = caught(|| {
        let w = SimWorld::new();
        kept = Some(w.shm().create("orders", 4096, PageSize::Base).expect("a region"));
        drop(w);
    });
    expect(&end).contains_substring("region `orders` is still mapped when its world ends (a leak): drop it before the test ends");
    // Dropped after the end: written to the evidence, never a second failure.
    drop(kept);
}

#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn a_region_dropped_before_the_end_is_no_leak() {
    let w = SimWorld::new();
    let r = w.shm().create("orders", 4096, PageSize::Base).expect("a region");
    expect(&r.len()).eq(4096);
    drop(r);
    expect(&w.journal().lines()).eq(vec!["shm.create orders 4096B Base @0s".to_owned(), "shm.unmap orders @0s".to_owned()]);
}

// ---- `log` and `metric` are the world's part names.

#[test]
fn journal_record_refuses_the_worlds_log_and_metric_parts() {
    let w = SimWorld::new();
    let j: Journal = w.journal();
    for part in ["log", "metric"] {
        let m = caught(|| j.record(part, "error", &"upstream reset"));
        expect(&m).eq(format!(
            "Journal::record: the part name `{part}` is reserved: the world keeps `log` and `metric`; record under your adapter's own name"
        ));
    }
    j.record("tracing", "error", &"upstream reset");
    expect(&w.journal().lines()).eq(vec!["tracing.error \"upstream reset\" @0s".to_owned()]);
}

// ---- The names the world keeps for its own capabilities are reserved.

#[derive(Deserialize, Report)]
#[report(crate = ::cleantest)]
struct Rack {
    n: u32,
}
const DOCKER: Capability = Capability::probed("docker", || true);
#[sut(crate = ::cleantest, capabilities = [DOCKER])]
impl Rack {
    #[verb]
    pub fn bump(&mut self) {
        self.n += 1;
    }
}
#[derive(Deserialize, Report)]
#[report(crate = ::cleantest)]
struct Mount {
    n: u32,
}
const EXT4: Capability = Capability::probed("world.real_mount.ext4", || true);
#[sut(crate = ::cleantest, capabilities = [EXT4])]
impl Mount {
    #[verb]
    pub fn bump(&mut self) {
        self.n += 1;
    }
}

#[test]
fn a_type_may_not_declare_a_later_built_in_capability() {
    let f = Rack::scenario("sut: { n: 0 }\nsteps: [ bump ]").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("the type's capabilities: `docker` is a name the world keeps (the Docker runner), and cleantest has no probe for it");
    let f = Mount::scenario("sut: { n: 0 }\nsteps: [ bump ]").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("`world.real_mount.ext4` is a name the world keeps (a real ext4 mount under a declared path), and cleantest has no probe for it");
}

#[test]
fn a_scenario_may_not_require_a_later_built_in_capability() {
    for (n, why) in [
        ("mig", "`mig` is a name the world keeps (a GPU's MIG partitions)"),
        ("world.docker", "`world.docker` is a name the world keeps (the Docker runner), and cleantest has no probe for it"),
        ("world.nvme", "`world.nvme`: a capability under `world.`"),
    ] {
        let f = Watchlist::scenario(&format!("sut: {{ capacity: 1 }}\nrequires: [{n}]")).try_run().unwrap_err().to_string();
        expect(&f).contains_substring(&format!("requires: {why}"));
    }
}

// ---- `logs`, `metrics` and `allocs` are the world's check names.

#[test]
fn the_worlds_check_names_are_reserved() {
    for n in ["logs", "metrics", "allocs"] {
        let m = caught(|| {
            let _s = Scenario::from_yaml(&format!("checks: {{ {n}: 1 }}"));
        });
        expect(&m).contains_substring(&format!("checks.{n}: the name is reserved"));
    }
}

// ---- One verb per entry; `allocs:` reserved.

#[test]
fn a_key_beside_a_verb_that_is_not_a_step_key_is_a_load_error() {
    let f = Watchlist::scenario("sut: { capacity: 2 }\nsteps:\n  - add: 5000\n    oot: [5000]").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("steps[0] `add`: `oot:` beside it is not a key of a step; a step is one verb, with `out:`, `expect_error:`, `as:`, `eventually:`, `consistently:` beside it");
}

#[test]
fn allocs_is_reserved_as_a_key_and_a_verb() {
    for e in ["{ add: 5000, allocs: 0 }", "allocs"] {
        let f = Watchlist::scenario(&format!("sut: {{ capacity: 2 }}\nsteps: [ {e} ]")).try_run().unwrap_err().to_string();
        expect(&f).contains_substring("steps[0] `allocs:` is reserved, as a key and as a verb (it would name a count of allocations");
    }
}

// ---- The reserved families of steps, whatever the type's verbs.

/// A hand `Sut` with no verb list, whose steps would take a name of each reserved family.
#[derive(Deserialize, Report, Default)]
#[report(crate = ::cleantest)]
struct Kids {
    n: u32,
}
#[derive(Deserialize)]
enum KidStep {
    #[serde(
        rename = "child.spawn",
        alias = "clock.drift",
        alias = "device.lose",
        alias = "disk.fill",
        alias = "link.down",
        alias = "machine.crash",
        alias = "network.partition",
        alias = "port.close",
        alias = "process.exit",
        alias = "program.kill",
        alias = "service.restart",
        alias = "thread.park"
    )]
    Spawn(u32),
}
impl Sut for Kids {
    type Step = KidStep;
    type Refusal = Infallible;
    fn apply(&mut self, step: &KidStep) -> Result<(), Self::Refusal> {
        let KidStep::Spawn(n) = step;
        self.n += n;
        Ok(())
    }
}

/// A step of each reserved family, with what its message says the family is for.
const RESERVED: [(&str, &str); 12] = [
    ("child.spawn", "the world's children"),
    ("clock.drift", "the scenario's clock, whose one step is `clock.advance:`"),
    ("device.lose", "the machine's cards"),
    ("disk.fill", "the machine's disks"),
    ("link.down", "the links between a cluster's machines"),
    ("machine.crash", "the world's machine"),
    ("network.partition", "the world's simulated network"),
    ("port.close", "the world's simulated network"),
    ("process.exit", "the machine's processes"),
    ("program.kill", "the programs of a cluster"),
    ("service.restart", "the world's services"),
    ("thread.park", "a process's threads"),
];

#[test]
fn a_hand_sut_cannot_take_a_step_of_a_reserved_family() {
    for (step, what) in RESERVED {
        let f = Kids::scenario(&format!("sut: {{ n: 0 }}\nsteps: [ {step}: 2 ]")).try_run().unwrap_err().to_string();
        let (family, _) = step.split_once('.').expect("a dotted step");
        expect(&f).contains_substring(&format!("steps[0]: `{step}` is reserved: the `{family}.` steps are for {what}, and no type's verb may take them"));
    }
}

#[test]
fn a_test_in_code_cannot_take_a_step_of_a_reserved_family_either() {
    for (step, _) in RESERVED {
        let m = caught(|| {
            let _s = Scenario::from_yaml(&format!("steps: [ {step} ]"));
        });
        expect(&m).contains_substring(&format!("`{step}` is reserved"));
    }
}

// ---- A parent variable in `world.env` is refused.

#[test]
fn a_parent_variable_in_a_world_env_value_is_a_load_error() {
    let m = caught(|| {
        let _s = Scenario::from_yaml("world: { env: { LIB: \"${env.HOME}/libfx.so\" } }");
    });
    expect(&m).contains_substring("world.env.LIB: cleantest replaces no `${env.NAME}` in a value");
}

// ---- A declined call reports its participant.

#[test]
fn a_declined_call_reports_its_participant() {
    let s = Scenario::from_yaml("world: { clock: { at: 0 } }");
    let ep = s.world().store(Positions, "redis://10.0.0.9");
    let _ = caught(|| {
        let _ = pollster::block_on(Store::get(&ep, &"SPX".to_owned()));
    });
    s.expect_declined().is("[ { part: positions, call: { $starts_with: get }, participant: sut, .. } ]");
}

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

// ---- A string with leading or trailing spaces is quoted on both sides.

#[test]
fn an_actual_with_leading_spaces_is_quoted() {
    let m = caught(|| {
        expect(&"  gamma 2.17".to_owned()).eq("  gamma 2.18");
    });
    expect(&m).contains_substring("expected == '  gamma 2.18', got '  gamma 2.17'");
}
