//! SPDK's files: the functions a program calls.
//!
//! ```text
//!  env       the env layer's start and end
//!  memory    memory for devices, and the program's own, registered
//!  text      PCI addresses and transport ids, as words
//!  options   a controller's options and a queue pair's
//!  attach    controllers, found, attached and detached
//!  facts     what a controller and its namespace say of themselves
//!  pairs     queue pairs, and how commands end
//!  resets    the admin queue, a controller's resets and its loss
//!  commands  reads, writes and flushes
//!  drives    what of these the program has
//!  threads   SPDK's own threads, and their polls
//!  blocks    the subsystems, and block devices
//!  host      the program's bytes, moved by its own thread
//! ```
//!
//! The files are one library, so what it holds is kept once, under the env layer's.

mod attach;
mod blocks;
mod commands;
mod domains;
mod drives;
mod env;
mod facts;
mod host;
mod memory;
mod options;
mod pairs;
mod resets;
mod text;
mod threads;

use core::num::NonZeroI32;

use cleantest_sim::provider::{Provider, library_fakes};

use {attach::*, blocks::*, commands::*, domains::*, drives::Drives, env::*, facts::*, memory::*, options::*, pairs::*, resets::*, text::*, threads::*};

use crate::drive::NvmeDrive;

library_fakes! {
    /// SPDK 26.01, simulated, with the drives it drives.
    name: PROVIDERS,
    "libspdk_env_dpdk.so.16.1": {
        needs: ["librte_eal.so.26", "librte_mempool.so.26", "librte_ring.so.26", "librte_bus_pci.so.26", "libcrypto.so.3", "libssl.so.3"],
        fakes: [
            { symbol: spdk_env_opts_init, function: spdk_env_opts_init },
            { symbol: spdk_env_init, function: spdk_env_init },
            { symbol: spdk_env_fini, function: spdk_env_fini },
            { symbol: spdk_env_dpdk_post_init, function: spdk_env_dpdk_post_init },
            { symbol: spdk_env_dpdk_post_fini, function: spdk_env_dpdk_post_fini },
            { symbol: spdk_env_dpdk_external_init, function: spdk_env_dpdk_external_init },
            { symbol: spdk_iommu_is_enabled, function: spdk_iommu_is_enabled },
            { symbol: spdk_zmalloc, function: spdk_zmalloc },
            { symbol: spdk_free, function: spdk_free },
            { symbol: spdk_mem_register, function: spdk_mem_register },
            { symbol: spdk_mem_unregister, function: spdk_mem_unregister },
            { symbol: spdk_vtophys, function: spdk_vtophys },
            { symbol: spdk_pci_addr_parse, function: spdk_pci_addr_parse },
        ],
    },
    "libspdk_dma.so.6.0": {
        needs: ["libspdk_env_dpdk.so.16.1"],
        fakes: [
            { symbol: spdk_memory_domain_create, function: spdk_memory_domain_create },
            { symbol: spdk_memory_domain_destroy, function: spdk_memory_domain_destroy },
            { symbol: spdk_memory_domain_get_dma_device_type, function: spdk_memory_domain_get_dma_device_type },
            { symbol: spdk_memory_domain_get_dma_device_id, function: spdk_memory_domain_get_dma_device_id },
            { symbol: spdk_memory_domain_get_context, function: spdk_memory_domain_get_context },
            { symbol: spdk_memory_domain_get_first, function: spdk_memory_domain_get_first },
            { symbol: spdk_memory_domain_get_next, function: spdk_memory_domain_get_next },
            { symbol: spdk_memory_domain_get_system_domain, function: spdk_memory_domain_get_system_domain },
            { symbol: spdk_memory_domain_set_translation, function: spdk_memory_domain_set_translation },
            { symbol: spdk_memory_domain_translate_data, function: spdk_memory_domain_translate_data },
        ],
    },
    "libspdk_nvme.so.17.0": {
        needs: ["libspdk_env_dpdk.so.16.1", "libspdk_dma.so.6.0"],
        fakes: [
            { symbol: spdk_nvme_transport_id_parse, function: spdk_nvme_transport_id_parse },
            { symbol: spdk_nvme_ctrlr_get_default_ctrlr_opts, function: spdk_nvme_ctrlr_get_default_ctrlr_opts },
            { symbol: spdk_nvme_ctrlr_get_default_io_qpair_opts, function: spdk_nvme_ctrlr_get_default_io_qpair_opts },
            { symbol: spdk_nvme_ctrlr_get_data, function: spdk_nvme_ctrlr_get_data },
            { symbol: spdk_nvme_ctrlr_get_first_active_ns, function: spdk_nvme_ctrlr_get_first_active_ns },
            { symbol: spdk_nvme_ctrlr_get_next_active_ns, function: spdk_nvme_ctrlr_get_next_active_ns },
            { symbol: spdk_nvme_ctrlr_get_ns, function: spdk_nvme_ctrlr_get_ns },
            { symbol: spdk_nvme_ns_get_id, function: spdk_nvme_ns_get_id },
            { symbol: spdk_nvme_ns_get_sector_size, function: spdk_nvme_ns_get_sector_size },
            { symbol: spdk_nvme_ns_get_num_sectors, function: spdk_nvme_ns_get_num_sectors },
            { symbol: spdk_nvme_ns_get_max_io_xfer_size, function: spdk_nvme_ns_get_max_io_xfer_size },
            { symbol: spdk_nvme_ns_get_flags, function: spdk_nvme_ns_get_flags },
            { symbol: spdk_nvme_ns_get_data, function: spdk_nvme_ns_get_data },
            { symbol: spdk_nvme_connect, function: spdk_nvme_connect },
            { symbol: spdk_nvme_probe, function: spdk_nvme_probe },
            { symbol: spdk_nvme_detach, function: spdk_nvme_detach },
            { symbol: spdk_nvme_detach_async, function: spdk_nvme_detach_async },
            { symbol: spdk_nvme_detach_poll_async, function: spdk_nvme_detach_poll_async },
            { symbol: spdk_nvme_ctrlr_alloc_io_qpair, function: spdk_nvme_ctrlr_alloc_io_qpair },
            { symbol: spdk_nvme_qpair_process_completions, function: spdk_nvme_qpair_process_completions },
            { symbol: spdk_nvme_ctrlr_free_io_qpair, function: spdk_nvme_ctrlr_free_io_qpair },
            { symbol: spdk_nvme_qpair_get_id, function: spdk_nvme_qpair_get_id },
            { symbol: spdk_nvme_qpair_get_failure_reason, function: spdk_nvme_qpair_get_failure_reason },
            { symbol: spdk_nvme_qpair_get_num_outstanding_reqs, function: spdk_nvme_qpair_get_num_outstanding_reqs },
            { symbol: spdk_nvme_ctrlr_process_admin_completions, function: spdk_nvme_ctrlr_process_admin_completions },
            { symbol: spdk_nvme_ctrlr_is_failed, function: spdk_nvme_ctrlr_is_failed },
            { symbol: spdk_nvme_ctrlr_get_admin_qp_failure_reason, function: spdk_nvme_ctrlr_get_admin_qp_failure_reason },
            { symbol: spdk_nvme_ctrlr_reset, function: spdk_nvme_ctrlr_reset },
            { symbol: spdk_nvme_ctrlr_disconnect, function: spdk_nvme_ctrlr_disconnect },
            { symbol: spdk_nvme_ctrlr_reconnect_io_qpair, function: spdk_nvme_ctrlr_reconnect_io_qpair },
            { symbol: spdk_nvme_ctrlr_cmd_admin_raw, function: spdk_nvme_ctrlr_cmd_admin_raw },
            { symbol: spdk_nvme_ctrlr_register_timeout_callback, function: spdk_nvme_ctrlr_register_timeout_callback },
            { symbol: spdk_nvme_ns_cmd_read, function: spdk_nvme_ns_cmd_read },
            { symbol: spdk_nvme_ns_cmd_write, function: spdk_nvme_ns_cmd_write },
            { symbol: spdk_nvme_ns_cmd_flush, function: spdk_nvme_ns_cmd_flush },
            { symbol: spdk_nvme_ctrlr_get_memory_domains, function: spdk_nvme_ctrlr_get_memory_domains },
            { symbol: spdk_nvme_ctrlr_reserve_cmb, function: spdk_nvme_ctrlr_reserve_cmb },
            { symbol: spdk_nvme_ctrlr_map_cmb, function: spdk_nvme_ctrlr_map_cmb },
            { symbol: spdk_nvme_ctrlr_unmap_cmb, function: spdk_nvme_ctrlr_unmap_cmb },
            { symbol: spdk_nvme_rdma_init_hooks, function: spdk_nvme_rdma_init_hooks },
            { symbol: spdk_nvme_ns_cmd_read_ext, function: spdk_nvme_ns_cmd_read_ext },
            { symbol: spdk_nvme_ns_cmd_write_ext, function: spdk_nvme_ns_cmd_write_ext },
        ],
    },
    "libspdk_thread.so.12.0": {
        needs: ["libspdk_env_dpdk.so.16.1"],
        fakes: [
            { symbol: spdk_thread_lib_init, function: spdk_thread_lib_init },
            { symbol: spdk_thread_lib_fini, function: spdk_thread_lib_fini },
            { symbol: spdk_thread_create, function: spdk_thread_create },
            { symbol: spdk_thread_poll, function: spdk_thread_poll },
            { symbol: spdk_thread_exit, function: spdk_thread_exit },
            { symbol: spdk_thread_is_exited, function: spdk_thread_is_exited },
            { symbol: spdk_thread_destroy, function: spdk_thread_destroy },
            { symbol: spdk_thread_send_msg, function: spdk_thread_send_msg },
            { symbol: spdk_set_thread, function: spdk_set_thread },
            { symbol: spdk_get_thread, function: spdk_get_thread },
            { symbol: spdk_put_io_channel, function: spdk_put_io_channel },
        ],
        // The real file keeps it to itself.
        thread_locals: { tls_thread: { type: usize, value: 0 } },
    },
    "libspdk_init.so.7.0": {
        needs: ["libspdk_thread.so.12.0", "libspdk_bdev.so.19.0"],
        fakes: [
            { symbol: spdk_subsystem_init, function: spdk_subsystem_init },
            { symbol: spdk_subsystem_load_config, function: spdk_subsystem_load_config },
            { symbol: spdk_subsystem_fini, function: spdk_subsystem_fini },
        ],
    },
    "libspdk_rpc.so.8.0": {
        needs: ["libspdk_thread.so.12.0"],
        fakes: [
            { symbol: spdk_rpc_set_state, function: spdk_rpc_set_state },
        ],
    },
    "libspdk_bdev.so.19.0": {
        needs: ["libspdk_thread.so.12.0", "libspdk_nvme.so.17.0"],
        fakes: [
            { symbol: spdk_bdev_open_ext, function: spdk_bdev_open_ext },
            { symbol: spdk_bdev_close, function: spdk_bdev_close },
            { symbol: spdk_bdev_desc_get_bdev, function: spdk_bdev_desc_get_bdev },
            { symbol: spdk_bdev_get_io_channel, function: spdk_bdev_get_io_channel },
            { symbol: spdk_bdev_get_block_size, function: spdk_bdev_get_block_size },
            { symbol: spdk_bdev_get_num_blocks, function: spdk_bdev_get_num_blocks },
            { symbol: spdk_bdev_get_buf_align, function: spdk_bdev_get_buf_align },
            { symbol: spdk_bdev_has_write_cache, function: spdk_bdev_has_write_cache },
            { symbol: spdk_bdev_io_type_supported, function: spdk_bdev_io_type_supported },
            { symbol: spdk_bdev_read_blocks, function: spdk_bdev_read_blocks },
            { symbol: spdk_bdev_write_blocks, function: spdk_bdev_write_blocks },
            { symbol: spdk_bdev_flush_blocks, function: spdk_bdev_flush_blocks },
            { symbol: spdk_bdev_free_io, function: spdk_bdev_free_io },
            { symbol: spdk_bdev_io_get_nvme_status, function: spdk_bdev_io_get_nvme_status },
            { symbol: spdk_bdev_queue_io_wait, function: spdk_bdev_queue_io_wait },
        ],
    },
    "libspdk_sock_posix.so.7.0": {},
    "libspdk_event_bdev.so.7.0": {},
    "libspdk_bdev_malloc.so.7.0": {},
    "libspdk_bdev_null.so.7.0": {},
    "libspdk_bdev_aio.so.7.0": {},
    "libspdk_bdev_nvme.so.8.0": {},
    "libcrypto.so.3": {},
    "libssl.so.3": {},
    "libisal.so.2": {},
    "libisal_crypto.so.2": {},
    cards: [NvmeDrive],
}

/// A call's refusal.
type Refused = NonZeroI32;

/// A failure with no reason: a bare -1, or the entry's null.
const BARE: Refused = NonZeroI32::new(1).expect("not zero");
const EINVAL: Refused = code(libc::EINVAL);
const EBUSY: Refused = code(libc::EBUSY);
const ERANGE: Refused = code(libc::ERANGE);

const fn code(errno: i32) -> Refused {
    NonZeroI32::new(errno).expect("not zero")
}

/// What the library holds in one world.
#[derive(Clone, Default)]
struct Library {
    layer: Layer,
    memory: Memory,
    drives: Drives,
    domains: Domains,
    threads: Threads,
    blocks: Blocks,
}

/// Runs `f` on what the library holds.
fn held<R>(e: &Provider<'_>, f: impl FnOnce(&mut Library) -> R) -> R {
    let file = e.library("libspdk_env_dpdk.so.16.1").expect("invariant: every other file names the env layer's under `needs:`");
    file.state(f)
}
