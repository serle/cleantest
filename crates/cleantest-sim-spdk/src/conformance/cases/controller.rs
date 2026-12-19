//! A controller found, attached and detached, and what it says of itself.

use core::{
    cell::{Cell, RefCell},
    ffi::c_void,
    mem::size_of,
    ptr,
};

use cleantest_conformance::{Armed, Stop};
use devlib_spdk::abi;

use crate::conformance::{
    attached::{Attached, PATIENCE, connect, transport_id},
    bench::{Bench, require, same},
    rig::Controller,
};

/// The options a program starts from, whole, and those of a caller that knows fewer.
pub(super) fn options<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let spdk = &on.bench.spdk;
    let mut opts = abi::spdk_nvme_ctrlr_opts::default();
    let size = size_of::<abi::spdk_nvme_ctrlr_opts>();
    // SAFETY: a place of the size beside it.
    unsafe { spdk.spdk_nvme_ctrlr_get_default_ctrlr_opts(&raw mut opts, size) };
    same("the size", opts.opts_size, size)?;
    same(
        "the queues",
        (opts.num_io_queues, opts.io_queue_size, opts.io_queue_requests, opts.admin_queue_size),
        (1024, 256, 512, 32),
    )?;
    same(
        "the times",
        (opts.keep_alive_timeout_ms, opts.admin_timeout_ms, opts.fabrics_connect_timeout_us),
        (10_000, 30_000, 500_000),
    )?;
    same("the retries", opts.transport_retry_count, 4)?;
    let name: Vec<u8> = opts.hostnqn.iter().map(|c| c.cast_unsigned()).take_while(|b| *b != 0).collect();
    require(name.starts_with(b"nqn.2014-08.org.nvmexpress:uuid:") && name.len() == 68, || {
        format!("the host's name: {}", String::from_utf8_lossy(&name))
    })?;

    let mut few = abi::spdk_nvme_ctrlr_opts {
        io_queue_requests: 77,
        ..abi::spdk_nvme_ctrlr_opts::default()
    };
    // SAFETY: a place of more than this size.
    unsafe { spdk.spdk_nvme_ctrlr_get_default_ctrlr_opts(&raw mut few, core::mem::offset_of!(abi::spdk_nvme_ctrlr_opts, io_queue_requests)) };
    same("a shorter structure", (few.io_queue_size, few.io_queue_requests), (256, 77))
}

/// Where there is no controller nothing attaches.
pub(super) fn nowhere<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let mut places = vec![("a device that is not there", "trtype:PCIe traddr:0000:ff:1f.7".to_owned())];
    if !on.is_on_the_bus() {
        places.push((
            "a port nobody listens on",
            "trtype:TCP adrfam:IPv4 traddr:127.0.0.1 trsvcid:1 subnqn:nqn.2016-06.io.spdk:none".to_owned(),
        ));
        let words = on.rig.at.rsplit_once("subnqn:").map_or("", |(place, _)| place);
        places.push(("a subsystem the target has not", format!("{words}subnqn:nqn.2016-06.io.spdk:none")));
    }
    for (what, words) in places {
        let trid = transport_id(on.bench, &words)?;
        require(connect(on.bench, &trid).is_none(), || format!("{what} attaches"))?;
    }
    Ok(())
}

/// A second attach of a controller over TCP answers the same one, and each is detached; one of a
/// drive on the bus is refused. The first stays in both.
pub(super) fn again<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let spdk = &on.bench.spdk;
    let other = connect(on.bench, &on.trid);
    let found = Found::taking();
    let probed = look(on.bench, &on.trid, &found);
    if on.is_on_the_bus() {
        same("a second attach", other, None)?;
        same("a probe", (probed, found.asked.get()), (-1, 0))?;
    } else {
        same("a second attach", other, Some(on.ctrlr))?;
        same("a probe", (probed, found.asked.get(), found.attached.take()), (0, 1, vec![on.ctrlr.as_ptr()]))?;
        // SAFETY: attached three times, and the first attach stays.
        same("a detach of one attach", unsafe { spdk.spdk_nvme_detach(on.ctrlr.as_ptr()) }, 0)?;
        let mut context = ptr::null_mut();
        // SAFETY: as above.
        let code = unsafe { spdk.spdk_nvme_detach_async(on.ctrlr.as_ptr(), &raw mut context) };
        same("a detach in steps, of one attach", (code, context.is_null()), (0, true))?;
    }
    let queue = on.queue(16, 16)?;
    let memory = on.memory(4096)?;
    same("a read after it", queue.read_now(0, 1, memory.at(0))?, (0, 0))
}

/// What the probe's callbacks share.
#[derive(Default)]
struct Found {
    takes: Cell<bool>,
    asked: Cell<u32>,
    attached: RefCell<Vec<*mut abi::spdk_nvme_ctrlr>>,
}

impl Found {
    fn taking() -> Self {
        Self {
            takes: Cell::new(true),
            ..Self::default()
        }
    }
}

/// Probes `trid`: what the library answers.
fn look<A: Armed>(bench: &Bench<'_, A>, trid: &abi::spdk_nvme_transport_id, found: &Found) -> i32 {
    // SAFETY: `found` outlives the call, and no callback is kept past it: no removal is asked.
    unsafe { bench.spdk.spdk_nvme_probe(trid, ptr::from_ref(found).cast_mut().cast(), Some(ask), Some(attached), None) }
}

/// # Safety
///
/// `found` is a [`Found`] that lives.
unsafe extern "C" fn ask(found: *mut c_void, _: *const abi::spdk_nvme_transport_id, _: *mut abi::spdk_nvme_ctrlr_opts) -> bool {
    // SAFETY: by the contract.
    let found = unsafe { &*found.cast::<Found>() };
    found.asked.set(found.asked.get() + 1);
    found.takes.get()
}

/// # Safety
///
/// As [`ask`].
unsafe extern "C" fn attached(found: *mut c_void, _: *const abi::spdk_nvme_transport_id, ctrlr: *mut abi::spdk_nvme_ctrlr, _: *const abi::spdk_nvme_ctrlr_opts) {
    // SAFETY: by the contract.
    let found = unsafe { &*found.cast::<Found>() };
    found.attached.borrow_mut().push(ctrlr);
}

/// A probe of an address asks of the controller there: one the program does not take is the
/// probe's failure, and one it takes is attached. Asked by way of the discovery subsystem, taking
/// none is no failure. A detach in steps ends with a poll that answers 0.
pub(crate) fn probe<A: Armed>(bench: &Bench<'_, A>, rig: &Controller) -> Result<(), Stop> {
    let trid = transport_id(bench, &rig.at)?;
    let found = Found::default();
    same("a probe that takes nothing", (look(bench, &trid, &found), found.asked.get(), found.attached.borrow().len()), (-1, 1, 0))?;
    if let Some((place, _)) = rig.at.rsplit_once("subnqn:") {
        let discovery = transport_id(bench, &format!("{place}subnqn:nqn.2014-08.org.nvmexpress.discovery"))?;
        let found = Found::default();
        same("one by discovery", (look(bench, &discovery, &found), found.asked.get(), found.attached.borrow().len()), (0, 1, 0))?;
    }
    found.takes.set(true);
    same("a probe", (look(bench, &trid, &found), found.asked.get()), (0, 2))?;
    let attached = found.attached.take();
    let &[ctrlr] = attached.as_slice() else {
        return Err(Stop::Failed(format!("attached {attached:?}")));
    };
    let mut context = ptr::null_mut();
    // SAFETY: attached once, by the probe, and not used again.
    let code = unsafe { bench.spdk.spdk_nvme_detach_async(ctrlr, &raw mut context) };
    same("its detach", (code, context.is_null()), (0, false))?;
    let polled = bench.poll(PATIENCE, || {
        // SAFETY: the context of a detach that is not over.
        let code = unsafe { bench.spdk.spdk_nvme_detach_poll_async(context) };
        (code != -libc::EAGAIN).then_some(code)
    });
    same("the end of it", polled, Some(0))
}

/// A field of plain letters, its blanks left out.
fn letters(field: &[i8]) -> String {
    let bytes: Vec<u8> = field.iter().map(|c| c.cast_unsigned()).collect();
    String::from_utf8_lossy(&bytes).trim_end().to_owned()
}

/// What the controller and its namespace say is one story.
pub(super) fn facts<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let (spdk, c, ns) = (&on.bench.spdk, on.ctrlr.as_ptr(), on.ns);
    // SAFETY: an attached controller.
    let data = unsafe { spdk.spdk_nvme_ctrlr_get_data(c) };
    // SAFETY: its data, which lives as long as it does.
    let data = unsafe { &*data };
    same("the serial number", letters(&{ data.sn }), on.rig.serial.clone())?;
    // SAFETY: an attached controller.
    let first = unsafe { spdk.spdk_nvme_ctrlr_get_first_active_ns(c) };
    // SAFETY: as above.
    let next = unsafe { spdk.spdk_nvme_ctrlr_get_next_active_ns(c, first) };
    same("the namespaces", (first, next), (1, 0))?;
    for id in [0, 99] {
        // SAFETY: as above.
        require(unsafe { spdk.spdk_nvme_ctrlr_get_ns(c, id) }.is_null(), || format!("a namespace {id}"))?;
    }
    // SAFETY: the controller's namespace.
    let id = unsafe { spdk.spdk_nvme_ns_get_id(ns) };
    // SAFETY: as above.
    let block = unsafe { spdk.spdk_nvme_ns_get_sector_size(ns) };
    // SAFETY: as above.
    let blocks = unsafe { spdk.spdk_nvme_ns_get_num_sectors(ns) };
    same("the namespace", (id, block, blocks), (1, on.rig.block_size, on.rig.blocks))?;
    // SAFETY: as above.
    let most = unsafe { spdk.spdk_nvme_ns_get_max_io_xfer_size(ns) };
    require(most >= 4096 && most.is_multiple_of(4096), || format!("a transfer of at most {most}"))?;
    let by_mdts = 4096_u64 << data.mdts;
    require(data.mdts == 0 || u64::from(most) <= by_mdts, || format!("{most} bytes, and the controller takes {by_mdts}"))?;
    // SAFETY: as above.
    let flags = abi::spdk_nvme_ns_flags(unsafe { spdk.spdk_nvme_ns_get_flags(ns) });
    same("a flush, where there is a cache", flags.contains(abi::spdk_nvme_ns_flags::FLUSH_SUPPORTED), data.vwc_present())?;
    // SAFETY: as above.
    let said = unsafe { spdk.spdk_nvme_ns_get_data(ns) };
    // SAFETY: its data, which lives as long as the controller.
    let said = unsafe { &*said };
    same("the namespace's own data", (said.nsze, said.block_size()), (blocks, Some(block)))?;
    // SAFETY: an attached controller.
    same("a failed controller", unsafe { spdk.spdk_nvme_ctrlr_is_failed(c) }, false)?;
    // SAFETY: as above, polled by the one thread there is.
    let admin = unsafe { spdk.spdk_nvme_ctrlr_process_admin_completions(c) };
    require(admin >= 0, || format!("the admin queue answers {admin}"))
}
