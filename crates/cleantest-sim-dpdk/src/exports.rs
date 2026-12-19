//! The functions the simulated library exports, with the file and the version each is in.

use core::ffi::CStr;

/// The names of `library::PROVIDERS`, which a conformance case looks up in the real library too.
pub(crate) const EXPORTS: [(&str, &CStr, &CStr); 82] = [
    ("librte_eal.so.26", c"rte_version", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_eal_init", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_eal_cleanup", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_eal_process_type", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_eal_iova_mode", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_lcore_count", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_eal_remote_launch", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_eal_wait_lcore", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_thread_register", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_thread_unregister", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_epoll_wait", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_extmem_register", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_extmem_unregister", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_extmem_attach", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_extmem_detach", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_dev_dma_map", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_dev_dma_unmap", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_mem_virt2phy", c"DPDK_26"),
    ("librte_eal.so.26", c"rte_mem_virt2iova", c"DPDK_26"),
    ("librte_mempool.so.26", c"rte_mempool_free", c"DPDK_26"),
    ("librte_mempool.so.26", c"rte_mempool_avail_count", c"DPDK_26"),
    ("librte_mempool.so.26", c"rte_mempool_in_use_count", c"DPDK_26"),
    ("librte_mempool.so.26", c"rte_mempool_mem_iter", c"DPDK_26"),
    ("librte_mbuf.so.26", c"rte_pktmbuf_pool_create", c"DPDK_26"),
    ("librte_mbuf.so.26", c"rte_pktmbuf_pool_create_extbuf", c"DPDK_26"),
    ("librte_mbuf.so.26", c"rte_pktmbuf_free_bulk", c"DPDK_26"),
    ("librte_mbuf.so.26", c"rte_mbuf_dynfield_register", c"DPDK_26"),
    ("librte_mbuf.so.26", c"rte_mbuf_dynfield_register_offset", c"DPDK_26"),
    ("librte_mbuf.so.26", c"rte_mbuf_dynfield_lookup", c"DPDK_26"),
    ("librte_mbuf.so.26", c"rte_mbuf_dynflag_register", c"DPDK_26"),
    ("librte_mbuf.so.26", c"rte_mbuf_dynflag_lookup", c"DPDK_26"),
    ("librte_mbuf.so.26", c"rte_mbuf_dyn_rx_timestamp_register", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_count_avail", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_get_port_by_name", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_info_get", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_configure", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_rx_queue_setup", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_tx_queue_setup", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_start", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_stop", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_close", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_rx_queue_stop", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_rx_queue_start", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_socket_id", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_macaddr_get", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_default_mac_addr_set", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_set_mc_addr_list", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_set_mtu", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_promiscuous_enable", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_promiscuous_disable", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_allmulticast_enable", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_allmulticast_disable", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_link_get_nowait", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_stats_get", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_rss_hash_update", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_rss_hash_conf_get", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_rss_reta_update", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_rss_reta_query", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_call_rx_callbacks", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_call_tx_callbacks", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_add_rx_callback", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_add_tx_callback", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_remove_rx_callback", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_remove_tx_callback", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_tx_done_cleanup", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_rx_intr_enable", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_rx_intr_disable", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_rx_intr_ctl_q", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_dev_rx_intr_ctl_q_get_fd", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_read_clock", c"EXPERIMENTAL"),
    ("librte_ethdev.so.26", c"rte_eth_timesync_enable", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_timesync_disable", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_timesync_read_time", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_timesync_write_time", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_timesync_adjust_time", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_timesync_adjust_freq", c"EXPERIMENTAL"),
    ("librte_ethdev.so.26", c"rte_eth_timesync_read_rx_timestamp", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_eth_timesync_read_tx_timestamp", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_flow_validate", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_flow_create", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_flow_destroy", c"DPDK_26"),
    ("librte_ethdev.so.26", c"rte_flow_flush", c"DPDK_26"),
];

#[cfg(test)]
mod tests {
    use super::EXPORTS;

    #[test]
    fn every_function_the_library_is_declared_with_is_listed() {
        let declared = include_str!("library/mod.rs").lines().filter(|l| l.trim_start().starts_with("{ symbol: "));
        let declared: Vec<&str> = declared.collect();
        assert_eq!(declared.len(), EXPORTS.len());
        for (line, (_, name, node)) in declared.iter().zip(EXPORTS) {
            let wanted = format!("{{ symbol: {}, node: {node:?}, default: true", name.to_str().expect("a name"));
            assert!(line.contains(&wanted), "{line}: {wanted}");
        }
    }
}
