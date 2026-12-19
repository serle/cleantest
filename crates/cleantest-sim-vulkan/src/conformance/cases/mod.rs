//! The cases, by what they are about, and their order ([`all`]).

mod copies;
mod facts;
mod images;
mod imports;
mod memory;
mod processes;
mod refusals;
mod sync;

use cleantest_conformance::{Armed, Stop};
use worldports::ShareFds;

pub(super) use processes::{borrow, lend};

use super::bench::Bench;

type Case<A> = fn(&Bench<'_, A>) -> Result<(), Stop>;

/// Every case in the order it runs: the one that takes the card away is last.
pub(super) fn all<A: Armed<World: ShareFds>>() -> [(&'static str, Case<A>); 38] {
    [
        ("vk_facts", facts::of_the_card),
        ("vk_modifiers", facts::modifiers),
        ("vk_buffer_needs", facts::buffer_needs),
        ("vk_memory_host_and_card", memory::host_and_card),
        ("vk_memory_opaque", memory::opaque),
        ("vk_memory_opaque_outlives", memory::opaque_outlives),
        ("vk_memory_opaque_host", memory::opaque_host),
        ("vk_memory_dma_buf", memory::dma_buf),
        ("vk_memory_dma_buf_host", memory::dma_buf_host),
        ("vk_memory_host_pointer", memory::host_pointer),
        ("vk_fill_within_its_range", copies::fill_within_its_range),
        ("vk_copies_in_order", copies::in_order),
        ("vk_copy_by_the_piece", copies::by_the_piece),
        ("vk_copy_queue", copies::copy_queue),
        ("vk_handed_between_devices", copies::handed_between_devices),
        ("vk_image_there_and_back", images::there_and_back),
        ("vk_image_places", images::places),
        ("vk_image_picked", images::picked),
        ("vk_timeline", sync::timeline),
        ("vk_timeline_shared", sync::timeline_shared),
        ("vk_submit_held", sync::held),
        ("vk_submit_order", sync::order),
        ("vk_queues_chained", sync::queues_chained),
        ("vk_binary", sync::binary),
        ("vk_sync_file", sync::sync_file),
        ("vk_fence", sync::fence),
        ("vk_fence_sync_file", sync::fence_sync_file),
        ("vk_instance_refused", refusals::instance),
        ("vk_device_refused", refusals::device),
        ("vk_memory_refused", refusals::memory),
        ("vk_export_refused", refusals::export),
        ("vk_import_refused", refusals::import),
        ("vk_image_refused", refusals::image),
        ("vk_submit_refused", refusals::submit),
        ("vk_import_wrong_kind", imports::wrong_kind),
        ("vk_import_semaphore_wrong_kind", imports::semaphore_wrong_kind),
        ("vk_import_too_long", imports::too_long),
        ("vk_device_lost", sync::device_lost),
    ]
}
