//! What a live port is told and asked: addresses, modes, counters, hashing, clocks, interrupts.

use core::{
    ffi::{c_int, c_void},
    slice,
};

use cleantest_sim::{
    device::Card,
    provider::{Provider, fake},
};
use devlib_dpdk as dpdk;
use devlib_dpdk::abi::{rte_eth_hash_function, rte_eth_link, rte_eth_rss_conf, rte_eth_rss_reta_entry64, rte_eth_stats, rte_ether_addr, timespec};
use worldports::prelude::*;

use super::{EINVAL, ENOTSUP, Refused, answer_of, card_of, code, held};
use crate::nic::DpdkNic;

/// Writes one answer where the caller asked for it: `EINVAL` for no place.
///
/// # Safety
///
/// `to` is null, or valid for the write.
unsafe fn give<T>(to: *mut T, value: T) -> Result<c_int, Refused> {
    if to.is_null() {
        return Err(EINVAL);
    }
    // SAFETY: by the contract.
    unsafe { to.write(value) };
    Ok(0)
}

#[fake(entry = dpdk::rte_eth_macaddr_get, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_macaddr_get(e: &Provider<'_>, port_id: u16, mac_addr: *mut rte_ether_addr) -> Result<c_int, Refused> {
    let addr_bytes = e.card(card_of(e, port_id)?, |nic, _| nic.address());
    // SAFETY: the caller's place for the address.
    unsafe { give(mac_addr, rte_ether_addr { addr_bytes }) }
}

#[fake(entry = dpdk::rte_eth_dev_default_mac_addr_set, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_dev_default_mac_addr_set(e: &Provider<'_>, port_id: u16, mac_addr: *mut rte_ether_addr) -> Result<c_int, Refused> {
    let card = card_of(e, port_id)?;
    // SAFETY: null, or the caller's address.
    let address = unsafe { mac_addr.as_ref() }.ok_or(EINVAL)?.addr_bytes;
    answer_of(e.card(card, |nic, out| nic.set_address(address, out)))
}

#[fake(entry = dpdk::rte_eth_dev_set_mc_addr_list, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_dev_set_mc_addr_list(e: &Provider<'_>, port_id: u16, mc_addr_set: *mut rte_ether_addr, nb_mc_addr: u32) -> Result<c_int, Refused> {
    let card = card_of(e, port_id)?;
    let groups = match (mc_addr_set.is_null(), nb_mc_addr) {
        (_, 0) => &[],
        (true, _) => return Err(EINVAL),
        // SAFETY: the caller's array of as many addresses.
        (false, n) => unsafe { slice::from_raw_parts(mc_addr_set, n as usize) },
    };
    answer_of(e.card(card, |nic, _| nic.set_groups(groups)))
}

#[fake(entry = dpdk::rte_eth_dev_set_mtu, on = port_id)]
pub(super) extern "C" fn rte_eth_dev_set_mtu(e: &Provider<'_>, port_id: u16, mtu: u16) -> Result<c_int, Refused> {
    answer_of(e.card(card_of(e, port_id)?, |nic, _| nic.set_mtu(mtu)))
}

/// Tells a live port something it always takes.
fn tell(e: &Provider<'_>, port: u16, f: impl FnOnce(&mut DpdkNic)) -> Result<c_int, Refused> {
    let card: Card<DpdkNic> = card_of(e, port)?;
    e.card(card, |nic, _| f(nic));
    Ok(0)
}

#[fake(entry = dpdk::rte_eth_promiscuous_enable, on = port_id)]
pub(super) extern "C" fn rte_eth_promiscuous_enable(e: &Provider<'_>, port_id: u16) -> Result<c_int, Refused> {
    tell(e, port_id, |nic| nic.set_every(true))
}

#[fake(entry = dpdk::rte_eth_promiscuous_disable, on = port_id)]
pub(super) extern "C" fn rte_eth_promiscuous_disable(e: &Provider<'_>, port_id: u16) -> Result<c_int, Refused> {
    tell(e, port_id, |nic| nic.set_every(false))
}

#[fake(entry = dpdk::rte_eth_allmulticast_enable, on = port_id)]
pub(super) extern "C" fn rte_eth_allmulticast_enable(e: &Provider<'_>, port_id: u16) -> Result<c_int, Refused> {
    tell(e, port_id, |nic| nic.set_every_group(true))
}

#[fake(entry = dpdk::rte_eth_allmulticast_disable, on = port_id)]
pub(super) extern "C" fn rte_eth_allmulticast_disable(e: &Provider<'_>, port_id: u16) -> Result<c_int, Refused> {
    tell(e, port_id, |nic| nic.set_every_group(false))
}

#[fake(entry = dpdk::rte_eth_link_get_nowait, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_link_get_nowait(e: &Provider<'_>, port_id: u16, link: *mut rte_eth_link) -> Result<c_int, Refused> {
    let found = e.card(card_of(e, port_id)?, |nic, _| nic.link());
    // SAFETY: the caller's place for the answer.
    unsafe { give(link, found) }
}

#[fake(entry = dpdk::rte_eth_stats_get, on = port_id, refused = no_stats)]
pub(super) unsafe extern "C" fn rte_eth_stats_get(e: &Provider<'_>, port_id: u16, stats: *mut rte_eth_stats) -> Result<c_int, Refused> {
    let counted = card_of(e, port_id).map(|card| e.card(card, |nic, _| nic.stats()));
    // SAFETY: the caller's place for the counters: a failure leaves zeros.
    unsafe { give(stats, counted.unwrap_or_default()) }?;
    counted.map(|_| 0)
}

/// A refused call leaves zeros.
unsafe fn no_stats(_: u16, stats: *mut rte_eth_stats) {
    // SAFETY: the caller's place for the counters.
    let _ = unsafe { give(stats, rte_eth_stats::default()) };
}

/// Hashing is asked for when a port is configured, which is not simulated: `ENOTSUP`.
#[fake(entry = dpdk::rte_eth_dev_rss_hash_update, on = port_id)]
pub(super) extern "C" fn rte_eth_dev_rss_hash_update(e: &Provider<'_>, port_id: u16, _: *mut rte_eth_rss_conf) -> Result<c_int, Refused> {
    card_of(e, port_id)?;
    Err(ENOTSUP)
}

#[fake(entry = dpdk::rte_eth_dev_rss_hash_conf_get, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_dev_rss_hash_conf_get(e: &Provider<'_>, port_id: u16, rss_conf: *mut rte_eth_rss_conf) -> Result<c_int, Refused> {
    card_of(e, port_id)?;
    // SAFETY: null, or the caller's structure.
    let conf = unsafe { rss_conf.as_mut() }.ok_or(EINVAL)?;
    (conf.rss_hf, conf.algorithm) = (0, rte_eth_hash_function::DEFAULT);
    Ok(0)
}

#[fake(entry = dpdk::rte_eth_dev_rss_reta_update, on = port_id)]
pub(super) extern "C" fn rte_eth_dev_rss_reta_update(e: &Provider<'_>, port_id: u16, _: *mut rte_eth_rss_reta_entry64, _: u16) -> Result<c_int, Refused> {
    card_of(e, port_id)?;
    Err(ENOTSUP)
}

/// Reads the table hashing goes by: every entry asked for names queue 0.
#[fake(entry = dpdk::rte_eth_dev_rss_reta_query, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_dev_rss_reta_query(e: &Provider<'_>, port_id: u16, reta_conf: *mut rte_eth_rss_reta_entry64, reta_size: u16) -> Result<c_int, Refused> {
    let model = held(e, |l| l.port(port_id).map(|p| p.model()))?;
    if !model.reads_hash_table || reta_size != model.hash_table || reta_conf.is_null() {
        return Err(EINVAL);
    }
    // SAFETY: the caller's array, an entry for each 64 of the table.
    let entries = unsafe { slice::from_raw_parts_mut(reta_conf, usize::from(reta_size) / 64) };
    for entry in entries {
        let asked = |i: &usize| entry.mask >> i & 1 == 1;
        for i in (0..64).filter(asked).collect::<Vec<_>>() {
            entry.reta[i] = 0;
        }
    }
    Ok(0)
}

/// Neither driver gives its sent packets back when it is asked to: `ENOTSUP`.
#[fake(entry = dpdk::rte_eth_tx_done_cleanup, on = port_id)]
pub(super) extern "C" fn rte_eth_tx_done_cleanup(e: &Provider<'_>, port_id: u16, _: u16, _: u32) -> Result<c_int, Refused> {
    card_of(e, port_id)?;
    Err(ENOTSUP)
}

#[fake(entry = dpdk::rte_eth_dev_rx_intr_enable, on = port_id)]
pub(super) extern "C" fn rte_eth_dev_rx_intr_enable(e: &Provider<'_>, port_id: u16, _: u16) -> Result<c_int, Refused> {
    card_of(e, port_id).map(|_| 0)
}

#[fake(entry = dpdk::rte_eth_dev_rx_intr_disable, on = port_id)]
pub(super) extern "C" fn rte_eth_dev_rx_intr_disable(e: &Provider<'_>, port_id: u16, _: u16) -> Result<c_int, Refused> {
    card_of(e, port_id).map(|_| 0)
}

/// A port configured with no interrupts has none to wait for: `EPERM`.
#[fake(entry = dpdk::rte_eth_dev_rx_intr_ctl_q, on = port_id)]
pub(super) extern "C" fn rte_eth_dev_rx_intr_ctl_q(e: &Provider<'_>, port_id: u16, _: u16, _: c_int, _: c_int, _: *mut c_void) -> Result<c_int, Refused> {
    card_of(e, port_id)?;
    Err(code(libc::EPERM))
}

#[fake(entry = dpdk::rte_eth_dev_rx_intr_ctl_q_get_fd, on = port_id)]
pub(super) extern "C" fn rte_eth_dev_rx_intr_ctl_q_get_fd(_: &Provider<'_>, port_id: u16, _: u16) -> c_int {
    let _ = port_id;
    -1
}

#[fake(entry = dpdk::rte_eth_read_clock, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_read_clock(e: &Provider<'_>, port_id: u16, clock: *mut u64) -> Result<c_int, Refused> {
    card_of(e, port_id)?;
    // SAFETY: the caller's place for the count.
    unsafe { give(clock, e.clock().now().as_nanos()) }
}

/// `ENOTSUP` for a port whose driver has no clock to set.
fn has_clock(e: &Provider<'_>, port: u16) -> Result<(), Refused> {
    let model = held(e, |l| l.port(port).map(|p| p.model()))?;
    if model.device_time { Ok(()) } else { Err(ENOTSUP) }
}

/// Time stamps on frames are an offload the port is configured with, which is not simulated:
/// `EPERM`, as from a port configured without it.
#[fake(entry = dpdk::rte_eth_timesync_enable, on = port_id)]
pub(super) extern "C" fn rte_eth_timesync_enable(e: &Provider<'_>, port_id: u16) -> Result<c_int, Refused> {
    has_clock(e, port_id)?;
    Err(code(libc::EPERM))
}

#[fake(entry = dpdk::rte_eth_timesync_disable, on = port_id)]
pub(super) extern "C" fn rte_eth_timesync_disable(e: &Provider<'_>, port_id: u16) -> Result<c_int, Refused> {
    has_clock(e, port_id).map(|()| 0)
}

const SECOND: i64 = 1_000_000_000;

/// The world's time, as a card's clock counts it.
fn now(e: &Provider<'_>) -> i64 {
    i64::try_from(e.clock().now().as_nanos()).unwrap_or(i64::MAX)
}

#[fake(entry = dpdk::rte_eth_timesync_read_time, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_timesync_read_time(e: &Provider<'_>, port_id: u16, time: *mut timespec) -> Result<c_int, Refused> {
    has_clock(e, port_id)?;
    let at = now(e).saturating_add(held(e, |l| l.port(port_id).map(|p| p.ahead))?);
    let read = timespec {
        tv_sec: at.div_euclid(SECOND),
        tv_nsec: at.rem_euclid(SECOND),
    };
    // SAFETY: the caller's place for the time.
    unsafe { give(time, read) }
}

#[fake(entry = dpdk::rte_eth_timesync_write_time, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_timesync_write_time(e: &Provider<'_>, port_id: u16, time: *const timespec) -> Result<c_int, Refused> {
    has_clock(e, port_id)?;
    // SAFETY: null, or the caller's structure.
    let time = unsafe { time.as_ref() }.ok_or(EINVAL)?;
    let ahead = time.tv_sec.saturating_mul(SECOND).saturating_add(time.tv_nsec).saturating_sub(now(e));
    held(e, |l| l.port(port_id).map(|p| p.ahead = ahead)).map(|()| 0)
}

#[fake(entry = dpdk::rte_eth_timesync_adjust_time, on = port_id)]
pub(super) extern "C" fn rte_eth_timesync_adjust_time(e: &Provider<'_>, port_id: u16, delta: i64) -> Result<c_int, Refused> {
    has_clock(e, port_id)?;
    held(e, |l| l.port(port_id).map(|p| p.ahead = p.ahead.saturating_add(delta))).map(|()| 0)
}

/// Takes a correction of the clock's rate, which a clock that is the world's has no use for.
#[fake(entry = dpdk::rte_eth_timesync_adjust_freq, on = port_id)]
pub(super) extern "C" fn rte_eth_timesync_adjust_freq(e: &Provider<'_>, port_id: u16, _: i64) -> Result<c_int, Refused> {
    has_clock(e, port_id).map(|()| 0)
}

#[fake(entry = dpdk::rte_eth_timesync_read_rx_timestamp, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_timesync_read_rx_timestamp(e: &Provider<'_>, port_id: u16, timestamp: *mut timespec, _: u32) -> Result<c_int, Refused> {
    has_clock(e, port_id)?;
    // SAFETY: the caller's place for the time.
    unsafe { give(timestamp, timespec::default()) }
}

#[fake(entry = dpdk::rte_eth_timesync_read_tx_timestamp, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_timesync_read_tx_timestamp(e: &Provider<'_>, port_id: u16, timestamp: *mut timespec) -> Result<c_int, Refused> {
    has_clock(e, port_id)?;
    // SAFETY: the caller's place for the time.
    unsafe { give(timestamp, timespec::default()) }
}
