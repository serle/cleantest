//! DPDK's four files: the functions a program calls, each of which finds the port, the pool or
//! the memory it is about and does on the program's thread what the library does there.
//!
//! ```text
//!  eal       the environment's start and end, lcores, threads
//!  external  memory of the program's own, registered and mapped for a device
//!  records   DPDK's own table of what it mapped
//!  pools     pools made and freed, packets given back
//!  fields    the dynamic fields and flags of a packet's header
//!  ports     a port's facts and its life: configured, queues, started, stopped, closed
//!  bursts    receive and transmit, and the callbacks around them
//!  settings  addresses, modes, counters, hashing, clocks, interrupts
//!  flows     flow rules
//!  shared    the environment and its container, for another simulated library
//! ```
//!
//! The four files are one library, so what it holds is kept once, under the EAL's file.
//!
//! A pool, a packet or a rule the library never gave, or gave and took back, is undefined
//! behaviour in C; here it fails the test, and the call answers a refusal.

mod bursts;
mod eal;
mod external;
mod fields;
mod flows;
mod pools;
mod ports;
mod records;
mod settings;
pub mod shared;

use core::{
    ffi::{CStr, c_char, c_int, c_uint},
    num::NonZeroI32,
    ptr::NonNull,
};
use std::{collections::BTreeMap, sync::Arc};

use cleantest_sim::{
    device::Card,
    provider::{Provider, library_fakes},
};
use devlib::word::ErrorWord;
use devlib_dpdk::{
    abi::{LCORE_ID_ANY, rte_eth_fp_ops, rte_mempool_ops_table},
    per_lcore__rte_errno,
};

use crate::{
    nic::{DpdkNic, Errno, Place},
    pool::{DRIVERS, Pool},
};
use {bursts::*, eal::*, external::*, fields::*, flows::*, pools::*, ports::*, settings::*};

library_fakes! {
    /// DPDK 25.11, simulated, with the cards it drives.
    name: PROVIDERS,
    "librte_eal.so.26": {
        fakes: [
            { symbol: rte_version, node: "DPDK_26", default: true, function: rte_version },
            { symbol: rte_eal_init, node: "DPDK_26", default: true, function: rte_eal_init },
            { symbol: rte_eal_cleanup, node: "DPDK_26", default: true, function: rte_eal_cleanup },
            { symbol: rte_eal_process_type, node: "DPDK_26", default: true, function: rte_eal_process_type },
            { symbol: rte_eal_iova_mode, node: "DPDK_26", default: true, function: rte_eal_iova_mode },
            { symbol: rte_lcore_count, node: "DPDK_26", default: true, function: rte_lcore_count },
            { symbol: rte_eal_remote_launch, node: "DPDK_26", default: true, function: rte_eal_remote_launch },
            { symbol: rte_eal_wait_lcore, node: "DPDK_26", default: true, function: rte_eal_wait_lcore },
            { symbol: rte_thread_register, node: "DPDK_26", default: true, function: rte_thread_register },
            { symbol: rte_thread_unregister, node: "DPDK_26", default: true, function: rte_thread_unregister },
            { symbol: rte_epoll_wait, node: "DPDK_26", default: true, function: rte_epoll_wait },
            { symbol: rte_extmem_register, node: "DPDK_26", default: true, function: rte_extmem_register },
            { symbol: rte_extmem_unregister, node: "DPDK_26", default: true, function: rte_extmem_unregister },
            { symbol: rte_extmem_attach, node: "DPDK_26", default: true, function: rte_extmem_attach },
            { symbol: rte_extmem_detach, node: "DPDK_26", default: true, function: rte_extmem_detach },
            { symbol: rte_dev_dma_map, node: "DPDK_26", default: true, function: rte_dev_dma_map },
            { symbol: rte_dev_dma_unmap, node: "DPDK_26", default: true, function: rte_dev_dma_unmap },
            { symbol: rte_mem_virt2phy, node: "DPDK_26", default: true, function: rte_mem_virt2phy },
            { symbol: rte_mem_virt2iova, node: "DPDK_26", default: true, function: rte_mem_virt2iova },
        ],
        thread_locals: {
            per_lcore__rte_errno: { type: c_int, value: 0, node: "DPDK_26" },
            per_lcore__lcore_id: { type: c_uint, value: LCORE_ID_ANY, node: "DPDK_26" },
        },
    },
    "librte_mempool.so.26": {
        needs: ["librte_eal.so.26"],
        fakes: [
            { symbol: rte_mempool_free, node: "DPDK_26", default: true, function: rte_mempool_free },
            { symbol: rte_mempool_avail_count, node: "DPDK_26", default: true, function: rte_mempool_avail_count },
            { symbol: rte_mempool_in_use_count, node: "DPDK_26", default: true, function: rte_mempool_in_use_count },
            { symbol: rte_mempool_mem_iter, node: "DPDK_26", default: true, function: rte_mempool_mem_iter },
        ],
        exports: {
            rte_mempool_ops_table: { type: rte_mempool_ops_table, value: DRIVERS, node: "DPDK_26" },
        },
    },
    "librte_mbuf.so.26": {
        needs: ["librte_eal.so.26", "librte_mempool.so.26"],
        fakes: [
            { symbol: rte_pktmbuf_pool_create, node: "DPDK_26", default: true, function: rte_pktmbuf_pool_create },
            { symbol: rte_pktmbuf_pool_create_extbuf, node: "DPDK_26", default: true, function: rte_pktmbuf_pool_create_extbuf },
            { symbol: rte_pktmbuf_free_bulk, node: "DPDK_26", default: true, function: rte_pktmbuf_free_bulk },
            { symbol: rte_mbuf_dynfield_register, node: "DPDK_26", default: true, function: rte_mbuf_dynfield_register },
            { symbol: rte_mbuf_dynfield_register_offset, node: "DPDK_26", default: true, function: rte_mbuf_dynfield_register_offset },
            { symbol: rte_mbuf_dynfield_lookup, node: "DPDK_26", default: true, function: rte_mbuf_dynfield_lookup },
            { symbol: rte_mbuf_dynflag_register, node: "DPDK_26", default: true, function: rte_mbuf_dynflag_register },
            { symbol: rte_mbuf_dynflag_lookup, node: "DPDK_26", default: true, function: rte_mbuf_dynflag_lookup },
            { symbol: rte_mbuf_dyn_rx_timestamp_register, node: "DPDK_26", default: true, function: rte_mbuf_dyn_rx_timestamp_register },
        ],
    },
    "librte_ethdev.so.26": {
        needs: ["librte_eal.so.26", "librte_mempool.so.26", "librte_mbuf.so.26"],
        fakes: [
            { symbol: rte_eth_dev_count_avail, node: "DPDK_26", default: true, function: rte_eth_dev_count_avail },
            { symbol: rte_eth_dev_get_port_by_name, node: "DPDK_26", default: true, function: rte_eth_dev_get_port_by_name },
            { symbol: rte_eth_dev_info_get, node: "DPDK_26", default: true, function: rte_eth_dev_info_get },
            { symbol: rte_eth_dev_configure, node: "DPDK_26", default: true, function: rte_eth_dev_configure },
            { symbol: rte_eth_rx_queue_setup, node: "DPDK_26", default: true, function: rte_eth_rx_queue_setup },
            { symbol: rte_eth_tx_queue_setup, node: "DPDK_26", default: true, function: rte_eth_tx_queue_setup },
            { symbol: rte_eth_dev_start, node: "DPDK_26", default: true, function: rte_eth_dev_start },
            { symbol: rte_eth_dev_stop, node: "DPDK_26", default: true, function: rte_eth_dev_stop },
            { symbol: rte_eth_dev_close, node: "DPDK_26", default: true, function: rte_eth_dev_close },
            { symbol: rte_eth_dev_rx_queue_stop, node: "DPDK_26", default: true, function: rte_eth_dev_rx_queue_stop },
            { symbol: rte_eth_dev_rx_queue_start, node: "DPDK_26", default: true, function: rte_eth_dev_rx_queue_start },
            { symbol: rte_eth_dev_socket_id, node: "DPDK_26", default: true, function: rte_eth_dev_socket_id },
            { symbol: rte_eth_macaddr_get, node: "DPDK_26", default: true, function: rte_eth_macaddr_get },
            { symbol: rte_eth_dev_default_mac_addr_set, node: "DPDK_26", default: true, function: rte_eth_dev_default_mac_addr_set },
            { symbol: rte_eth_dev_set_mc_addr_list, node: "DPDK_26", default: true, function: rte_eth_dev_set_mc_addr_list },
            { symbol: rte_eth_dev_set_mtu, node: "DPDK_26", default: true, function: rte_eth_dev_set_mtu },
            { symbol: rte_eth_promiscuous_enable, node: "DPDK_26", default: true, function: rte_eth_promiscuous_enable },
            { symbol: rte_eth_promiscuous_disable, node: "DPDK_26", default: true, function: rte_eth_promiscuous_disable },
            { symbol: rte_eth_allmulticast_enable, node: "DPDK_26", default: true, function: rte_eth_allmulticast_enable },
            { symbol: rte_eth_allmulticast_disable, node: "DPDK_26", default: true, function: rte_eth_allmulticast_disable },
            { symbol: rte_eth_link_get_nowait, node: "DPDK_26", default: true, function: rte_eth_link_get_nowait },
            { symbol: rte_eth_stats_get, node: "DPDK_26", default: true, function: rte_eth_stats_get },
            { symbol: rte_eth_dev_rss_hash_update, node: "DPDK_26", default: true, function: rte_eth_dev_rss_hash_update },
            { symbol: rte_eth_dev_rss_hash_conf_get, node: "DPDK_26", default: true, function: rte_eth_dev_rss_hash_conf_get },
            { symbol: rte_eth_dev_rss_reta_update, node: "DPDK_26", default: true, function: rte_eth_dev_rss_reta_update },
            { symbol: rte_eth_dev_rss_reta_query, node: "DPDK_26", default: true, function: rte_eth_dev_rss_reta_query },
            { symbol: rte_eth_call_rx_callbacks, node: "DPDK_26", default: true, function: rte_eth_call_rx_callbacks },
            { symbol: rte_eth_call_tx_callbacks, node: "DPDK_26", default: true, function: rte_eth_call_tx_callbacks },
            { symbol: rte_eth_add_rx_callback, node: "DPDK_26", default: true, function: rte_eth_add_rx_callback },
            { symbol: rte_eth_add_tx_callback, node: "DPDK_26", default: true, function: rte_eth_add_tx_callback },
            { symbol: rte_eth_remove_rx_callback, node: "DPDK_26", default: true, function: rte_eth_remove_rx_callback },
            { symbol: rte_eth_remove_tx_callback, node: "DPDK_26", default: true, function: rte_eth_remove_tx_callback },
            { symbol: rte_eth_tx_done_cleanup, node: "DPDK_26", default: true, function: rte_eth_tx_done_cleanup },
            { symbol: rte_eth_dev_rx_intr_enable, node: "DPDK_26", default: true, function: rte_eth_dev_rx_intr_enable },
            { symbol: rte_eth_dev_rx_intr_disable, node: "DPDK_26", default: true, function: rte_eth_dev_rx_intr_disable },
            { symbol: rte_eth_dev_rx_intr_ctl_q, node: "DPDK_26", default: true, function: rte_eth_dev_rx_intr_ctl_q },
            { symbol: rte_eth_dev_rx_intr_ctl_q_get_fd, node: "DPDK_26", default: true, function: rte_eth_dev_rx_intr_ctl_q_get_fd },
            { symbol: rte_eth_read_clock, node: "EXPERIMENTAL", default: true, function: rte_eth_read_clock },
            { symbol: rte_eth_timesync_enable, node: "DPDK_26", default: true, function: rte_eth_timesync_enable },
            { symbol: rte_eth_timesync_disable, node: "DPDK_26", default: true, function: rte_eth_timesync_disable },
            { symbol: rte_eth_timesync_read_time, node: "DPDK_26", default: true, function: rte_eth_timesync_read_time },
            { symbol: rte_eth_timesync_write_time, node: "DPDK_26", default: true, function: rte_eth_timesync_write_time },
            { symbol: rte_eth_timesync_adjust_time, node: "DPDK_26", default: true, function: rte_eth_timesync_adjust_time },
            { symbol: rte_eth_timesync_adjust_freq, node: "EXPERIMENTAL", default: true, function: rte_eth_timesync_adjust_freq },
            { symbol: rte_eth_timesync_read_rx_timestamp, node: "DPDK_26", default: true, function: rte_eth_timesync_read_rx_timestamp },
            { symbol: rte_eth_timesync_read_tx_timestamp, node: "DPDK_26", default: true, function: rte_eth_timesync_read_tx_timestamp },
            { symbol: rte_flow_validate, node: "DPDK_26", default: true, function: rte_flow_validate },
            { symbol: rte_flow_create, node: "DPDK_26", default: true, function: rte_flow_create },
            { symbol: rte_flow_destroy, node: "DPDK_26", default: true, function: rte_flow_destroy },
            { symbol: rte_flow_flush, node: "DPDK_26", default: true, function: rte_flow_flush },
        ],
        exports: {
            rte_eth_fp_ops: { type: [rte_eth_fp_ops; PORTS], value: [IDLE; PORTS], node: "DPDK_26" },
        },
    },
    // The two other files a program over DPDK's PCI bus loads. No entry of theirs is offered.
    "librte_ring.so.26": {},
    "librte_bus_pci.so.26": {},
    cards: [DpdkNic],
}

/// How many ports DPDK is built for.
const PORTS: usize = 32;

/// A call's refusal.
type Refused = NonZeroI32;

const EINVAL: Refused = NonZeroI32::new(libc::EINVAL).expect("not zero");
const ENODEV: Refused = NonZeroI32::new(libc::ENODEV).expect("not zero");
const ENOTSUP: Refused = NonZeroI32::new(libc::ENOTSUP).expect("not zero");

fn code(errno: Errno) -> Refused {
    NonZeroI32::new(errno).unwrap_or(EINVAL)
}

fn answer_of(done: Result<(), Errno>) -> Result<c_int, Refused> {
    done.map(|()| 0).map_err(code)
}

/// What the library holds in one world.
#[derive(Clone, Debug, Default)]
struct Library {
    environment: Environment,
    /// By number; a closed port leaves its place empty.
    ports: Vec<Option<Port>>,
    /// By the address of the C pool.
    pools: BTreeMap<usize, Arc<Pool>>,
    external: External,
    fields: Fields,
}

/// The EAL's file, which every other one needs.
fn eal_file<'w>(e: &Provider<'w>) -> Provider<'w> {
    e.library("librte_eal.so.26").expect("invariant: every other file names the EAL's under `needs:`")
}

/// Runs `f` on what the library holds.
fn held<R>(e: &Provider<'_>, f: impl FnOnce(&mut Library) -> R) -> R {
    eal_file(e).state(f)
}

/// How an entry that leaves its reason in `rte_errno` says that it failed.
fn rte_errno<S>(e: &Provider<'_>) -> ErrorWord<per_lcore__rte_errno, S> {
    let word = eal_file(e).thread_local::<c_int>("per_lcore__rte_errno");
    let word = NonNull::new(word).expect("invariant: a thread-local has an address");
    // SAFETY: the calling thread's own instance, which lives for as long as the thread.
    unsafe { ErrorWord::over(word) }
}

/// The calling thread's lcore number, `LCORE_ID_ANY` for a thread DPDK does not know.
fn lcore(e: &Provider<'_>) -> c_uint {
    let word = eal_file(e).thread_local::<c_uint>("per_lcore__lcore_id");
    // SAFETY: the calling thread's own instance.
    unsafe { word.read() }
}

fn set_lcore(e: &Provider<'_>, to: c_uint) {
    let word = eal_file(e).thread_local::<c_uint>("per_lcore__lcore_id");
    // SAFETY: the calling thread's own instance.
    unsafe { word.write(to) };
}

impl Library {
    /// `[at, at + len)` as `port`'s card reaches it: in a pool's pages, or in memory mapped for
    /// it.
    fn reached(&self, port: &Port, at: u64, len: usize) -> Option<Place> {
        let at = usize::try_from(at).ok()?;
        let pool = self.pools.range(..=at).next_back();
        pool.and_then(|(_, pool)| pool.bytes().place(at, len)).or_else(|| self.external.place(port, at, len))
    }
    /// A live port: `ENODEV` for a number that is none's.
    fn port(&mut self, number: u16) -> Result<&mut Port, Refused> {
        self.ports.get_mut(usize::from(number)).and_then(Option::as_mut).ok_or(ENODEV)
    }
}

/// The card of a live port.
fn card_of(e: &Provider<'_>, port: u16) -> Result<Card<DpdkNic>, Refused> {
    held(e, |l| l.port(port).map(|p| p.card))
}

/// A C string as text, what is not UTF-8 replaced.
///
/// # Safety
///
/// `text` is null or a C string.
unsafe fn text(text: *const c_char) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: by the contract.
    Some(unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned())
}
