//! What the suite does not reach: the faults a scenario arms on a drive, under devlib's own
//! controller and queue pair, and which of a pair's commands each end accounts for.

use core::{cell::RefCell, time::Duration};
use std::{
    collections::BTreeMap,
    ffi::CString,
    sync::{Arc, Mutex},
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use devlib::lease::Leases;
use devlib_spdk::{Answered, Blocks, Completion, Controller, ControllerSpec, Dma, DmaSpec, Drained, Env, QueuePair, QueuePairSpec, Tagged, Within, abi};
use worldports::{Clock as _, World as _};

use crate::support::world_from;

/// The entries the program calls.
#[devlib::table(library = devlib_spdk::Spdk)]
struct Spdk {
    spdk_env_opts_init: _,
    spdk_env_init: _,
    spdk_env_fini: _,
    spdk_env_dpdk_external_init: _,
    spdk_env_dpdk_post_init: _,
    spdk_env_dpdk_post_fini: _,
    spdk_zmalloc: _,
    spdk_free: _,
    spdk_nvme_transport_id_parse: _,
    spdk_nvme_connect: _,
    spdk_nvme_detach: _,
    spdk_nvme_ctrlr_get_ns: _,
    spdk_nvme_ctrlr_alloc_io_qpair: _,
    spdk_nvme_ctrlr_free_io_qpair: _,
    spdk_nvme_ctrlr_reset: _,
    spdk_nvme_ctrlr_cmd_admin_raw: _,
    spdk_nvme_ctrlr_process_admin_completions: _,
    spdk_nvme_qpair_get_id: _,
    spdk_nvme_qpair_process_completions: _,
    spdk_nvme_ns_cmd_read: _,
}

pub(super) const READS: usize = 8;
/// Longer than a command takes, and shorter than the drain waits.
const SOON: Duration = Duration::from_millis(1);
const DEADLINE: Duration = Duration::from_millis(5);
/// On the bus, and behind a target.
const BUS: &str = "trtype:PCIe traddr:0000:41:00.0";
pub(super) const FAR: &str = "trtype:TCP adrfam:IPv4 traddr:127.0.0.1 trsvcid:4420 subnqn:nqn.2016-06.io.spdk:one";

/// What became of eight reads, polled for a while and then drained.
pub(super) struct Seen {
    /// The status type and code each read ended with, as the handler was told.
    pub(super) ends: BTreeMap<usize, (u32, u8)>,
    /// How many had ended when the drain began.
    before: usize,
    pub(super) drained: Drained,
    /// Whether the controller could be detached, its pair gone.
    pub(super) detached: bool,
}

pub(super) fn eight_reads(w: &SimWorld, at: &str) -> Seen {
    let s = Spdk::resolve(w).expect("the world has SPDK");
    let mut opts = abi::spdk_env_opts::sized();
    // SAFETY: the structure is zeros with its size set.
    unsafe { s.spdk_env_opts_init(&raw mut opts) };
    (opts.name, opts.core_mask, opts.shm_id) = (c"reads".as_ptr(), c"0x1".as_ptr(), -1);
    (opts.mem_size, opts.no_huge, opts.no_pci) = (256, true, at != BUS);
    // SAFETY: the options came from the library, and each string lives for the process.
    let env = unsafe { Env::init(&s, &opts) }.expect("it starts");
    let words = CString::new(at).expect("no zero byte");
    let mut trid = abi::spdk_nvme_transport_id::default();
    // SAFETY: a place for the id, and a C string.
    assert_eq!(unsafe { s.spdk_nvme_transport_id_parse(&raw mut trid, words.as_ptr()) }, 0);
    // SAFETY: the env layer is started in this world.
    let ctrlr = unsafe { Controller::new(&s, &env, ControllerSpec { trid: &trid, opts: None }) }.expect("the drive is there");
    // SAFETY: the controller is attached.
    let ns = unsafe { s.spdk_nvme_ctrlr_get_ns(ctrlr.as_ptr(), 1) };

    let ends = RefCell::new(BTreeMap::new());
    let mut done = |lent: Tagged<Dma<SimWorld>, usize>, cpl: Completion, _: &mut Within<'_, _, _, READS>| {
        let status = cpl.status();
        assert_eq!(ends.borrow_mut().insert(lent.tag, (status.sct().0, status.sc())), None, "a read ends once");
    };
    let spec = QueuePairSpec { controller: &ctrlr, opts: None };
    // SAFETY: this thread alone uses the pair, and only through this value.
    let pair = unsafe { QueuePair::new(&s, spec, Leases::<Tagged<Dma<SimWorld>, usize>, READS, Completion>::new()) };
    let mut pair = pair.unwrap_or_else(|_| panic!("a pair"));
    for tag in 0..READS {
        let page = DmaSpec { len: 4096, align: 4096, node: None };
        // SAFETY: the env layer is started.
        let part = unsafe { Dma::new(&s, page) }.expect("memory");
        let blocks = Blocks { ns, lba: 0, count: 8, flags: 0 };
        // SAFETY: the namespace is the controller's, and the buffer is 8 of its blocks.
        unsafe { pair.read(&s, blocks, Tagged { part, tag }, &mut done) }.unwrap_or_else(|_| panic!("a read is taken"));
    }
    let until = w.clock().now() + SOON;
    while w.clock().now() < until {
        // SAFETY: the pair is live and this thread's.
        let _ = unsafe { pair.poll(&s, 0, &mut done) };
        w.clock().sleep_by(w.clock().now() + Duration::from_micros(20));
    }
    let before = ends.borrow().len();
    // SAFETY: nothing else uses the controller.
    let drained = unsafe { pair.drain(&s, DEADLINE, &mut done) };
    let detached = ctrlr.detach().is_ok();
    drop(env);
    Seen {
        ends: ends.into_inner(),
        before,
        drained,
        detached,
    }
}

/// Runs the reads on eight schedules, with `faults` armed.
#[track_caller]
fn runs(at: &'static str, faults: &str, name: &str) -> Vec<Seen> {
    let world = format!("{}faults: {{ {faults} }}", super::WORLD);
    let one = |seed| {
        let out = Arc::new(Mutex::new(None));
        let put = Arc::clone(&out);
        let ran = world_from(&world, name).run_scheduled(&RunSettings::seeded(seed), move |w| {
            *put.lock().expect("not poisoned") = Some(eight_reads(&w, at));
        });
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
        out.lock().expect("not poisoned").take().expect("the program answered")
    };
    (1..=8).map(one).collect()
}

pub(super) const DONE: (u32, u8) = (0, 0);

#[test]
fn reads_that_ended_leave_a_drain_nothing() {
    for (at, name) in [(BUS, "drain-bus"), (FAR, "drain-far")] {
        for seen in runs(at, "", name) {
            assert_eq!((seen.before, seen.drained.leaked, seen.detached), (READS, 0, true));
            assert!(seen.ends.values().all(|end| *end == DONE), "{:?}", seen.ends);
            let answer = (at == BUS).then_some(Answered::Done);
            assert_eq!((seen.drained.delete_sq, seen.drained.delete_cq, seen.drained.reset), (answer, answer, None));
        }
    }
}

#[test]
fn a_failed_read_ends_with_the_drives_status() {
    for seen in runs(BUS, "nvme0.io: { nth: 3, status: { sct: 2, sc: 0x81 } }", "io-fails") {
        let wrong: Vec<_> = seen.ends.iter().filter(|(_, end)| **end != DONE).collect();
        assert_eq!(wrong, [(&2, &(2, 0x81))]);
    }
}

#[test]
fn a_delayed_read_ends_in_the_drain() {
    for seen in runs(BUS, "nvme0.io: { nth: 1, delay: 3ms }", "io-late") {
        assert_eq!((seen.before, seen.ends.len(), seen.drained.leaked), (READS - 1, READS, 0));
        assert!([DONE, (0, 0x08)].contains(&seen.ends[&0]), "done, or aborted as its queue went: {:?}", seen.ends[&0]);
    }
}

#[test]
fn an_unanswered_drain_resets_the_controller_and_gives_everything_back() {
    let faults = "nvme0.io: { nth: 1, delay: 1s }, nvme0.admin: { nth: 1, lose: true }";
    for seen in runs(BUS, faults, "drain-resets") {
        assert_eq!(seen.drained.delete_sq, Some(Answered::Unanswered));
        assert!(matches!(seen.drained.reset, Some(Ok(_))), "{:?}", seen.drained);
        assert_eq!((seen.before, seen.ends.len(), seen.drained.leaked, seen.detached), (READS - 1, READS, 0, true));
        assert_eq!(seen.ends[&0], (0, 0x07));
    }
}

#[test]
fn a_drain_whose_reset_fails_keeps_what_the_drive_may_still_write() {
    let faults = "nvme0.io: { nth: 1, delay: 1s }, nvme0.admin: { nth: 1, lose: true }, nvme0.reset: { nth: 1, stuck: true }";
    for seen in runs(BUS, faults, "drain-keeps") {
        assert_eq!(seen.drained.reset, Some(Err(-libc::EIO)), "the library gives no reason");
        assert_eq!((seen.ends.len(), seen.drained.leaked, seen.detached), (READS - 1, 1, false));
    }
}

#[test]
fn a_target_that_dies_gives_every_read_back() {
    for seen in runs(FAR, "far0.io: { nth: 4, remove: true }", "target-dies") {
        assert_eq!((seen.ends.len(), seen.drained.leaked, seen.detached), (READS, 0, true));
        assert!(seen.ends.values().any(|end| *end == (0, 0x08)), "{:?}", seen.ends);
    }
}
