//! The cases, by what they are about, and their order ([`all`], then [`last`]).

mod calls;
mod environment;
mod layouts;
mod memory;
mod owners;
mod port;
mod receive;
mod send;

use cleantest_conformance::{Armed, Stop};

use super::bench::Bench;

pub(crate) use owners::last;

type Case<A> = fn(&Bench<'_, A>) -> Result<(), Stop>;

/// Every case but the last ones, in the order it runs: the first wants a port nobody configured.
pub(crate) fn all<A: Armed>() -> [(&'static str, Case<A>); 35] {
    [
        ("dpdk_before_configure", port::before_configure),
        ("dpdk_symbol_versions", environment::versions),
        ("dpdk_port_facts", port::facts),
        ("dpdk_descriptor_counts", port::descriptors),
        ("dpdk_small_pool", port::small_pool),
        ("dpdk_started_port", port::started),
        ("dpdk_stop_gives_back", port::stop),
        ("dpdk_restart", port::restart),
        ("dpdk_receive", receive::receive),
        ("dpdk_addresses", receive::addresses),
        ("dpdk_multicast_list", receive::multicast_list),
        ("dpdk_refill", receive::refill),
        ("dpdk_overrun", receive::overrun),
        ("dpdk_empty_pool", receive::empty_pool),
        ("dpdk_queue_stop", receive::queue_stop),
        ("dpdk_small_buffers", layouts::small_buffers),
        ("dpdk_scatter", layouts::scatter),
        ("dpdk_split", layouts::split),
        ("dpdk_send", send::send),
        ("dpdk_send_chain", send::chain),
        ("dpdk_over_mtu", send::over_mtu),
        ("dpdk_full_ring", send::full_ring),
        ("dpdk_free_order", send::free_order),
        ("dpdk_callbacks", calls::callbacks),
        ("dpdk_rule_drops", calls::rule_drops),
        ("dpdk_rule_to_queue", calls::rule_to_queue),
        ("dpdk_settings", calls::settings),
        ("dpdk_map_memory", memory::map),
        ("dpdk_send_external", memory::send_external),
        ("dpdk_receive_external", memory::receive_external),
        ("dpdk_unmapped_memory", memory::unmapped),
        ("dpdk_header_fields", environment::fields),
        ("dpdk_worker", environment::worker),
        ("dpdk_pool_counts", environment::pools),
        ("dpdk_pool_enomem", environment::pool_refused),
    ]
}
