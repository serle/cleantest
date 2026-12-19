//! The logical device and its queues.

use cleantest_sim::provider::{Provider, fake};
use devlib_vulkan as vk;
use devlib_vulkan::abi::{
    VkAllocationCallbacks, VkDevice, VkDeviceCreateInfo, VkDeviceQueueInfo2, VkPhysicalDevice, VkPhysicalDeviceVulkan12Features, VkPhysicalDeviceVulkan13Features, VkQueue, VkResult, VkStructureType,
};

use super::{Kind, Library, OK, Patience, Refused, UNKNOWN, device_number, extension, find, handle, healthy, is_whole, names, no, number, on_card, on_device, place, put, until, working};
use crate::{
    chain::{Chain, array, structure},
    gpu::{Device, misuse},
    model::FAMILIES,
};

#[fake(entry = vk::vkCreateDevice, on = physicalDevice)]
pub(super) unsafe extern "C" fn vkCreateDevice(
    e: &Provider<'_>,
    physicalDevice: VkPhysicalDevice,
    pCreateInfo: *const VkDeviceCreateInfo,
    _pAllocator: *const VkAllocationCallbacks,
    pDevice: *mut VkDevice,
) -> Result<VkResult, Refused> {
    use VkStructureType as Is;
    let call = "vkCreateDevice";
    let (_, card, instance) = on_card(e, physicalDevice, Kind::Physical, call).ok_or(UNKNOWN)?;
    // SAFETY: the caller's structure.
    let info = unsafe { structure(e, call, pCreateInfo, Is::DEVICE_CREATE_INFO) }.ok_or(UNKNOWN)?;
    let known = [Is::PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, Is::PHYSICAL_DEVICE_VULKAN_1_3_FEATURES];
    // SAFETY: its chain.
    let chain = unsafe { Chain::read(e, call, info.pNext, &known) };

    // SAFETY: the array of names the structure gives.
    let asked = unsafe { names(info.ppEnabledExtensionNames, info.enabledExtensionCount) };
    let bits = asked.into_iter().map(extension).try_fold(0, |all, bit| Some(all | bit?));
    let extensions = bits.ok_or(no(VkResult::ERROR_EXTENSION_NOT_PRESENT))?;
    if !is_whole(extensions) {
        e.card(card, |_, out| {
            misuse(
                out,
                "vkCreateDevice-ppEnabledExtensionNames-01387",
                format!("{call}: an extension was asked for without another that it needs"),
            );
        });
    }

    let mut device = Device::default();
    if let Some(at) = chain.find(Is::PHYSICAL_DEVICE_VULKAN_1_2_FEATURES) {
        // SAFETY: found in the caller's chain as this type.
        device.timelines = unsafe { at.cast::<VkPhysicalDeviceVulkan12Features>().read() }.timelineSemaphore != 0;
    }
    if let Some(at) = chain.find(Is::PHYSICAL_DEVICE_VULKAN_1_3_FEATURES) {
        // SAFETY: as above.
        device.synchronization2 = unsafe { at.cast::<VkPhysicalDeviceVulkan13Features>().read() }.synchronization2 != 0;
    }

    let id = device_number(e, extensions);
    // SAFETY: the array of queues the structure gives.
    for asked in unsafe { array(info.pQueueCreateInfos, info.queueCreateInfoCount) } {
        let count = usize::try_from(asked.queueFamilyIndex).ok().and_then(|i| FAMILIES.get(i)).map(|f| f.count);
        let broken = match count {
            None => Some(("VkDeviceQueueCreateInfo-queueFamilyIndex-00381", "a family the card does not have")),
            Some(count) if asked.queueCount > count => Some(("VkDeviceQueueCreateInfo-queueCount-00382", "more queues than the family has")),
            Some(_) if device.queues.contains_key(&(asked.queueFamilyIndex, 0)) => Some(("VkDeviceCreateInfo-queueFamilyIndex-02802", "one family twice")),
            Some(_) => None,
        };
        if let Some((rule, why)) = broken {
            e.card(card, |_, out| misuse(out, rule, format!("{call}: the program asked for {why}")));
            return Err(no(VkResult::ERROR_INITIALIZATION_FAILED));
        }
        for index in 0..asked.queueCount {
            let queue = number(e);
            place(e, queue, Kind::Queue, Some(card), id);
            device.queues.insert((asked.queueFamilyIndex, index), queue);
        }
    }
    e.card(card, |gpu, _| gpu.open(id, device));
    place(e, id, Kind::Device, Some(card), instance);
    // SAFETY: the caller's place for the handle.
    unsafe { put(pDevice, handle(id)) }
}

#[fake(entry = vk::vkDestroyDevice, on = device)]
pub(super) extern "C" fn vkDestroyDevice(e: &Provider<'_>, device: VkDevice, _pAllocator: *const VkAllocationCallbacks) {
    let call = "vkDestroyDevice";
    if device.is_null() {
        return;
    }
    let Some((id, card)) = on_device(e, device, call) else { return };
    e.card(card, |gpu, out| {
        let left = gpu.children(id);
        if !left.is_empty() {
            misuse(out, "vkDestroyDevice-device-05137", format!("{call}: the device still has {}", left.join(", ")));
        }
        gpu.close(id);
    });
    e.state(|l: &mut Library| {
        l.places.retain(|at, p| *at != id && p.parent != id);
        l.spent = false;
    });
}

#[fake(entry = vk::vkDeviceWaitIdle, on = device)]
pub(super) extern "C" fn vkDeviceWaitIdle(e: &Provider<'_>, device: VkDevice) -> Result<VkResult, Refused> {
    let call = "vkDeviceWaitIdle";
    let (id, card) = working(e, device, call)?;
    until(e, (id, card), call, Patience::Endless, |gpu, _| gpu.is_device_idle(id))?;
    healthy(e, card, id)?;
    Ok(OK)
}

#[fake(entry = vk::vkGetDeviceQueue2, on = device)]
pub(super) unsafe extern "C" fn vkGetDeviceQueue2(e: &Provider<'_>, device: VkDevice, pQueueInfo: *const VkDeviceQueueInfo2, pQueue: *mut VkQueue) {
    let call = "vkGetDeviceQueue2";
    let Some((id, card)) = on_device(e, device, call) else { return };
    // SAFETY: the caller's structure.
    let Some(asked) = (unsafe { structure(e, call, pQueueInfo, VkStructureType::DEVICE_QUEUE_INFO_2) }) else {
        return;
    };
    let which = (asked.queueFamilyIndex, asked.queueIndex);
    let found = e.card(card, |gpu, out| {
        let queues = &gpu.device(id)?.queues;
        let rule = if queues.contains_key(&(which.0, 0)) {
            "VkDeviceQueueInfo2-queueIndex-01843"
        } else {
            "VkDeviceQueueInfo2-queueFamilyIndex-01842"
        };
        let queue = queues.get(&which).copied();
        if queue.is_none() {
            misuse(out, rule, format!("{call}: the device was made without queue {} of family {}", which.1, which.0));
        }
        queue
    });
    // SAFETY: the caller's place for the handle.
    let _ = unsafe { put(pQueue, found.map_or(core::ptr::null_mut(), handle)) };
}

#[fake(entry = vk::vkQueueWaitIdle, on = queue)]
pub(super) extern "C" fn vkQueueWaitIdle(e: &Provider<'_>, queue: VkQueue) -> Result<VkResult, Refused> {
    let call = "vkQueueWaitIdle";
    let (id, place) = find(e, queue, Kind::Queue, call).ok_or(UNKNOWN)?;
    let (device, card) = working(e, handle(place.parent), call)?;
    until(e, (device, card), call, Patience::Endless, |gpu, _| gpu.is_idle(id))?;
    healthy(e, card, device)?;
    Ok(OK)
}
