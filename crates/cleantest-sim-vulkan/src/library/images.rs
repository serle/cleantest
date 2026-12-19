//! Buffers and images: what each needs of its memory, how it is bound, where its texels lie.

use cleantest_sim::provider::{Provider, fake};
use devlib_vulkan as vk;
use devlib_vulkan::abi::{
    VK_IMAGE_TYPE_2D, VkAllocationCallbacks, VkBindBufferMemoryInfo, VkBindImageMemoryInfo, VkBuffer, VkBufferCreateInfo, VkDevice, VkDeviceBufferMemoryRequirements, VkExternalMemoryBufferCreateInfo,
    VkExternalMemoryImageCreateInfo, VkImage, VkImageAspectFlags, VkImageCreateInfo, VkImageDrmFormatModifierListCreateInfoEXT, VkImageDrmFormatModifierPropertiesEXT, VkImageLayout,
    VkImageMemoryRequirementsInfo2, VkImageSubresource, VkImageTiling, VkMemoryRequirements, VkMemoryRequirements2, VkResult, VkSampleCountFlags, VkSharingMode, VkStructureType, VkSubresourceLayout,
};

use super::{OK, Refused, UNKNOWN, extended, handle, id, no, number, on_device, put};
use crate::{
    chain::{Chain, array, structure},
    gpu::{Buffer, Image, Needs, misuse},
    layout::{Layout, pick, texel},
    model,
};

/// A buffer's structure, and the handle types its chain says it is shared as.
///
/// # Safety
///
/// `info` is null or a live structure with a valid chain.
unsafe fn buffer(e: &Provider<'_>, call: &str, info: *const VkBufferCreateInfo) -> Option<(VkBufferCreateInfo, u32)> {
    use VkStructureType as Is;
    // SAFETY: the caller's structure.
    let info = unsafe { structure(e, call, info, Is::BUFFER_CREATE_INFO) }?;
    // SAFETY: its chain.
    let chain = unsafe { Chain::read(e, call, info.pNext, &[Is::EXTERNAL_MEMORY_BUFFER_CREATE_INFO]) };
    let external = chain
        .find(Is::EXTERNAL_MEMORY_BUFFER_CREATE_INFO)
        // SAFETY: found in the caller's chain as this type.
        .map_or(0, |at| unsafe { at.cast::<VkExternalMemoryBufferCreateInfo>().read() }.handleTypes.0);
    Some((info, external))
}

/// Answers what a resource needs, in the structure the program gave.
///
/// # Safety
///
/// `at` is null or a live structure.
unsafe fn answer_needs(e: &Provider<'_>, call: &str, at: *mut VkMemoryRequirements2, needs: Needs) {
    // SAFETY: the caller's.
    let Some(mut answer) = (unsafe { structure(e, call, at.cast_const(), VkStructureType::MEMORY_REQUIREMENTS_2) }) else {
        return;
    };
    // SAFETY: its chain.
    unsafe { Chain::read(e, call, answer.pNext, &[]) };
    answer.memoryRequirements = VkMemoryRequirements {
        size: needs.size,
        alignment: needs.alignment,
        memoryTypeBits: needs.types,
    };
    // SAFETY: the caller's, read above.
    unsafe { at.write(answer) };
}

#[fake(entry = vk::vkGetDeviceBufferMemoryRequirements, on = device)]
pub(super) unsafe extern "C" fn vkGetDeviceBufferMemoryRequirements(
    e: &Provider<'_>,
    device: VkDevice,
    pInfo: *const VkDeviceBufferMemoryRequirements,
    pMemoryRequirements: *mut VkMemoryRequirements2,
) {
    let call = "vkGetDeviceBufferMemoryRequirements";
    if on_device(e, device, call).is_none() {
        return;
    }
    // SAFETY: the caller's structure.
    let Some(asked) = (unsafe { structure(e, call, pInfo, VkStructureType::DEVICE_BUFFER_MEMORY_REQUIREMENTS) }) else {
        return;
    };
    // SAFETY: the structure it points to.
    let Some((info, external)) = (unsafe { buffer(e, call, asked.pCreateInfo) }) else { return };
    // SAFETY: the caller's structure.
    unsafe { answer_needs(e, call, pMemoryRequirements, Needs::of_buffer(info.size, external)) };
}

#[fake(entry = vk::vkCreateBuffer, on = device)]
pub(super) unsafe extern "C" fn vkCreateBuffer(
    e: &Provider<'_>,
    device: VkDevice,
    pCreateInfo: *const VkBufferCreateInfo,
    _pAllocator: *const VkAllocationCallbacks,
    pBuffer: *mut VkBuffer,
) -> Result<VkResult, Refused> {
    let call = "vkCreateBuffer";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    // SAFETY: the caller's structure.
    let (info, external) = unsafe { buffer(e, call, pCreateInfo) }.ok_or(UNKNOWN)?;
    if info.size == 0 {
        e.card(card, |_, out| misuse(out, "VkBufferCreateInfo-size-00912", format!("{call}: the size is 0")));
        return Err(UNKNOWN);
    }
    let buffer = Buffer {
        device: owner,
        size: info.size,
        usage: info.usage.0,
        external,
        exclusive: info.sharingMode == VkSharingMode::EXCLUSIVE,
        bound: None,
        outside: Vec::new(),
    };
    let id = number(e);
    e.card(card, |gpu, _| gpu.buffers.insert(id, buffer));
    // SAFETY: the caller's place for the handle.
    unsafe { put(pBuffer, handle(id)) }
}

#[fake(entry = vk::vkDestroyBuffer, on = buffer)]
pub(super) extern "C" fn vkDestroyBuffer(e: &Provider<'_>, device: VkDevice, buffer: VkBuffer, _pAllocator: *const VkAllocationCallbacks) {
    if let Some((owner, card)) = on_device(e, device, "vkDestroyBuffer")
        && !buffer.is_null()
    {
        e.card(card, |gpu, out| gpu.destroy_buffer(owner, id(buffer), out));
    }
}

#[fake(entry = vk::vkBindBufferMemory2, on = device)]
pub(super) unsafe extern "C" fn vkBindBufferMemory2(e: &Provider<'_>, device: VkDevice, bindInfoCount: u32, pBindInfos: *const VkBindBufferMemoryInfo) -> Result<VkResult, Refused> {
    let call = "vkBindBufferMemory2";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    for i in 0..bindInfoCount as usize {
        let at = pBindInfos.wrapping_add(i);
        // SAFETY: the caller's array of `bindInfoCount` structures.
        let bind = unsafe { structure(e, call, at, VkStructureType::BIND_BUFFER_MEMORY_INFO) }.ok_or(UNKNOWN)?;
        e.card(card, |gpu, out| gpu.bind_buffer(owner, id(bind.buffer), id(bind.memory), bind.memoryOffset, out));
    }
    Ok(OK)
}

#[fake(entry = vk::vkCreateImage, on = device)]
pub(super) unsafe extern "C" fn vkCreateImage(
    e: &Provider<'_>,
    device: VkDevice,
    pCreateInfo: *const VkImageCreateInfo,
    _pAllocator: *const VkAllocationCallbacks,
    pImage: *mut VkImage,
) -> Result<VkResult, Refused> {
    use VkStructureType as Is;
    let call = "vkCreateImage";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    // SAFETY: the caller's structure.
    let info = unsafe { structure(e, call, pCreateInfo, Is::IMAGE_CREATE_INFO) }.ok_or(UNKNOWN)?;
    let known = [Is::EXTERNAL_MEMORY_IMAGE_CREATE_INFO, Is::IMAGE_DRM_FORMAT_MODIFIER_LIST_CREATE_INFO_EXT];
    // SAFETY: its chain.
    let chain = unsafe { Chain::read(e, call, info.pNext, &known) };
    let external = chain
        .find(Is::EXTERNAL_MEMORY_IMAGE_CREATE_INFO)
        // SAFETY: found in the caller's chain as this type.
        .map_or(0, |at| unsafe { at.cast::<VkExternalMemoryImageCreateInfo>().read() }.handleTypes.0);
    let list = chain
        .find(Is::IMAGE_DRM_FORMAT_MODIFIER_LIST_CREATE_INFO_EXT)
        // SAFETY: as above.
        .map(|at| unsafe { at.cast::<VkImageDrmFormatModifierListCreateInfoEXT>().read() });
    let simple = info.mipLevels == 1 && info.arrayLayers == 1 && info.samples == VkSampleCountFlags(1) && info.imageType == VK_IMAGE_TYPE_2D && info.extent.depth == 1;
    if info.tiling != VkImageTiling::DRM_FORMAT_MODIFIER_EXT || !simple {
        e.fail(format!(
            "{call}: the simulated driver has images of two dimensions, one level, one layer and one sample, placed by a format modifier, and no other"
        ));
        return Err(no(VkResult::ERROR_FEATURE_NOT_PRESENT));
    }
    extended(e, owner, model::MODIFIERS, "an image with a format modifier")?;
    let refuse = |rule: &str, why: &str| {
        e.card(card, |_, out| misuse(out, rule, format!("{call}: {why}")));
        UNKNOWN
    };
    let list = list.ok_or_else(|| refuse("VkImageCreateInfo-tiling-02261", "no list of modifiers was given"))?;
    // SAFETY: the array the structure gives.
    let offered = unsafe { array(list.pDrmFormatModifiers, list.drmFormatModifierCount) };
    let unfit = || {
        refuse(
            "VkImageDrmFormatModifierListCreateInfoEXT-pDrmFormatModifiers-02263",
            "a modifier of the list does not go with the format",
        )
    };
    let texel = texel(info.format).ok_or_else(unfit)?;
    if !offered.iter().all(|m| model::modifiers().any(|known| known == *m)) {
        return Err(unfit());
    }
    let modifier = pick(&offered, info.extent.height).ok_or_else(unfit)?;
    let image = Image {
        device: owner,
        width: info.extent.width,
        height: info.extent.height,
        usage: info.usage.0,
        external,
        exclusive: info.sharingMode == VkSharingMode::EXCLUSIVE,
        places: Layout::new(modifier, texel, info.extent.width, info.extent.height),
        bound: None,
        layout: VkImageLayout::UNDEFINED,
        outside: false,
    };
    let id = number(e);
    e.card(card, |gpu, _| gpu.images.insert(id, image));
    // SAFETY: the caller's place for the handle.
    unsafe { put(pImage, handle(id)) }
}

#[fake(entry = vk::vkDestroyImage, on = image)]
pub(super) extern "C" fn vkDestroyImage(e: &Provider<'_>, device: VkDevice, image: VkImage, _pAllocator: *const VkAllocationCallbacks) {
    if let Some((owner, card)) = on_device(e, device, "vkDestroyImage")
        && !image.is_null()
    {
        e.card(card, |gpu, out| gpu.destroy_image(owner, id(image), out));
    }
}

/// Where an image's texels lie, and what it needs.
fn image(e: &Provider<'_>, device: VkDevice, image: VkImage, call: &str) -> Option<(Layout, Needs)> {
    let (owner, card) = on_device(e, device, call)?;
    e.card(card, |gpu, out| gpu.get::<Image>(owner, id(image), call, out).map(|i| (i.places, i.needs())))
}

#[fake(entry = vk::vkGetImageMemoryRequirements2, on = device)]
pub(super) unsafe extern "C" fn vkGetImageMemoryRequirements2(e: &Provider<'_>, device: VkDevice, pInfo: *const VkImageMemoryRequirementsInfo2, pMemoryRequirements: *mut VkMemoryRequirements2) {
    let call = "vkGetImageMemoryRequirements2";
    // SAFETY: the caller's structure.
    let Some(asked) = (unsafe { structure(e, call, pInfo, VkStructureType::IMAGE_MEMORY_REQUIREMENTS_INFO_2) }) else {
        return;
    };
    let Some((_, needs)) = image(e, device, asked.image, call) else { return };
    // SAFETY: the caller's structure.
    unsafe { answer_needs(e, call, pMemoryRequirements, needs) };
}

#[fake(entry = vk::vkBindImageMemory2, on = device)]
pub(super) unsafe extern "C" fn vkBindImageMemory2(e: &Provider<'_>, device: VkDevice, bindInfoCount: u32, pBindInfos: *const VkBindImageMemoryInfo) -> Result<VkResult, Refused> {
    let call = "vkBindImageMemory2";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    for i in 0..bindInfoCount as usize {
        let at = pBindInfos.wrapping_add(i);
        // SAFETY: the caller's array of `bindInfoCount` structures.
        let bind = unsafe { structure(e, call, at, VkStructureType::BIND_IMAGE_MEMORY_INFO) }.ok_or(UNKNOWN)?;
        e.card(card, |gpu, out| gpu.bind_image(owner, id(bind.image), id(bind.memory), bind.memoryOffset, out));
    }
    Ok(OK)
}

#[fake(entry = vk::vkGetImageSubresourceLayout, on = image)]
pub(super) unsafe extern "C" fn vkGetImageSubresourceLayout(e: &Provider<'_>, device: VkDevice, image: VkImage, pSubresource: *const VkImageSubresource, pLayout: *mut VkSubresourceLayout) {
    let call = "vkGetImageSubresourceLayout";
    let Some((places, _)) = self::image(e, device, image, call) else { return };
    if pSubresource.is_null() {
        return e.fail(format!("{call} was given no subresource"));
    }
    // SAFETY: the caller's structure, not null.
    let asked = unsafe { pSubresource.read() };
    if asked.aspectMask != VkImageAspectFlags::MEMORY_PLANE_0_BIT_EXT {
        e.fail(format!(
            "{call}: aspect {:#x} is no memory plane of the image, which has one (VUID-vkGetImageSubresourceLayout-tiling-09433)",
            asked.aspectMask.0
        ));
    }
    let layout = VkSubresourceLayout {
        offset: 0,
        size: places.size,
        rowPitch: places.pitch,
        arrayPitch: 0,
        depthPitch: 0,
    };
    // SAFETY: the caller's place for the layout.
    let _ = unsafe { put(pLayout, layout) };
}

#[fake(entry = vk::vkGetImageDrmFormatModifierPropertiesEXT, on = image)]
pub(super) unsafe extern "C" fn vkGetImageDrmFormatModifierPropertiesEXT(
    e: &Provider<'_>,
    device: VkDevice,
    image: VkImage,
    pProperties: *mut VkImageDrmFormatModifierPropertiesEXT,
) -> Result<VkResult, Refused> {
    let call = "vkGetImageDrmFormatModifierPropertiesEXT";
    let (places, _) = self::image(e, device, image, call).ok_or(UNKNOWN)?;
    let is = VkStructureType::IMAGE_DRM_FORMAT_MODIFIER_PROPERTIES_EXT;
    // SAFETY: the caller's structure.
    let mut answer = unsafe { structure(e, call, pProperties.cast_const(), is) }.ok_or(UNKNOWN)?;
    answer.drmFormatModifier = places.modifier;
    // SAFETY: the caller's structure, read above.
    unsafe { put(pProperties, answer) }
}
