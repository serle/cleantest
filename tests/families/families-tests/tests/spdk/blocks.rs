//! devlib's own block queue over a bdev of a simulated drive, while the drive fails.

use core::{
    cell::{Cell, RefCell},
    ffi::{c_int, c_void},
    ptr::{self, NonNull},
    time::Duration,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use devlib::lease::{Leases, Ledger};
use devlib_spdk::{BdevDesc, BdevDescSpec, BlockQueue, Dma, DmaSpec, Env, IoChannel, IoChannelSpec, Span, Tagged, WithinThread, abi};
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
    spdk_thread_lib_init: _,
    spdk_thread_lib_fini: _,
    spdk_thread_create: _,
    spdk_thread_exit: _,
    spdk_thread_is_exited: _,
    spdk_thread_destroy: _,
    spdk_thread_poll: _,
    spdk_set_thread: _,
    spdk_get_thread: _,
    spdk_subsystem_init: _,
    spdk_subsystem_load_config: _,
    spdk_subsystem_fini: _,
    spdk_rpc_set_state: _,
    spdk_bdev_open_ext: _,
    spdk_bdev_close: _,
    spdk_bdev_get_io_channel: _,
    spdk_put_io_channel: _,
    spdk_bdev_read_blocks: _,
    spdk_bdev_free_io: _,
}

type Lent = Tagged<Dma<SimWorld>, usize>;

const READS: usize = 8;
const SOON: Duration = Duration::from_millis(1);
const DRIVE: &str = r#"{"subsystems":[{"subsystem":"bdev","config":[
    {"method":"bdev_nvme_attach_controller","params":{"name":"Drive","trtype":"PCIe","traddr":"0000:41:00.0"}}]}]}"#;

unsafe extern "C" fn told(code: c_int, context: *mut c_void) {
    // SAFETY: each call passes a cell that outlives the wait for it.
    unsafe { &*context.cast::<Cell<Option<c_int>>>() }.set(Some(code));
}

unsafe extern "C" fn stopped(context: *mut c_void) {
    // SAFETY: as `told`.
    unsafe { told(0, context) };
}

unsafe extern "C" fn no_event(kind: abi::spdk_bdev_event_type, _: *mut abi::spdk_bdev, _: *mut c_void) {
    panic!("the bdev is closed before it goes: {kind:?}");
}

/// Gives a closure the handler's signature.
fn handler<F: FnMut(Lent, bool, &mut WithinThread<'_, SimWorld, Lent, READS>)>(f: F) -> F {
    f
}

/// What became of eight reads, polled for a while before the queue's close.
struct Seen {
    ends: BTreeMap<usize, bool>,
    before: usize,
    ledger: Ledger,
}

fn eight_reads(w: &SimWorld) -> Seen {
    let s = Spdk::resolve(w).expect("the world has SPDK");
    let mut opts = abi::spdk_env_opts::sized();
    // SAFETY: the structure is zeros with its size set.
    unsafe { s.spdk_env_opts_init(&raw mut opts) };
    (opts.name, opts.core_mask, opts.shm_id) = (c"blocks".as_ptr(), c"0x1".as_ptr(), -1);
    (opts.mem_size, opts.no_huge) = (256, true);
    // SAFETY: the options came from the library, and each string lives for the process.
    let env = unsafe { Env::init(&s, &opts) }.expect("it starts");
    // SAFETY: the env layer is started.
    assert_eq!(unsafe { s.spdk_thread_lib_init(None, 0) }, 0);
    // SAFETY: no name, and any core.
    let thread = unsafe { s.spdk_thread_create(ptr::null(), ptr::null()) };
    // SAFETY: the thread is live.
    unsafe { s.spdk_set_thread(thread) };
    let wait = |answer: &Cell<Option<c_int>>| {
        while answer.get().is_none() {
            // SAFETY: the thread is live, and polled here alone.
            unsafe { s.spdk_thread_poll(thread, 0, 0) };
        }
        assert_eq!(answer.take(), Some(0));
    };
    let answer = Cell::new(None);
    let context = ptr::from_ref(&answer).cast_mut().cast::<c_void>();
    // SAFETY: the first thread is current, and the cell outlives each wait.
    unsafe { s.spdk_subsystem_init(told, context) };
    wait(&answer);
    // SAFETY: no configuration is being loaded.
    unsafe { s.spdk_rpc_set_state(abi::SPDK_RPC_RUNTIME) };
    let mut text = DRIVE.as_bytes().to_vec();
    let size = isize::try_from(text.len()).expect("short");
    // SAFETY: as the start; the text is copied by the call.
    unsafe { s.spdk_subsystem_load_config(text.as_mut_ptr().cast(), size, told, context, true) };
    wait(&answer);

    let spec = BdevDescSpec {
        name: c"Driven1",
        write: false,
        event: no_event,
        ctx: ptr::null_mut(),
    };
    // SAFETY: the subsystems are started, and the thread stays current.
    let desc = unsafe { BdevDesc::new(&s, spec) }.expect("the drive's bdev");
    // SAFETY: as above.
    let channel = unsafe { IoChannel::new(&s, IoChannelSpec { desc: &desc }) }.expect("a channel");
    let ends = RefCell::new(BTreeMap::new());
    let mut done = handler(|lent, ok, _| {
        assert_eq!(ends.borrow_mut().insert(lent.tag, ok), None, "a read ends once");
    });
    // SAFETY: the thread is current until the queue is closed, and polled through it alone.
    let mut queue = unsafe { BlockQueue::new(&s, NonNull::new(thread).expect("a thread"), Leases::<Lent, READS, bool>::new()) };
    for tag in 0..READS {
        let page = DmaSpec { len: 4096, align: 4096, node: None };
        // SAFETY: the env layer is started.
        let part = unsafe { Dma::new(&s, page) }.expect("memory");
        // SAFETY: the channel is the thread's, and the buffer is 8 blocks.
        unsafe { queue.read(&s, &channel, Span { offset: 0, count: 8 }, Tagged { part, tag }, &mut done) }.expect("a read is taken");
    }
    let until = w.clock().now() + SOON;
    while w.clock().now() < until {
        // SAFETY: the thread is current, and nothing else is due on it.
        unsafe { queue.poll(&s, 0, &mut done) };
        w.clock().sleep_by(w.clock().now() + Duration::from_micros(20));
    }
    let before = ends.borrow().len();
    let ledger = queue.close(&mut done);
    drop(channel);
    drop(desc);

    // SAFETY: as the start.
    unsafe { s.spdk_subsystem_fini(stopped, context) };
    wait(&answer);
    // SAFETY: the thread is the current one.
    unsafe { s.spdk_thread_exit(thread) };
    // SAFETY: the thread is live.
    while !unsafe { s.spdk_thread_is_exited(thread) } {
        // SAFETY: as above.
        unsafe { s.spdk_thread_poll(thread, 0, 0) };
    }
    // SAFETY: it has exited.
    unsafe { s.spdk_thread_destroy(thread) };
    // SAFETY: no thread is left.
    unsafe { s.spdk_thread_lib_fini() };
    drop(env);
    Seen {
        ends: ends.into_inner(),
        before,
        ledger,
    }
}

/// Runs the reads on eight schedules, with `faults` armed.
#[track_caller]
fn runs(faults: &str, name: &str) -> Vec<Seen> {
    let world = format!("{}faults: {{ {faults} }}", super::WORLD);
    let one = |seed| {
        let out = Arc::new(Mutex::new(None));
        let put = Arc::clone(&out);
        let ran = world_from(&world, name).run_scheduled(&RunSettings::seeded(seed), move |w| {
            *put.lock().expect("not poisoned") = Some(eight_reads(&w));
        });
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
        out.lock().expect("not poisoned").take().expect("the program answered")
    };
    (1..=8).map(one).collect()
}

#[test]
fn a_failed_read_is_told_to_its_own_request_alone() {
    for seen in runs("nvme0.io: { nth: 3, status: { sct: 2, sc: 0x81 } }", "blocks-fail") {
        assert_eq!(seen.before, READS);
        let wrong: Vec<_> = seen.ends.iter().filter(|(_, ok)| !**ok).map(|(tag, _)| *tag).collect();
        assert_eq!(wrong, [2]);
    }
}

#[test]
fn the_close_waits_for_a_late_read() {
    for seen in runs("nvme0.io: { nth: 1, delay: 3ms }", "blocks-late") {
        assert_eq!((seen.before, seen.ends.len()), (READS - 1, READS));
        assert!(seen.ends.values().all(|ok| *ok), "{:?}", seen.ends);
        assert_eq!(seen.ledger.abandoned, 0, "{:?}", seen.ledger);
    }
}
