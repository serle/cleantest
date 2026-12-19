//! The cases, by what they are about, and their order ([`all`]).

mod crash;
mod devices;
mod memory;
mod refusals;
mod share;
mod waits;
mod work;

use cleantest_conformance::{Armed, Stop};

use super::bench::Bench;

pub(super) use crash::{crash, not_started};
pub(super) use devices::reset;
pub(super) use share::{borrow, lend};

type Case<A> = fn(&Bench<'_, A>) -> Result<(), Stop>;

/// Every case that leaves the process able to run the next.
pub(super) fn all<A: Armed>() -> [(&'static str, Case<A>); 30] {
    [
        ("gpu_facts", devices::facts),
        ("gpu_symbols", devices::symbols),
        ("gpu_error_names", devices::error_names),
        ("gpu_contexts", devices::contexts),
        ("gpu_refusals_devices", refusals::devices),
        ("gpu_refusals_memory", refusals::memory),
        ("gpu_refusals_pieces", refusals::pieces),
        ("gpu_refusals_streams", refusals::streams),
        ("gpu_refusals_modules", refusals::modules),
        ("gpu_refused_by_the_world", refusals::by_the_world),
        ("gpu_copies", memory::copies),
        ("gpu_host_register", memory::host_register),
        ("gpu_pointer_facts", memory::pointer_facts),
        ("gpu_memory_by_the_piece", memory::by_the_piece),
        ("gpu_memory_opened_twice", memory::opened_twice),
        ("gpu_dma_buf", memory::dma_buf),
        ("gpu_word_after_work", work::word_after_work),
        ("gpu_stream_order", work::stream_order),
        ("gpu_wait_for_word", work::wait_for_word),
        ("gpu_batch", work::batch),
        ("gpu_not_ready", work::not_ready),
        ("gpu_default_stream", work::default_stream),
        ("gpu_elapsed", work::elapsed),
        ("gpu_torn_copy", work::torn_copy),
        ("gpu_host_functions", work::host_functions),
        ("gpu_stream_destroyed", work::stream_destroyed),
        ("gpu_blocking_calls", waits::blocking),
        ("gpu_calls_that_do_not_wait", waits::prompt),
        ("gpu_queue_full", waits::queue_full),
        ("gpu_context_destroyed", waits::context_destroyed),
    ]
}
