//! What the card says of itself, against what the simulated one was made from.

use cleantest_conformance::{Armed, Stop};
use devlib_vulkan::{BufferUse, Exports, Properties, abi::VkFormat};

use crate::{
    conformance::bench::{Bench, made, require},
    model,
};

/// The memory types, the queue families, the limits and what may be shared.
pub(super) fn of_the_card<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let facts = bench.card.facts();
    let types: Vec<_> = facts.memory_types.0.iter().map(|t| (t.heap, t.properties.bits())).collect();
    let known: Vec<_> = model::TYPES.iter().map(|t| (t.heap, t.properties.0)).collect();
    require(types == known, || format!("the memory types are {types:x?}, not {known:x?}"))?;

    // How much memory the host has is the machine's.
    let heaps: Vec<_> = facts.heaps.iter().map(|h| (h.device_local, h.device_local.then_some(h.size))).collect();
    require(heaps == [(true, Some(model::HEAPS[0])), (false, None)], || format!("the heaps are {:?}", facts.heaps))?;

    let families: Vec<_> = facts.queue_families.iter().map(|f| (f.flags.0, f.count)).collect();
    let known: Vec<_> = model::FAMILIES.iter().map(|f| (f.flags.0, f.count)).collect();
    require(families == known, || format!("the queue families are {families:x?}, not {known:x?}"))?;

    let limits = (facts.max_allocation, facts.min_imported_host_pointer_alignment);
    require(limits == (model::LARGEST, model::HOST_PAGE), || format!("the limits are {limits:?}"))?;
    let missing: Vec<_> = model::EXTENSIONS.iter().filter(|(name, _)| !facts.offers(name)).collect();
    require(missing.is_empty(), || format!("the card lacks {missing:?}"))?;
    let shared = facts.semaphore_exports;
    let all = shared.timeline_opaque_fd && shared.binary_opaque_fd && shared.binary_sync_fd && !shared.timeline_sync_fd;
    require(all, || format!("semaphores are shared as {shared:?}"))
}

/// The modifiers of each format, in order, with what an image of each may be used for.
pub(super) fn modifiers<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    for format in [4, 9, 16, 37, 44, 50, 58, 64, 97].map(VkFormat) {
        let listed = made("the modifiers", bench.card.format_modifiers(format))?;
        let listed: Vec<_> = listed.iter().map(|m| (m.modifier, m.planes, m.features.0)).collect();
        let known: Vec<_> = model::modifiers().map(|m| (m, 1, model::features(format, m))).collect();
        require(listed == known, || format!("format {} has {listed:x?}, not {known:x?}", format.0))?;
    }
    Ok(())
}

/// A buffer needs its size rounded up, and fewer types when it is shared.
pub(super) fn buffer_needs<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    for size in [1, 16, 100, 4096, 65_537] {
        for exports in [Exports::empty(), Exports::OPAQUE_FD, Exports::DMA_BUF] {
            let of = BufferUse {
                size,
                exports,
                ..BufferUse::storage()
            };
            let needs = made("what a buffer needs", program.device.buffer_requirements(&of))?;
            let known = (
                size.next_multiple_of(model::BUFFER_ALIGNMENT),
                model::BUFFER_ALIGNMENT,
                model::buffer_types(exports != Exports::empty()),
            );
            let seen = (needs.size, needs.alignment, needs.memory_types);
            require(seen == known, || format!("a buffer of {size} bytes shared as {exports:?} needs {seen:?}, not {known:?}"))?;
        }
    }
    let local = program.memory_type(4096, Exports::empty(), Properties::DEVICE_LOCAL)?;
    require(local == 1, || format!("the first type of the card's memory is {local}"))
}
