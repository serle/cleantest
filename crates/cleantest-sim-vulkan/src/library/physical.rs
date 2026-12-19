//! What a physical device is and can do, as the A1000 answers.

use core::ffi::{CStr, c_char, c_void};

use cleantest_sim::{
    device::Card,
    provider::{Provider, fake},
};
use devlib_vulkan as vk;
use devlib_vulkan::abi::{
    VK_IMAGE_TYPE_2D, VkDrmFormatModifierPropertiesEXT, VkDrmFormatModifierPropertiesListEXT, VkExtensionProperties, VkExtent3D, VkExternalBufferProperties, VkExternalImageFormatProperties,
    VkExternalMemoryFeatureFlags, VkExternalMemoryHandleTypeFlags, VkExternalMemoryProperties, VkExternalSemaphoreFeatureFlags, VkExternalSemaphoreHandleTypeFlags, VkExternalSemaphoreProperties,
    VkFormat, VkFormatFeatureFlags, VkFormatProperties, VkFormatProperties2, VkImageFormatProperties, VkImageFormatProperties2, VkImageTiling, VkMemoryHeap, VkMemoryHeapFlags, VkMemoryType,
    VkPhysicalDevice, VkPhysicalDeviceExternalBufferInfo, VkPhysicalDeviceExternalImageFormatInfo, VkPhysicalDeviceExternalMemoryHostPropertiesEXT, VkPhysicalDeviceExternalSemaphoreInfo,
    VkPhysicalDeviceFeatures2, VkPhysicalDeviceIDProperties, VkPhysicalDeviceImageDrmFormatModifierInfoEXT, VkPhysicalDeviceImageFormatInfo2, VkPhysicalDeviceMaintenance3Properties,
    VkPhysicalDeviceMemoryBudgetPropertiesEXT, VkPhysicalDeviceMemoryProperties, VkPhysicalDeviceMemoryProperties2, VkPhysicalDeviceProperties, VkPhysicalDeviceProperties2, VkPhysicalDeviceType,
    VkPhysicalDeviceVulkan12Features, VkPhysicalDeviceVulkan13Features, VkQueueFamilyProperties, VkQueueFamilyProperties2, VkResult, VkSampleCountFlags, VkSemaphoreType, VkSemaphoreTypeCreateInfo,
    VkStructureType,
};

use super::{Kind, OK, Refused, UNKNOWN, no, on_card, put_list};
use crate::{
    chain::{Chain, structure},
    gpu::Gpu,
    layout::{LINEAR, TILED, texel},
    measured,
    model::{self, EXTENSIONS, FAMILIES, HEAPS, HOST_PAGE, LARGEST, SHARED_AS, TYPES},
};

fn physical(e: &Provider<'_>, device: VkPhysicalDevice, call: &str) -> Option<Card<Gpu>> {
    on_card(e, device, Kind::Physical, call).map(|(_, card, _)| card)
}

/// Copies a C string into a fixed array, whose rest is zero.
fn text<const N: usize>(text: &CStr) -> [c_char; N] {
    let mut into = [0; N];
    for (to, from) in into.iter_mut().zip(text.to_bytes()) {
        *to = from.cast_signed();
    }
    into
}

/// The chain of a structure the program gave to be filled: its type is checked, and what is
/// chained to it found.
///
/// # Safety
///
/// `at` is null, or a live `T` that begins as every Vulkan structure does.
unsafe fn filled<T: Copy>(e: &Provider<'_>, call: &str, at: *mut T, is: VkStructureType, next: impl Fn(&T) -> *mut c_void, known: &[VkStructureType]) -> Option<Chain> {
    // SAFETY: the caller's.
    let given = unsafe { structure(e, call, at.cast_const(), is) }?;
    // SAFETY: the caller's structure, and its chain.
    Some(unsafe { Chain::read(e, call, next(&given), known) })
}

/// Fills a structure of a chain, whose type and next stay as they are.
///
/// # Safety
///
/// `at` was found in a chain as a `T`, which is live and the caller's to write.
unsafe fn fill<T: Copy>(at: *const c_void, with: impl FnOnce(&mut T)) {
    let at = at.cast_mut().cast::<T>();
    // SAFETY: the caller's.
    let mut value = unsafe { at.read() };
    with(&mut value);
    // SAFETY: the caller's.
    unsafe { at.write(value) };
}

/// A GPU's UUID in bytes: `GPU-7e0cbf16-3c7c-11f1-b0c4-0242ac120002`.
fn uuid(text: &str) -> [u8; 16] {
    let digits: Vec<char> = text.trim_start_matches("GPU-").chars().filter(char::is_ascii_hexdigit).collect();
    let digit = |i: usize| digits.get(i).and_then(|d| d.to_digit(16)).and_then(|d| u8::try_from(d).ok()).unwrap_or(0);
    core::array::from_fn(|i| digit(2 * i) << 4 | digit(2 * i + 1))
}

#[fake(entry = vk::vkGetPhysicalDeviceProperties2, on = physicalDevice)]
pub(super) unsafe extern "C" fn vkGetPhysicalDeviceProperties2(e: &Provider<'_>, physicalDevice: VkPhysicalDevice, pProperties: *mut VkPhysicalDeviceProperties2) {
    use VkStructureType as Is;
    let call = "vkGetPhysicalDeviceProperties2";
    let Some(card) = physical(e, physicalDevice, call) else { return };
    let known = [
        Is::PHYSICAL_DEVICE_ID_PROPERTIES,
        Is::PHYSICAL_DEVICE_MAINTENANCE_3_PROPERTIES,
        Is::PHYSICAL_DEVICE_EXTERNAL_MEMORY_HOST_PROPERTIES_EXT,
    ];
    // SAFETY: the caller's structure.
    let Some(chain) = (unsafe { filled(e, call, pProperties, Is::PHYSICAL_DEVICE_PROPERTIES_2, |p| p.pNext, &known) }) else {
        return;
    };
    let gpu = uuid(&e.card(card, |gpu, _| gpu.uuid.clone()));
    if let Some(at) = chain.find(Is::PHYSICAL_DEVICE_ID_PROPERTIES) {
        let with = |p: &mut VkPhysicalDeviceIDProperties| {
            p.deviceUUID = gpu;
            p.driverUUID = model::DRIVER_UUID;
            p.deviceLUIDValid = 0;
        };
        // SAFETY: found in the caller's chain as this type.
        unsafe { fill(at, with) };
    }
    if let Some(at) = chain.find(Is::PHYSICAL_DEVICE_MAINTENANCE_3_PROPERTIES) {
        let with = |p: &mut VkPhysicalDeviceMaintenance3Properties| {
            p.maxPerSetDescriptors = u32::MAX;
            p.maxMemoryAllocationSize = LARGEST;
        };
        // SAFETY: as above.
        unsafe { fill(at, with) };
    }
    if let Some(at) = chain.find(Is::PHYSICAL_DEVICE_EXTERNAL_MEMORY_HOST_PROPERTIES_EXT) {
        let with = |p: &mut VkPhysicalDeviceExternalMemoryHostPropertiesEXT| p.minImportedHostPointerAlignment = HOST_PAGE;
        // SAFETY: as above.
        unsafe { fill(at, with) };
    }
    let properties = VkPhysicalDeviceProperties {
        apiVersion: model::API,
        driverVersion: model::DRIVER,
        vendorID: model::VENDOR,
        deviceID: model::DEVICE,
        deviceType: VkPhysicalDeviceType::DISCRETE_GPU,
        deviceName: text(model::NAME),
        pipelineCacheUUID: gpu,
        limits: measured::limits(),
        ..Default::default()
    };
    // SAFETY: the caller's structure, checked above.
    unsafe { fill(pProperties.cast_const().cast(), |p: &mut VkPhysicalDeviceProperties2| p.properties = properties) };
}

#[fake(entry = vk::vkGetPhysicalDeviceMemoryProperties2, on = physicalDevice)]
pub(super) unsafe extern "C" fn vkGetPhysicalDeviceMemoryProperties2(e: &Provider<'_>, physicalDevice: VkPhysicalDevice, pMemoryProperties: *mut VkPhysicalDeviceMemoryProperties2) {
    use VkStructureType as Is;
    let call = "vkGetPhysicalDeviceMemoryProperties2";
    let Some(card) = physical(e, physicalDevice, call) else { return };
    let known = [Is::PHYSICAL_DEVICE_MEMORY_BUDGET_PROPERTIES_EXT];
    // SAFETY: the caller's structure.
    let Some(chain) = (unsafe { filled(e, call, pMemoryProperties, Is::PHYSICAL_DEVICE_MEMORY_PROPERTIES_2, |p| p.pNext, &known) }) else {
        return;
    };
    let used = e.card(card, |gpu, out| gpu.used(out));
    if let Some(at) = chain.find(Is::PHYSICAL_DEVICE_MEMORY_BUDGET_PROPERTIES_EXT) {
        let with = |p: &mut VkPhysicalDeviceMemoryBudgetPropertiesEXT| {
            p.heapBudget = core::array::from_fn(|i| HEAPS.get(i).copied().unwrap_or(0));
            p.heapUsage = core::array::from_fn(|i| used.get(i).copied().unwrap_or(0));
        };
        // SAFETY: found in the caller's chain as this type.
        unsafe { fill(at, with) };
    }
    let properties = VkPhysicalDeviceMemoryProperties {
        memoryTypeCount: 6,
        memoryTypes: core::array::from_fn(|i| {
            TYPES.get(i).map_or_else(VkMemoryType::default, |t| VkMemoryType {
                propertyFlags: t.properties,
                heapIndex: t.heap,
            })
        }),
        memoryHeapCount: 2,
        memoryHeaps: core::array::from_fn(|i| {
            HEAPS.get(i).map_or_else(VkMemoryHeap::default, |size| VkMemoryHeap {
                size: *size,
                flags: if i == 0 { VkMemoryHeapFlags::DEVICE_LOCAL_BIT } else { VkMemoryHeapFlags::empty() },
            })
        }),
    };
    // SAFETY: the caller's structure, checked above.
    unsafe { fill(pMemoryProperties.cast_const().cast(), |p: &mut VkPhysicalDeviceMemoryProperties2| p.memoryProperties = properties) };
}

#[fake(entry = vk::vkGetPhysicalDeviceQueueFamilyProperties2, on = physicalDevice)]
pub(super) unsafe extern "C" fn vkGetPhysicalDeviceQueueFamilyProperties2(
    e: &Provider<'_>,
    physicalDevice: VkPhysicalDevice,
    pQueueFamilyPropertyCount: *mut u32,
    pQueueFamilyProperties: *mut VkQueueFamilyProperties2,
) {
    let call = "vkGetPhysicalDeviceQueueFamilyProperties2";
    if physical(e, physicalDevice, call).is_none() || pQueueFamilyPropertyCount.is_null() {
        return;
    }
    let all = FAMILIES.map(|f| VkQueueFamilyProperties {
        queueFlags: f.flags,
        queueCount: f.count,
        timestampValidBits: f.timestamp,
        minImageTransferGranularity: VkExtent3D { width: 1, height: 1, depth: 1 },
    });
    if pQueueFamilyProperties.is_null() {
        // SAFETY: the caller's count.
        unsafe { pQueueFamilyPropertyCount.write(6) };
        return;
    }
    // SAFETY: the caller's count.
    let room = unsafe { pQueueFamilyPropertyCount.read() }.min(6);
    for (i, family) in all.iter().take(room as usize).enumerate() {
        let at = pQueueFamilyProperties.wrapping_add(i);
        // SAFETY: below the count the caller gave.
        if unsafe { filled(e, call, at, VkStructureType::QUEUE_FAMILY_PROPERTIES_2, |p| p.pNext, &[]) }.is_some() {
            // SAFETY: as above.
            unsafe { fill(at.cast_const().cast(), |p: &mut VkQueueFamilyProperties2| p.queueFamilyProperties = *family) };
        }
    }
    // SAFETY: the caller's count.
    unsafe { pQueueFamilyPropertyCount.write(room) };
}

#[fake(entry = vk::vkGetPhysicalDeviceFeatures2, on = physicalDevice)]
pub(super) unsafe extern "C" fn vkGetPhysicalDeviceFeatures2(e: &Provider<'_>, physicalDevice: VkPhysicalDevice, pFeatures: *mut VkPhysicalDeviceFeatures2) {
    use VkStructureType as Is;
    let call = "vkGetPhysicalDeviceFeatures2";
    if physical(e, physicalDevice, call).is_none() {
        return;
    }
    let known = [Is::PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, Is::PHYSICAL_DEVICE_VULKAN_1_3_FEATURES];
    // SAFETY: the caller's structure.
    let Some(chain) = (unsafe { filled(e, call, pFeatures, Is::PHYSICAL_DEVICE_FEATURES_2, |p| p.pNext, &known) }) else {
        return;
    };
    if let Some(at) = chain.find(Is::PHYSICAL_DEVICE_VULKAN_1_2_FEATURES) {
        let with = |p: &mut VkPhysicalDeviceVulkan12Features| {
            *p = VkPhysicalDeviceVulkan12Features {
                pNext: p.pNext,
                ..measured::features12()
            };
        };
        // SAFETY: found in the caller's chain as this type.
        unsafe { fill(at, with) };
    }
    if let Some(at) = chain.find(Is::PHYSICAL_DEVICE_VULKAN_1_3_FEATURES) {
        let with = |p: &mut VkPhysicalDeviceVulkan13Features| {
            *p = VkPhysicalDeviceVulkan13Features {
                pNext: p.pNext,
                ..measured::features13()
            };
        };
        // SAFETY: as above.
        unsafe { fill(at, with) };
    }
    // SAFETY: the caller's structure, checked above.
    unsafe { fill(pFeatures.cast_const().cast(), |p: &mut VkPhysicalDeviceFeatures2| p.features = measured::features()) };
}

#[fake(entry = vk::vkEnumerateDeviceExtensionProperties, on = physicalDevice)]
pub(super) unsafe extern "C" fn vkEnumerateDeviceExtensionProperties(
    e: &Provider<'_>,
    physicalDevice: VkPhysicalDevice,
    pLayerName: *const c_char,
    pPropertyCount: *mut u32,
    pProperties: *mut VkExtensionProperties,
) -> Result<VkResult, Refused> {
    physical(e, physicalDevice, "vkEnumerateDeviceExtensionProperties").ok_or(UNKNOWN)?;
    if !pLayerName.is_null() {
        return Err(no(VkResult::ERROR_LAYER_NOT_PRESENT));
    }
    let list = EXTENSIONS.map(|(name, revision)| VkExtensionProperties {
        extensionName: text(name),
        specVersion: revision,
    });
    // SAFETY: the caller's count and array.
    unsafe { put_list(pPropertyCount, pProperties, &list) }
}

/// How memory may be shared as `handle`, and nothing else with it.
const fn shared(handle: VkExternalMemoryHandleTypeFlags, dedicated: bool) -> VkExternalMemoryProperties {
    let both = VkExternalMemoryFeatureFlags::EXPORTABLE_BIT.union(VkExternalMemoryFeatureFlags::IMPORTABLE_BIT);
    VkExternalMemoryProperties {
        externalMemoryFeatures: if dedicated { both.union(VkExternalMemoryFeatureFlags::DEDICATED_ONLY_BIT) } else { both },
        exportFromImportedHandleTypes: handle,
        compatibleHandleTypes: handle,
    }
}

#[fake(entry = vk::vkGetPhysicalDeviceExternalBufferProperties, on = physicalDevice)]
pub(super) unsafe extern "C" fn vkGetPhysicalDeviceExternalBufferProperties(
    e: &Provider<'_>,
    physicalDevice: VkPhysicalDevice,
    pExternalBufferInfo: *const VkPhysicalDeviceExternalBufferInfo,
    pExternalBufferProperties: *mut VkExternalBufferProperties,
) {
    let call = "vkGetPhysicalDeviceExternalBufferProperties";
    if physical(e, physicalDevice, call).is_none() {
        return;
    }
    // SAFETY: the caller's structure.
    let Some(asked) = (unsafe { structure(e, call, pExternalBufferInfo, VkStructureType::PHYSICAL_DEVICE_EXTERNAL_BUFFER_INFO) }) else {
        return;
    };
    let known = SHARED_AS.contains(&asked.handleType) || asked.handleType == VkExternalMemoryHandleTypeFlags::HOST_ALLOCATION_BIT_EXT;
    let is = if known { shared(asked.handleType, false) } else { VkExternalMemoryProperties::default() };
    // SAFETY: the caller's structure.
    if unsafe { filled(e, call, pExternalBufferProperties, VkStructureType::EXTERNAL_BUFFER_PROPERTIES, |p| p.pNext, &[]) }.is_some() {
        // SAFETY: as above.
        unsafe { fill(pExternalBufferProperties.cast_const().cast(), |p: &mut VkExternalBufferProperties| p.externalMemoryProperties = is) };
    }
}

#[fake(entry = vk::vkGetPhysicalDeviceExternalSemaphoreProperties, on = physicalDevice)]
pub(super) unsafe extern "C" fn vkGetPhysicalDeviceExternalSemaphoreProperties(
    e: &Provider<'_>,
    physicalDevice: VkPhysicalDevice,
    pExternalSemaphoreInfo: *const VkPhysicalDeviceExternalSemaphoreInfo,
    pExternalSemaphoreProperties: *mut VkExternalSemaphoreProperties,
) {
    let call = "vkGetPhysicalDeviceExternalSemaphoreProperties";
    if physical(e, physicalDevice, call).is_none() {
        return;
    }
    let is = VkStructureType::PHYSICAL_DEVICE_EXTERNAL_SEMAPHORE_INFO;
    // SAFETY: the caller's structure.
    let Some(asked) = (unsafe { structure(e, call, pExternalSemaphoreInfo, is) }) else { return };
    // SAFETY: its chain.
    let chain = unsafe { Chain::read(e, call, asked.pNext, &[VkStructureType::SEMAPHORE_TYPE_CREATE_INFO]) };
    let timeline = chain
        .find(VkStructureType::SEMAPHORE_TYPE_CREATE_INFO)
        // SAFETY: found in the caller's chain as this type.
        .is_some_and(|at| unsafe { at.cast::<VkSemaphoreTypeCreateInfo>().read() }.semaphoreType == VkSemaphoreType::TIMELINE);
    let offered = asked.handleType == VkExternalSemaphoreHandleTypeFlags::OPAQUE_FD_BIT || (asked.handleType == VkExternalSemaphoreHandleTypeFlags::SYNC_FD_BIT && !timeline);
    let with = |p: &mut VkExternalSemaphoreProperties| {
        let handles = if offered { asked.handleType } else { VkExternalSemaphoreHandleTypeFlags::empty() };
        p.exportFromImportedHandleTypes = handles;
        p.compatibleHandleTypes = handles;
        p.externalSemaphoreFeatures = if offered {
            VkExternalSemaphoreFeatureFlags::EXPORTABLE_BIT | VkExternalSemaphoreFeatureFlags::IMPORTABLE_BIT
        } else {
            VkExternalSemaphoreFeatureFlags::empty()
        };
    };
    // SAFETY: the caller's structure.
    if unsafe { filled(e, call, pExternalSemaphoreProperties, VkStructureType::EXTERNAL_SEMAPHORE_PROPERTIES, |p| p.pNext, &[]) }.is_some() {
        // SAFETY: as above.
        unsafe { fill(pExternalSemaphoreProperties.cast_const().cast(), with) };
    }
}

#[fake(entry = vk::vkGetPhysicalDeviceFormatProperties2, on = physicalDevice)]
pub(super) unsafe extern "C" fn vkGetPhysicalDeviceFormatProperties2(e: &Provider<'_>, physicalDevice: VkPhysicalDevice, format: VkFormat, pFormatProperties: *mut VkFormatProperties2) {
    use VkStructureType as Is;
    let call = "vkGetPhysicalDeviceFormatProperties2";
    if physical(e, physicalDevice, call).is_none() {
        return;
    }
    let known = [Is::DRM_FORMAT_MODIFIER_PROPERTIES_LIST_EXT];
    // SAFETY: the caller's structure.
    let Some(chain) = (unsafe { filled(e, call, pFormatProperties, Is::FORMAT_PROPERTIES_2, |p| p.pNext, &known) }) else {
        return;
    };
    let has = texel(format).is_some();
    let list: Vec<_> = model::modifiers()
        .filter(|_| has)
        .map(|modifier| VkDrmFormatModifierPropertiesEXT {
            drmFormatModifier: modifier,
            drmFormatModifierPlaneCount: 1,
            drmFormatModifierTilingFeatures: VkFormatFeatureFlags(model::features(format, modifier)),
        })
        .collect();
    if let Some(at) = chain.find(Is::DRM_FORMAT_MODIFIER_PROPERTIES_LIST_EXT) {
        let mut array = core::ptr::null_mut();
        let mut room = 0;
        let read = |p: &mut VkDrmFormatModifierPropertiesListEXT| {
            (array, room) = (p.pDrmFormatModifierProperties, p.drmFormatModifierCount);
        };
        // SAFETY: found in the caller's chain as this type.
        unsafe { fill(at, read) };
        // SAFETY: the array and the count the caller's structure gives.
        let _ = unsafe { put_list(&raw mut room, array, &list) };
        // SAFETY: as above.
        unsafe { fill(at, |p: &mut VkDrmFormatModifierPropertiesListEXT| p.drmFormatModifierCount = room) };
    }
    let of = |modifier| VkFormatFeatureFlags(if has { model::features(format, modifier) } else { 0 });
    let properties = VkFormatProperties {
        linearTilingFeatures: of(LINEAR),
        optimalTilingFeatures: of(TILED),
        bufferFeatures: VkFormatFeatureFlags::empty(),
    };
    // SAFETY: the caller's structure, checked above.
    unsafe { fill(pFormatProperties.cast_const().cast(), |p: &mut VkFormatProperties2| p.formatProperties = properties) };
}

#[fake(entry = vk::vkGetPhysicalDeviceImageFormatProperties2, on = physicalDevice)]
pub(super) unsafe extern "C" fn vkGetPhysicalDeviceImageFormatProperties2(
    e: &Provider<'_>,
    physicalDevice: VkPhysicalDevice,
    pImageFormatInfo: *const VkPhysicalDeviceImageFormatInfo2,
    pImageFormatProperties: *mut VkImageFormatProperties2,
) -> Result<VkResult, Refused> {
    use VkStructureType as Is;
    let call = "vkGetPhysicalDeviceImageFormatProperties2";
    let unsupported = no(VkResult::ERROR_FORMAT_NOT_SUPPORTED);
    physical(e, physicalDevice, call).ok_or(UNKNOWN)?;
    // SAFETY: the caller's structure.
    let asked = unsafe { structure(e, call, pImageFormatInfo, Is::PHYSICAL_DEVICE_IMAGE_FORMAT_INFO_2) }.ok_or(UNKNOWN)?;
    let known = [Is::PHYSICAL_DEVICE_EXTERNAL_IMAGE_FORMAT_INFO, Is::PHYSICAL_DEVICE_IMAGE_DRM_FORMAT_MODIFIER_INFO_EXT];
    // SAFETY: its chain.
    let chain = unsafe { Chain::read(e, call, asked.pNext, &known) };
    let modifier = chain
        .find(Is::PHYSICAL_DEVICE_IMAGE_DRM_FORMAT_MODIFIER_INFO_EXT)
        // SAFETY: found in the caller's chain as this type.
        .map(|at| unsafe { at.cast::<VkPhysicalDeviceImageDrmFormatModifierInfoEXT>().read() }.drmFormatModifier);
    let handle = chain
        .find(Is::PHYSICAL_DEVICE_EXTERNAL_IMAGE_FORMAT_INFO)
        // SAFETY: as above.
        .map(|at| unsafe { at.cast::<VkPhysicalDeviceExternalImageFormatInfo>().read() }.handleType);
    if asked.tiling != VkImageTiling::DRM_FORMAT_MODIFIER_EXT {
        e.fail(format!("{call}: the simulated driver knows images by their format modifier, and tiling {} is none", asked.tiling.0));
        return Err(unsupported);
    }
    let modifier = modifier.filter(|m| model::modifiers().any(|known| known == *m)).ok_or(unsupported)?;
    if asked.r#type != VK_IMAGE_TYPE_2D || texel(asked.format).is_none() || handle.is_some_and(|h| !SHARED_AS.contains(&h)) {
        return Err(unsupported);
    }
    let linear = modifier == LINEAR;
    // SAFETY: the caller's structure.
    let answer = unsafe { filled(e, call, pImageFormatProperties, Is::IMAGE_FORMAT_PROPERTIES_2, |p| p.pNext, &[Is::EXTERNAL_IMAGE_FORMAT_PROPERTIES]) };
    if let (Some(at), Some(handle)) = (answer.ok_or(UNKNOWN)?.find(Is::EXTERNAL_IMAGE_FORMAT_PROPERTIES), handle) {
        // SAFETY: found in the caller's chain as this type.
        unsafe { fill(at, |p: &mut VkExternalImageFormatProperties| p.externalMemoryProperties = shared(handle, !linear)) };
    }
    let properties = VkImageFormatProperties {
        maxExtent: VkExtent3D {
            width: 32_768,
            height: 32_768,
            depth: 1,
        },
        maxMipLevels: if linear { 1 } else { 16 },
        maxArrayLayers: if linear { 1 } else { 2048 },
        sampleCounts: VkSampleCountFlags(if linear { 1 } else { 0xf }),
        maxResourceSize: 0x100_0000_0000,
    };
    // SAFETY: the caller's structure, checked above.
    unsafe { fill(pImageFormatProperties.cast_const().cast(), |p: &mut VkImageFormatProperties2| p.imageFormatProperties = properties) };
    Ok(OK)
}
