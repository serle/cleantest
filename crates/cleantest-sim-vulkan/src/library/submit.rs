//! `vkQueueSubmit2`: what a program gives a queue to do.

use cleantest_sim::provider::{Provider, fake};
use devlib_vulkan as vk;
use devlib_vulkan::abi::{VkFence, VkQueue, VkResult, VkSemaphoreSubmitInfo, VkStructureType, VkSubmitInfo2};

use super::{Kind, OK, Refused, UNKNOWN, id, no, on_card};
use crate::{
    chain::{Chain, array, structure},
    gpu::{At, Batch},
};

/// The semaphores of a batch.
///
/// # Safety
///
/// `at` is valid for reads of `len` structures.
unsafe fn semaphores(at: *const VkSemaphoreSubmitInfo, len: u32) -> Vec<At> {
    // SAFETY: the caller's.
    let list = unsafe { array(at, len) };
    list.into_iter()
        .map(|s| At {
            semaphore: id(s.semaphore),
            value: s.value,
            stages: s.stageMask,
        })
        .collect()
}

#[fake(entry = vk::vkQueueSubmit2, on = queue)]
pub(super) unsafe extern "C" fn vkQueueSubmit2(e: &Provider<'_>, queue: VkQueue, submitCount: u32, pSubmits: *const VkSubmitInfo2, fence: VkFence) -> Result<VkResult, Refused> {
    let call = "vkQueueSubmit2";
    let (queue, card, _) = on_card(e, queue, Kind::Queue, call).ok_or(UNKNOWN)?;
    let mut batches = Vec::new();
    for i in 0..submitCount as usize {
        let at = pSubmits.wrapping_add(i);
        // SAFETY: the caller's array of `submitCount` structures.
        let submit = unsafe { structure(e, call, at, VkStructureType::SUBMIT_INFO_2) }.ok_or(UNKNOWN)?;
        // SAFETY: its chain.
        unsafe { Chain::read(e, call, submit.pNext, &[]) };
        // SAFETY: the array the structure gives, with its count.
        let commands = unsafe { array(submit.pCommandBufferInfos, submit.commandBufferInfoCount) };
        batches.push(Batch {
            // SAFETY: as above.
            waits: unsafe { semaphores(submit.pWaitSemaphoreInfos, submit.waitSemaphoreInfoCount) },
            commands: commands.into_iter().map(|c| id(c.commandBuffer)).collect(),
            // SAFETY: as above.
            signals: unsafe { semaphores(submit.pSignalSemaphoreInfos, submit.signalSemaphoreInfoCount) },
        });
    }
    let fence = (!fence.is_null()).then(|| id(fence));
    e.card(card, |gpu, out| gpu.submit(queue, batches, fence, out)).map_err(no)?;
    Ok(OK)
}
