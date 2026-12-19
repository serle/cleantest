//! `#[sut]` takes every item `impl Sut` can supply: capabilities (fixed, or probed on the
//! host), a seed key, custom matchers, and the `emitted`, `skip` and `describe` hooks written as
//! ordinary methods of the block.
use std::fs;

use cleantest::{Capability, Detail, Emit, prelude::*, sut};
use serde::Deserialize;

const CX6: Capability = Capability::fixed("cx6", false);
const SHM: Capability = Capability::fixed("shm", true);
const HUGE_1G: Capability = Capability::probed("huge_1g", huge_1g_pool);

/// A host property, discovered at run time (kernel config varies by host).
fn huge_1g_pool() -> bool {
    fs::read_to_string("/sys/kernel/mm/hugepages/hugepages-1048576kB/nr_hugepages").is_ok_and(|n| n.trim() != "0")
}

#[derive(Deserialize, Report)]
#[report(crate = ::cleantest)]
struct Counter {
    n: u32,
    seed: u64,
}

#[sut(crate = ::cleantest, capabilities = [CX6, SHM, HUGE_1G], seed = seed)]
impl Counter {
    #[verb]
    pub fn bump(&mut self) {
        self.n += 1;
    }
    /// A hook, not a verb: it has `Sut::emitted`'s signature.
    fn emitted(&mut self, out: &mut Emit<'_>) {
        if self.n > 1 {
            out.item(&self.n);
        }
    }
    /// A hook, not a verb.
    fn describe(&self, out: Detail<'_>) {
        write!(out, "counter at {}", self.n);
    }
}

#[test]
fn the_attribute_sets_the_consts() {
    let names: Vec<_> = Counter::CAPABILITIES.iter().map(Capability::name).collect();
    assert_eq!(names, ["cx6", "shm", "huge_1g"]);
    assert_eq!(Counter::SEED, Some("seed"));
}

#[test]
fn the_hooks_are_forwarded_not_verbs() {
    let c = Counter { n: 3, seed: 0 };
    let mut d = String::new();
    Sut::describe(&c, &mut d);
    assert_eq!(d, "counter at 3");
    // `describe` is not a step: the step enum has `bump` only.
    let e = Counter::scenario("sut: { n: 0, seed: 0 }\nsteps: [ describe ]")
        .try_run()
        .err()
        .map(|f| f.to_string())
        .unwrap_or_default();
    assert!(e.contains("unknown step `describe`; Counter's steps: bump"), "{e}");
}

#[test]
fn a_capability_the_host_lacks_skips_through_the_ledger() {
    Counter::scenario("sut: { n: 0, seed: 0 }\nrequires: [cx6]\nsteps: [ bump ]\nexpect: { n: 99 }").run();
}

#[test]
fn a_capability_the_host_has_runs() {
    Counter::scenario("sut: { n: 0, seed: 0 }\nrequires: [shm]\nsteps: [ bump ]\nexpect: { n: 1, .. }").run();
}

#[test]
fn a_probed_capability_is_asked_at_run_time() {
    assert_eq!(HUGE_1G.is_present(), huge_1g_pool());
}

#[test]
fn a_scenario_seed_reaches_the_declared_key() {
    Counter::scenario("sut: { n: 0 }\nseed: 42\nsteps: [ bump ]\nexpect: { n: 1, seed: 42 }").run();
    let f = Counter::scenario("sut: { n: 0, seed: 1 }\nseed: 42\nexpect: { n: 0, .. }").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("seed: and sut.seed both set the seed: write it once, as `seed:`");
}

#[test]
#[should_panic(expected = "requires: `dts` is not a capability of this type or a probe of a linked crate; the type has: cx6, shm, huge_1g; the linked probes: ")]
fn a_misspelt_capability_is_a_load_error() {
    Counter::scenario("sut: { n: 0, seed: 0 }\nrequires: [dts]\nsteps: [ bump ]").run();
}

/// A case type: `#[sut]` on an impl with no verb. A scenario builds it and checks `expect:`.
#[derive(Deserialize, Report)]
#[report(crate = ::cleantest)]
struct Resolve {
    kind: String,
    size: u64,
}

#[sut(crate = ::cleantest)]
impl Resolve {}

#[test]
fn an_impl_with_no_verb_is_a_case_type() {
    Resolve::scenario("sut: { kind: huge, size: 2 }\nexpect: { kind: huge, size: 2 }").run();
    let e = Resolve::scenario("sut: { kind: huge, size: 2 }\nsteps: [ grow ]\nexpect: { kind: huge, size: 2 }")
        .try_run()
        .err()
        .map(|f| f.to_string())
        .unwrap_or_default();
    assert!(
        e.contains("`grow`: Resolve's `#[sut]` block marks no method `#[verb]`, so it has no steps (a case type): its scenarios take `sut:` and `expect:`, and no `steps:`"),
        "{e}"
    );
}

/// A type that declares a name a linked crate has a probe of.
#[derive(Deserialize, Report)]
#[report(crate = ::cleantest)]
struct Clash {
    n: u32,
}

#[sut(crate = ::cleantest, capabilities = [RDMA_TOO])]
impl Clash {
    #[verb]
    pub fn bump(&mut self) {
        self.n += 1;
    }
}
const RDMA_TOO: Capability = Capability::fixed("rdma", true);

/// One namespace: a type may not declare a name a linked crate has a probe of.
#[test]
fn a_type_may_not_reuse_a_world_capability() {
    let f = Clash::scenario("sut: { n: 0 }\nrequires: [rdma]\nsteps: [ bump ]").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("requires: `rdma` is both a capability of this type and a probe of a linked crate (`hostcaps` has a probe of that name); a name means one thing: rename the type's");
}

/// One namespace: a probe of a linked crate needs no declaration by the type. The test runs or
/// is skipped as the host decides; it never fails to load.
#[test]
fn a_world_capability_needs_no_declaration() {
    let r = Counter::scenario("sut: { n: 0, seed: 0 }\nrequires: [gpu]\nsteps: [ bump ]\nexpect: { n: 1, .. }").try_run();
    assert!(r.is_ok(), "{r:?}");
}

/// A name no linked crate has a probe of is a load error, which names the linked probes and
/// says how a crate is linked.
#[test]
fn a_probe_of_no_linked_crate_is_a_load_error() {
    let f = Counter::scenario("sut: { n: 0, seed: 0 }\nrequires: [fpga]\nsteps: [ bump ]").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("requires: `fpga` is not a capability of this type or a probe of a linked crate");
    for probe in ["gpu", "rdma", "rxe", "sriov"] {
        expect(&f.split_once("the linked probes: ").map(|(_, list)| list.to_owned()).unwrap_or_default()).contains_substring(probe);
    }
    expect(&f).contains_substring("A crate is linked only if the test names it: write `use <the crate> as _;` in the test file");
}
