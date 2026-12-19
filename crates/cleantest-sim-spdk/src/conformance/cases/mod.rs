//! The cases, by what they are about, and their order: [`before`] the start, [`all`], those
//! [`on_a_controller`], the [`end`].

mod blocks;
mod commands;
mod controller;
mod domains;
mod environment;
mod memory;
mod pairs;
mod resets;
mod shared;
mod text;

use cleantest_conformance::{Armed, Stop};

use super::{attached::Attached, bench::Bench, rig::Controller, stage::Stage, tables::Library};

pub(crate) use {
    blocks::stop,
    controller::probe,
    environment::end,
    resets::{disconnect, gone},
    shared::{attach_over_a_shared_map, shared_map},
};

type Early<A> = fn(&Library<<A as Armed>::World>) -> Result<(), Stop>;
type Case<A> = fn(&Bench<'_, A>) -> Result<(), Stop>;
type Staged<A> = fn(&Stage<'_, '_, A>) -> Result<(), Stop>;
type Driven<A> = fn(&Attached<'_, '_, A>) -> Result<(), Stop>;

/// The cases that want no env layer.
pub(crate) fn before<A: Armed>() -> [(&'static str, Early<A>); 4] {
    [
        ("spdk_default_options", environment::options),
        ("spdk_before_start", environment::before_start),
        ("spdk_pci_addresses", text::pci_addresses),
        ("spdk_transport_ids", text::transport_ids),
    ]
}

/// Every case on the started env layer, in the order it runs.
pub(crate) fn all<A: Armed>() -> [(&'static str, Case<A>); 9] {
    [
        ("spdk_symbols", environment::symbols),
        ("spdk_one_start", environment::one_start),
        ("spdk_dpdk_after_start", environment::dpdk_after_start),
        ("spdk_memory", memory::own),
        ("spdk_memory_refused", memory::refused),
        ("spdk_register", memory::register),
        ("spdk_register_parts", memory::parts),
        ("spdk_translate", memory::translate),
        ("spdk_memory_domains", domains::made),
    ]
}

/// Every case on the subsystems, in the order it runs: the second makes the bdevs of the rest.
pub(crate) fn on_a_stage<A: Armed>() -> [(&'static str, Staged<A>); 8] {
    [
        ("spdk_threads", blocks::threads),
        ("spdk_configuration", blocks::configuration),
        ("spdk_bdev_facts", blocks::facts),
        ("spdk_bdev_refusals", blocks::refusals),
        ("spdk_bdev_moves", blocks::moves),
        ("spdk_bdev_requests_run_out", blocks::runs_out),
        ("spdk_bdev_channels", blocks::channels),
        ("spdk_bdev_removal", blocks::removal),
    ]
}

/// The rig's controller under the block-device layer.
pub(crate) fn blocks_of_a_drive<A: Armed>(on: &Stage<'_, '_, A>, rig: &Controller) -> Result<(), Stop> {
    blocks::drive(on, rig)
}

/// Every case on an attached controller.
pub(crate) fn on_a_controller<A: Armed>() -> [(&'static str, Driven<A>); 22] {
    [
        ("spdk_controller_options", controller::options),
        ("spdk_attach_nowhere", controller::nowhere),
        ("spdk_attach_again", controller::again),
        ("spdk_facts", controller::facts),
        ("spdk_pair_options", pairs::options),
        ("spdk_read", commands::read),
        ("spdk_write", commands::write),
        ("spdk_past_the_end", commands::past_the_end),
        ("spdk_flags", commands::flags),
        ("spdk_long_read", commands::long_read),
        ("spdk_unknown_memory", commands::unknown_memory),
        ("spdk_registered_memory", commands::registered_memory),
        ("spdk_commands_in_a_domain", domains::commands),
        ("spdk_domain_refuses", domains::refuses),
        ("spdk_no_memory_buffer", domains::no_buffer),
        ("spdk_full_pair", pairs::full),
        ("spdk_timeouts", pairs::timeouts),
        ("spdk_free_with_reads_out", pairs::free_with_reads_out),
        ("spdk_free_in_a_callback", pairs::free_in_a_callback),
        ("spdk_admin_command", resets::admin_command),
        ("spdk_delete_queues", resets::delete_queues),
        ("spdk_reset", resets::reset),
    ]
}
