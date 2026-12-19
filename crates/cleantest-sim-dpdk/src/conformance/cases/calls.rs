//! Calls beside the bursts: callbacks, flow rules, and a driver's clock, hashing and interrupts.

use core::{
    ffi::c_void,
    ptr,
    sync::atomic::{AtomicU32, Ordering},
};

use cleantest_conformance::{Armed, Stop};
use devlib_dpdk::{abi, codes};

use crate::conformance::bench::{Bench, PATIENCE, QUIET, Shape, code, require, same};

/// What a callback was called for.
#[derive(Debug, Default)]
struct Shown {
    calls: AtomicU32,
    packets: AtomicU32,
}

impl Shown {
    fn add(&self, packets: u16) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.packets.fetch_add(packets.into(), Ordering::Relaxed);
    }
    /// The calls and the packets since the last look.
    fn take(&self) -> (u32, u32) {
        (self.calls.swap(0, Ordering::Relaxed), self.packets.swap(0, Ordering::Relaxed))
    }
}

/// Counts its calls and the packets it is shown.
///
/// # Safety
///
/// `count` is a [`Shown`] that outlives the callback.
unsafe extern "C" fn on_receive(_: u16, _: u16, _: *mut *mut abi::rte_mbuf, n: u16, _: u16, count: *mut c_void) -> u16 {
    // SAFETY: the case's counter, which outlives the callback.
    unsafe { &*count.cast::<Shown>() }.add(n);
    n
}

/// As [`on_receive`], on the way out.
///
/// # Safety
///
/// As [`on_receive`]'s.
unsafe extern "C" fn on_send(_: u16, _: u16, _: *mut *mut abi::rte_mbuf, n: u16, count: *mut c_void) -> u16 {
    // SAFETY: the case's counter, which outlives the callback.
    unsafe { &*count.cast::<Shown>() }.add(n);
    n
}

/// A callback runs in every burst on its queue, one that took nothing among them, until it is
/// removed; a queue or a callback that is not there is refused.
pub(super) fn callbacks<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (dpdk, port) = (&bench.dpdk, bench.port);
    let running = bench.start(&bench.plain())?;
    // Left to the process's end: a burst may still be in a callback that was removed.
    let [rx, tx]: &'static [Shown; 2] = Box::leak(Box::default());
    let arg = |count: &'static Shown| ptr::from_ref(count).cast_mut().cast::<c_void>();
    // SAFETY: the callback gives back what it is given, and its counter lives for good.
    let on_rx = unsafe { dpdk.rte_eth_add_rx_callback(port, 0, on_receive, arg(rx)) };
    // SAFETY: as above.
    let on_tx = unsafe { dpdk.rte_eth_add_tx_callback(port, 0, on_send, arg(tx)) };
    require(!on_rx.is_null() && !on_tx.is_null(), || "a callback was not added".into())?;
    // SAFETY: as above; there is no such queue.
    let none = unsafe { dpdk.rte_eth_add_rx_callback(port, 7, on_receive, arg(rx)) };
    same(
        "a callback on a queue that is not there",
        (none.is_null(), codes::errno(bench.world()).ok()),
        (true, Some(libc::EINVAL)),
    )?;

    let (_, n) = running.burst::<32>(0);
    same("an empty burst's packets and calls", (n, rx.take()), (0, (1, 0)))?;
    bench.far_sends(bench.address, 3, 100)?;
    running.gets(3, PATIENCE)?;
    same("packets shown on receive", rx.take().1, 3)?;
    running.sends(4, 100)?;
    same("calls and packets on send", tx.take(), (1, 4))?;

    // SAFETY: no burst runs on the queue meanwhile.
    code("the removal", unsafe { dpdk.rte_eth_remove_rx_callback(port, 0, on_rx) })?;
    // SAFETY: as above.
    code("the removal", unsafe { dpdk.rte_eth_remove_tx_callback(port, 0, on_tx) })?;
    // SAFETY: a callback that was removed is looked for by its address alone.
    same("a second removal", unsafe { dpdk.rte_eth_remove_rx_callback(port, 0, on_rx) }, -libc::EINVAL)?;
    running.burst::<32>(0);
    same("calls after the removal", rx.take(), (0, 0))
}

/// The suite's frames by their Ethernet type: the value and the mask.
const KIND: [[u8; 20]; 2] = {
    let (mut value, mut mask) = ([0; 20], [0; 20]);
    (value[12], value[13], mask[12], mask[13]) = (0x88, 0xb5, 0xff, 0xff);
    [value, mask]
};

/// Makes a rule on the suite's frames: the rule, or its refusal.
fn rule<A: Armed>(bench: &Bench<'_, A>, action: abi::rte_flow_action) -> Result<*mut abi::rte_flow, i32> {
    let attr = abi::rte_flow_attr {
        bits: abi::rte_flow_attr::INGRESS,
        ..Default::default()
    };
    let [value, mask] = &KIND;
    let pattern = [
        abi::rte_flow_item {
            r#type: abi::rte_flow_item_type::ETH,
            spec: value.as_ptr().cast(),
            last: ptr::null(),
            mask: mask.as_ptr().cast(),
        },
        abi::rte_flow_item::default(),
    ];
    let actions = [action, abi::rte_flow_action::default()];
    let mut error = abi::rte_flow_error::default();
    // SAFETY: both lists end with their `END`, and everything outlives the call.
    let code = unsafe { bench.dpdk.rte_flow_validate(bench.port, &raw const attr, pattern.as_ptr(), actions.as_ptr(), &raw mut error) };
    // SAFETY: as above.
    let rule = unsafe { bench.dpdk.rte_flow_create(bench.port, &raw const attr, pattern.as_ptr(), actions.as_ptr(), &raw mut error) };
    match (code, rule.is_null()) {
        (0, false) => Ok(rule),
        (code, true) if code < 0 => Err(code),
        (code, _) => Err(code.abs() + 1000),
    }
}

fn destroy<A: Armed>(bench: &Bench<'_, A>, rule: *mut abi::rte_flow) -> Result<(), Stop> {
    let mut error = abi::rte_flow_error::default();
    // SAFETY: the rule is the port's, and not used again.
    code("the rule's end", unsafe { bench.dpdk.rte_flow_destroy(bench.port, rule, &raw mut error) })
}

/// A rule that drops frames drops them until it is destroyed.
pub(super) fn rule_drops<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&bench.plain())?;
    let drop_it = abi::rte_flow_action {
        r#type: abi::rte_flow_action_type::DROP,
        conf: ptr::null(),
    };
    let made = rule(bench, drop_it).map_err(|code| Stop::Failed(format!("the rule answered {code}")))?;
    bench.far_sends(bench.address, 3, 100)?;
    let dropped = running.gets(3, QUIET);
    destroy(bench, made)?;
    same("frames a rule drops", dropped?.len(), 0)?;
    let sent = bench.far_sends(bench.address, 3, 100)?;
    let got: Vec<u32> = running.gets(3, PATIENCE)?.iter().map(|g| g.number).collect();
    same("the frames after", got, sent)
}

/// A rule sends frames to the queue it names, and one that names none of the port's is refused.
pub(super) fn rule_to_queue<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&Shape { rx_queues: 2, ..bench.plain() })?;
    let to = |queue: &u16| abi::rte_flow_action {
        r#type: abi::rte_flow_action_type::QUEUE,
        conf: ptr::from_ref(queue).cast(),
    };
    same("a rule to queue 7", rule(bench, to(&7)).err(), Some(-libc::EINVAL))?;
    let made = rule(bench, to(&1)).map_err(|code| Stop::Failed(format!("the rule answered {code}")))?;
    let sent = bench.far_sends(bench.address, 3, 100)?;
    let got: Result<Vec<_>, Stop> = [1, 0].into_iter().map(|q| running.gets_on(q, 3, QUIET)).collect();
    destroy(bench, made)?;
    let got: Vec<Vec<u32>> = got?.iter().map(|g| g.iter().map(|g| g.number).collect()).collect();
    same("the frames on queues 1 and 0", got, vec![sent, Vec::new()])?;
    running.stop()
}

/// What each driver answers of a clock, hashing and interrupts nobody configured.
pub(super) fn settings<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (dpdk, port, model) = (&bench.dpdk, bench.port, bench.model);
    let running = bench.start(&bench.plain())?;
    let (enabled, rest) = if model.device_time { (-libc::EPERM, 0) } else { (-libc::ENOTSUP, -libc::ENOTSUP) };
    // SAFETY: the port exists.
    same("timesync_enable", unsafe { dpdk.rte_eth_timesync_enable(port) }, enabled)?;
    let mut time = abi::timespec::default();
    // SAFETY: the port exists, and `time` is valid for the write.
    same("timesync_read_time", unsafe { dpdk.rte_eth_timesync_read_time(port, &raw mut time) }, rest)?;
    // SAFETY: the port exists.
    same("timesync_adjust_time", unsafe { dpdk.rte_eth_timesync_adjust_time(port, 0) }, rest)?;
    // SAFETY: as above.
    same("timesync_disable", unsafe { dpdk.rte_eth_timesync_disable(port) }, rest)?;

    let mut hash = abi::rte_eth_rss_conf::default();
    // SAFETY: the port exists, and the structure names no key.
    let code_of = unsafe { dpdk.rte_eth_dev_rss_hash_conf_get(port, &raw mut hash) };
    same("the hashing", (code_of, hash.rss_hf), (0, 0))?;
    let size = model.hash_table;
    let mut table = vec![abi::rte_eth_rss_reta_entry64 { mask: u64::MAX, ..Default::default() }; usize::from(size) / 64];
    for (size, wanted) in [(size, if model.reads_hash_table { 0 } else { -libc::EINVAL }), (size / 2, -libc::EINVAL)] {
        // SAFETY: the table has an entry for each 64 of the size.
        same("the hash table", unsafe { dpdk.rte_eth_dev_rss_reta_query(port, table.as_mut_ptr(), size) }, wanted)?;
    }
    // SAFETY: the port exists.
    same("rx_intr_enable", unsafe { dpdk.rte_eth_dev_rx_intr_enable(port, 0) }, 0)?;
    // SAFETY: as above.
    same("rx_intr_disable", unsafe { dpdk.rte_eth_dev_rx_intr_disable(port, 0) }, 0)?;
    // SAFETY: as above.
    same("rx_intr_ctl_q_get_fd", unsafe { dpdk.rte_eth_dev_rx_intr_ctl_q_get_fd(port, 0) }, -1)?;
    // SAFETY: as above.
    same("tx_done_cleanup", unsafe { dpdk.rte_eth_tx_done_cleanup(port, 0, 0) }, -libc::ENOTSUP)?;
    running.stop()
}
